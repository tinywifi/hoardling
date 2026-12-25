//! The copy of a history that is made before an update changes its layout.
use crate::lock::{create, settle_folder};
use crate::store::{
    ENDINGS, Error, aside_name, free_name, move_history, path_of, recovered, with_ending,
};
use rusqlite::Connection;
use std::collections::BTreeSet;
use std::fs::{File, remove_file};
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};

// It also holds the clips that are deleted after the update, so it cannot stay
// for ever.
const KEPT_MS: u128 = 7 * 86_400_000;
pub(crate) const WHY: &str = "before-update";
// It has this name until the layout is changed. After a crash before that, the next
// try makes a new one in its place and needs no room for both.
const UNFINISHED: &str = ".before-update-new";
// SQLite stores nothing here. Without a write-ahead log these bytes carry its lock,
// and on Windows nobody else can then read them.
const LOCKED: Range<u64> = 1 << 30..(1 << 30) + 512;

/// Copies the history as it is, byte for byte, so an encrypted one stays that and
/// opens with the key file beside the copy. The caller holds the write lock, and
/// under that the file and its log belong together. Returns how many files it has.
pub(crate) fn copy(history: &Path) -> io::Result<usize> {
    let unfinished = with_ending(history, UNFINISHED);
    let _ = remove(&unfinished);
    let copied = copy_files(history, &unfinished);
    if copied.is_err() {
        let _ = remove(&unfinished);
    }
    copied
}

/// Gives the copy its name, right before the change counts. An error if it does not
/// have all its files any more: a virus scanner may have taken one away.
pub(crate) fn keep(history: &Path, files: usize) -> io::Result<PathBuf> {
    let copy = free_name(history, WHY);
    // The history comes last, so a copy that has it has everything.
    let unfinished = with_ending(history, UNFINISHED);
    if move_history(&unfinished, &copy, &[".key", "-wal", ""])? < files {
        let _ = remove(&copy);
        return Err(io::ErrorKind::NotFound.into());
    }
    settle_folder(&copy);
    Ok(copy)
}

/// For when the layout did not change after all, or each start would leave a copy.
pub(crate) fn take_back(history: &Path, copy: Option<&Path>) {
    let unfinished = with_ending(history, UNFINISHED);
    for copy in copy.into_iter().chain([&*unfinished]) {
        let _ = remove(copy);
    }
}

fn copy_files(history: &Path, copy: &Path) -> io::Result<usize> {
    let mut files = 0;
    for ending in ["", "-wal", ".key"] {
        let from = match File::open(with_ending(history, ending)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound && !ending.is_empty() => continue,
            file => file?,
        };
        let copied = create(&with_ending(copy, ending)).and_then(|mut to| {
            let gap = if ending.is_empty() { LOCKED } else { 0..0 };
            copy_without(&from, &mut to, gap)?;
            to.sync_all()
        });
        // As in `is_plain`: closing it would drop the locks of the store.
        #[cfg(unix)]
        std::mem::forget(from);
        copied?;
        files += 1;
    }
    Ok(files)
}

// Leaves out what lies in the gap. The files have to be new or at their start.
fn copy_without(mut from: &File, to: &mut File, gap: Range<u64>) -> io::Result<()> {
    if from.metadata()?.len() > gap.end {
        io::copy(&mut from.take(gap.start), to)?;
        from.seek(SeekFrom::Start(gap.end))?;
        to.seek(SeekFrom::Start(gap.end))?;
    }
    io::copy(&mut from, to)?;
    Ok(())
}

/// The history goes first, so a copy that is still there is a whole one.
pub(crate) fn remove(copy: &Path) -> io::Result<()> {
    for ending in ENDINGS {
        match remove_file(with_ending(copy, ending)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            removed => removed?,
        }
    }
    Ok(())
}

/// A history that was set aside, or copied before an update.
pub(crate) struct Aside {
    pub(crate) path: PathBuf,
    pub(crate) is_copy: bool,
    /// None if there is only what a crash has left of it, which nobody can use.
    pub(crate) made: Option<u128>,
}

