//! The copy of a history that is made before an update changes its layout.
use crate::lock::{create, settle_folder};
use crate::store::{ENDINGS, Store, aside_name, free_name, move_history, with_ending};
use std::fs::{File, remove_file};
use std::io;
use std::path::{Path, PathBuf};

// It also holds the clips that are deleted after the update, so it cannot stay
// for ever.
const KEPT_MS: u128 = 7 * 86_400_000;
pub(crate) const WHY: &str = "before-update";
// Until it is complete it has a name that nobody takes for a copy.
const UNFINISHED: &str = ".before-update-new";

/// Copies the history as it is, byte for byte, so an encrypted one stays that and
/// opens with the key file beside the copy. The caller holds the write lock, and
/// under that the file and its log belong together.
pub(crate) fn copy(history: &Path) -> io::Result<PathBuf> {
    let unfinished = with_ending(history, UNFINISHED);
    remove(&unfinished);
    let copied = copy_files(history, &unfinished).and_then(|()| {
        let copy = free_name(history, WHY);
        // The history comes last, so a copy that has it has everything.
        move_history(&unfinished, &copy, &[".key", "-wal", ""])?;
        settle_folder(&copy);
        Ok(copy)
    });
    if copied.is_err() {
        remove(&unfinished);
    }
    copied
}

fn copy_files(history: &Path, copy: &Path) -> io::Result<()> {
    for ending in ["", "-wal", ".key"] {
        let from = match File::open(with_ending(history, ending)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound && !ending.is_empty() => continue,
            file => file?,
        };
        let copied = create(&with_ending(copy, ending)).and_then(|mut to| {
            io::copy(&mut &from, &mut to)?;
            to.sync_all()
        });
        // As in `is_plain`: closing it would drop the locks of the store.
        #[cfg(unix)]
        std::mem::forget(from);
        copied?;
    }
    Ok(())
}

// What cannot be deleted now is tried again at the next start.
fn remove(copy: &Path) {
    for ending in ENDINGS {
        let _ = remove_file(with_ending(copy, ending));
    }
}

/// Every copy of this history, with the time at which it was made.
pub(crate) fn copies(history: &Path) -> Vec<(PathBuf, u128)> {
    let name = history.file_name().and_then(|name| name.to_str());
    let folder = history.parent().map(std::fs::read_dir);
    let files = folder.into_iter().flatten().flatten().flatten();
    files
        .filter_map(|file| {
            let file = history.with_file_name(file.file_name());
            let (of, why, ms) = aside_name(&file)?;
            (Some(of) == name && why == WHY).then(|| (file.clone(), ms))
        })
        .collect()
}

/// Deletes the copies that have had their time, and all earlier ones once there
/// is a new one.
pub(crate) fn delete_old(history: &Path, new: Option<&Path>, now: i64) {
    for (copy, made) in copies(history) {
        // One from the future has the time of a clock that was wrong.
        let old = (now as u128).abs_diff(made) > KEPT_MS;
        if new.map_or(old, |new| new != copy) {
            let _ = Store::delete_set_aside(&copy);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lock;
    use rusqlite::Connection;

    #[test]
    fn a_copy_stays_for_7_days() {
        const NOW: i64 = 1_800_000_000_000;
        const WEEK: i64 = 7 * 86_400_000;
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("clips.db");
        // The last two are from a clock that was ahead.
        for age in [0, WEEK, WEEK + 1, 30 * WEEK, -WEEK, -WEEK - 1] {
            let made = NOW - age;
            std::fs::write(with_ending(&history, &format!(".{WHY}-{made}")), "").unwrap();
        }
        delete_old(&history, None, NOW);
        let mut ages: Vec<i64> = copies(&history)
            .into_iter()
            .map(|(_, made)| NOW - made as i64)
            .collect();
        ages.sort();
        assert_eq!(ages, [-WEEK, 0, WEEK]);
    }

    #[test]
    fn the_copy_of_an_encrypted_history_is_encrypted_and_opens_with_its_key_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(include_str!("../tests/fixtures/layout-1.sql"))
            .unwrap();
        drop(old);
        let key = lock::encrypt(&path, "a password").unwrap();
        let open = |path: &Path, key: &lock::DbKey| {
            let conn = Connection::open(path).unwrap();
            key.apply(&conn).unwrap();
            conn
        };
        // Some of it is only in the log.
        let side = open(&path, &key);
        side.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;
             UPDATE clips SET preview = 'in the log' WHERE id = 1",
        )
        .unwrap();

        let opened = Store::setup(open(&path, &key)).unwrap();
        let copy = opened.saved_before_update.unwrap();
        assert!(lock::is_encrypted(&copy).unwrap());
        for ending in ["", "-wal"] {
            let bytes = std::fs::read(with_ending(&copy, ending)).unwrap();
            assert!(!bytes.windows(5).any(|w| w == b"words"));
        }
        // Without anything that belongs to the history itself.
        drop((opened.store, side));
        std::fs::remove_file(with_ending(&path, ".key")).unwrap();
        let key = lock::unlock(&copy, "a password").unwrap();
        let (clips, version): (i64, i64) = open(&copy, &key)
            .query_row(
                "SELECT count(*), (SELECT user_version FROM pragma_user_version)
                 FROM clips WHERE id < 5",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((clips, version), (3, 1));
        let preview: String = open(&copy, &key)
            .query_row("SELECT preview FROM clips WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(preview, "in the log");
    }
}