/// All of this history that lie beside it.
pub(crate) fn asides(history: &Path) -> io::Result<Vec<Aside>> {
    let name = history.file_name().and_then(|name| name.to_str());
    let unfinished = with_ending(history, UNFINISHED);
    let folder = history.parent().filter(|f| !f.as_os_str().is_empty());
    let mut paths = BTreeSet::new();
    for file in std::fs::read_dir(folder.unwrap_or(Path::new(".")))? {
        if let Some(file) = file?.file_name().to_str() {
            let ending = ENDINGS[1..].iter().find(|ending| file.ends_with(*ending));
            let whole = &file[..file.len() - ending.map_or(0, |ending| ending.len())];
            paths.insert(history.with_file_name(whole));
        }
    }
    let aside = |path: PathBuf| {
        let (is_copy, made) = if path == unfinished {
            (true, None)
        } else {
            let (_, why, ms) = aside_name(&path).filter(|(of, ..)| Some(*of) == name)?;
            (why == WHY, path.exists().then_some(ms))
        };
        Some(Aside {
            path,
            is_copy,
            made,
        })
    };
    Ok(paths.into_iter().filter_map(aside).collect())
}

/// The copies that may be deleted. One stays as long as a history that was set
/// aside later lies beside it: what that one has lost may only be in the copy. So
/// does the one from which a [`Rescue`](crate::Rescue) has not copied everything.
pub(crate) fn deletable(conn: &Connection) -> Result<Vec<Aside>, Error> {
    let Some(history) = path_of(conn) else {
        return Ok(Vec::new());
    };
    let needed = recovered(conn)?.map(|name| history.with_file_name(name));
    let mut copies = asides(history)?;
    let others = copies.iter().filter(|aside| !aside.is_copy);
    let last = others.filter_map(|aside| aside.made).max();
    let free = |copy: &Aside| copy.made > last && Some(&copy.path) != needed.as_ref();
    copies.retain(|copy| copy.is_copy && (copy.made.is_none() || free(copy)));
    Ok(copies)
}

/// Deletes the copies that have had their time, and all earlier ones once there
/// is a new one.
pub(crate) fn delete_old(conn: &Connection, new: Option<&Path>, now: i64) {
    // What cannot be deleted now is tried again at the next start.
    for copy in deletable(conn).unwrap_or_default() {
        // One from the future has the time of a clock that was wrong.
        let old = |made| (now as u128).abs_diff(made) > KEPT_MS;
        if new.map_or(copy.made.is_none_or(old), |new| new != copy.path) {
            let _ = remove(&copy.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Store, lock};

    #[test]
    fn the_locked_bytes_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        std::fs::write(&from, "0123456789").unwrap();
        for (gap, copied) in [
            (0..0, "0123456789"),
            (3..5, "012\0\x0056789"),
            (8..12, "0123456789"),
            (10..12, "0123456789"),
        ] {
            let to = dir.path().join("to");
            let mut file = File::create(&to).unwrap();
            copy_without(&File::open(&from).unwrap(), &mut file, gap).unwrap();
            assert_eq!(std::fs::read_to_string(&to).unwrap(), copied);
        }
    }

    #[test]
    fn a_copy_stays_for_7_days() {
        const NOW: i64 = 1_800_000_000_000;
        const WEEK: i64 = 7 * 86_400_000;
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("clips.db");
        let conn = Store::open(&history).unwrap().store.conn;
        // The last two are from a clock that was ahead.
        for age in [0, WEEK, WEEK + 1, 30 * WEEK, -WEEK, -WEEK - 1] {
            let made = NOW - age;
            std::fs::write(with_ending(&history, &format!(".{WHY}-{made}")), "").unwrap();
        }
        delete_old(&conn, None, NOW);
        let mut ages: Vec<i64> = deletable(&conn)
            .unwrap()
            .into_iter()
            .map(|copy| NOW - copy.made.unwrap() as i64)
            .collect();
        ages.sort();
        assert_eq!(ages, [-WEEK, 0, WEEK]);
    }

    #[test]
    fn a_readable_copy_goes_when_the_key_has_opened_the_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        drop(Store::open(&path).unwrap());
        let key = lock::encrypt(&path, "a password").unwrap();
        // It could not be deleted then, and its time is not over.
        let readable = free_name(&path, WHY);
        std::fs::write(&readable, "SQLite format 3\0 and clips").unwrap();
        assert_eq!(lock::plain_copy(&path), Some(readable));
        let conn = Connection::open(&path).unwrap();
        key.apply(&conn).unwrap();
        drop(Store::setup(conn, None).unwrap());
        assert_eq!(lock::plain_copy(&path), None);
        assert!(asides(&path).unwrap().is_empty());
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

        let opened = Store::setup(open(&path, &key), None).unwrap();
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
