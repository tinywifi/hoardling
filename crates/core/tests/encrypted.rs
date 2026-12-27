use aes::Aes256;
use aes::cipher::{BlockModeDecrypt, KeyIvInit, block_padding::NoPadding};
use hoardling_core::archive::{ArchiveError, Reader};
use hoardling_core::lock::{self, DbKey, Found, LockError};
use hoardling_core::{
    Added, Capture, Changed, Checked, CleanUp, ClipId, Clips, Error, Format, Group, Kind, Limits,
    Origin, Outcome, Pin, Query, Rescue, Row, Store, Unlock, check_backup, restore,
};
use rusqlite::{Connection, types::Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const PASSWORD: &str = "correct horse";
const CLIPS: i64 = 400;
const SECRET: &str = "жщъэюя secret";
const BIG: i64 = 2;

fn text(s: &str, at: i64) -> Capture {
    Capture {
        formats: vec![Format {
            name: "text/plain".into(),
            data: s.as_bytes().to_vec(),
        }],
        source_app: Some("notes".into()),
        at,
        origin: Origin::default(),
    }
}

fn filler(i: i64) -> String {
    let mut n = (i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut out = format!("filler {i}");
    for _ in 0..40 {
        n ^= n << 13;
        n ^= n >> 7;
        n ^= n << 17;
        out.push_str(&format!(" {:x}", n >> 24));
    }
    out
}

// Clip 1 has the secret, clip 2 a value of many pages, and the others are filler.
fn fill(store: &mut Store) {
    store.add(&text(SECRET, 1)).unwrap();
    let mut big = text("", 2);
    big.formats[0].name = "win:Big".into();
    big.formats[0].data = b"wzzyxqjv".repeat(50_000);
    store.add(&big).unwrap();
    for i in 3..=CLIPS {
        store.add(&text(&filler(i), i)).unwrap();
    }
    let work = store.add_group(None, "work").unwrap();
    store.set_group(&[ClipId(200)], Some(work)).unwrap();
    store.set_pin(&[ClipId(200)], Some(Pin::Top)).unwrap();
    store
        .set_buffer(1, &text("in a buffer", 0).formats)
        .unwrap();
}

struct Sample {
    plain: Vec<u8>,
    encrypted: Vec<u8>,
    key_file: Vec<u8>,
    key: [u8; 32],
}

// Making a key takes half a second, so all tests share it.
fn sample() -> &'static Sample {
    static SAMPLE: OnceLock<Sample> = OnceLock::new();
    SAMPLE.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let mut store = Store::open(&path).unwrap().store;
        fill(&mut store);
        drop(store);
        let plain = fs::read(&path).unwrap();
        let store = changed(Store::open(&path).unwrap().store, |s| s.encrypt(PASSWORD));
        let key = *store.key().unwrap().bytes();
        drop(store);
        Sample {
            plain,
            encrypted: fs::read(&path).unwrap(),
            key_file: fs::read(dir.path().join("clips.db.key")).unwrap(),
            key,
        }
    })
}

fn changed(mut store: Store, change: impl FnOnce(&mut Store) -> Changed) -> Store {
    let done = change(&mut store);
    assert!(done.refused.is_none(), "{:?}", done.refused);
    assert!(done.closed.is_none(), "{:?}", done.closed);
    assert_eq!(done.plain_copy, None);
    store
}

fn refused(store: &mut Store, change: impl FnOnce(&mut Store) -> Changed) -> LockError {
    let done = change(store);
    assert!(done.closed.is_none(), "{:?}", done.closed);
    done.refused.unwrap()
}

fn encrypted(dir: &Path) -> PathBuf {
    let path = dir.join("clips.db");
    fs::write(&path, &sample().encrypted).unwrap();
    fs::write(dir.join("clips.db.key"), &sample().key_file).unwrap();
    path
}

// As after a crash, with a clip that is only in the log.
fn crashed(dir: &Path) -> PathBuf {
    let other = tempfile::tempdir().unwrap();
    let mut store = open(&encrypted(other.path()));
    store.add(&text("only in the log", 1000)).unwrap();
    for name in ["clips.db", "clips.db-wal", "clips.db.key"] {
        fs::copy(other.path().join(name), dir.join(name)).unwrap();
    }
    dir.join("clips.db")
}

fn key(path: &Path) -> DbKey {
    lock::unlock_with_login(path, &sample().key).unwrap()
}

fn open(path: &Path) -> Store {
    let opened = Store::open_with(path, &key(path)).unwrap();
    assert_eq!(opened.recovered_from, None);
    assert_eq!(opened.plain_copy, None);
    opened.store
}

// Without the file that only holds the lock of `lock.rs`, an empty log, and the list of what is in
// the log, which SQLite makes again each time.
fn files_in(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let files = fs::read_dir(dir).unwrap().map(|e| {
        let e = e.unwrap();
        let name = e.file_name().into_string().unwrap();
        (name, fs::read(e.path()).unwrap_or_default())
    });
    files
        .filter(|(name, _)| !name.ends_with(".lock") && !name.ends_with("-shm"))
        .filter(|(name, bytes)| !name.ends_with("-wal") || !bytes.is_empty())
        .collect()
}

fn names(dir: &Path) -> Vec<String> {
    files_in(dir).into_keys().collect()
}

fn previews(store: &Store, limit: u32) -> Vec<String> {
    let rows = store.recent(limit, None).unwrap();
    rows.into_iter().map(|r| r.preview).collect()
}

fn hits(store: &Store, word: &str) -> usize {
    let q = Query::parse(word, 0, 0).unwrap();
    store.search(&q, 1000).unwrap().len()
}

fn found(result: Result<hoardling_core::Opened, Error>) -> Found {
    match result.map(|opened| opened.recovered_from) {
        Err(Error::NeedsPassword {
            found,
            plain_copy: None,
            ..
        }) => found,
        other => panic!("{other:?}"),
    }
}

// Whether files with these endings lie together under a new name, with a copy of the key file.
fn is_aside(dir: &Path, wanted: &[(&str, &Vec<u8>)]) -> bool {
    let files = files_in(dir);
    files.keys().any(|name| {
        let place = name.strip_suffix(".key").unwrap_or_default();
        let known = [".damaged-", ".left-", ".kept-"]
            .iter()
            .any(|why| place.contains(why));
        known
            && wanted
                .iter()
                .all(|(ending, bytes)| files.get(&format!("{place}{ending}")) == Some(bytes))
    })
}

// Overwrites one page. No store may be open.
fn damage(path: &Path, page: i64) {
    let mut file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.seek(SeekFrom::Start((page as u64 - 1) * 4096))
        .unwrap();
    file.write_all(&[0xa5; 4096]).unwrap();
}

// The leaves of each table and index, or the pages that only go on with a long value.
fn pages(path: &Path, kind: &str) -> BTreeMap<String, Vec<i64>> {
    let conn = Connection::open(path).unwrap();
    if lock::is_encrypted(path).unwrap() {
        key(path).apply(&conn).unwrap();
    }
    let mut stmt = conn
        .prepare("SELECT name, pageno FROM dbstat WHERE pagetype = ?1 ORDER BY name, path")
        .unwrap();
    let mut pages = BTreeMap::<String, Vec<i64>>::new();
    let rows = stmt.query_map([kind], |r| Ok((r.get(0)?, r.get(1)?)));
    for row in rows.unwrap() {
        let (name, page): (String, i64) = row.unwrap();
        pages.entry(name).or_default().push(page);
    }
    pages
}

fn compact_to_the_end(store: &mut Store) -> CleanUp {
    for _ in 0..5000 {
        let step = store.compact(200).unwrap();
        if matches!(step, CleanUp::Done | CleanUp::Damaged) {
            return step;
        }
    }
    panic!("the clean-up never ends");
}

#[test]
fn encrypted_file_is_never_set_aside() {
    type Change = fn(&Path);
    let first: Change = |path| damage(path, 1);
    let middle: Change = |path| damage(path, pages(path, "leaf")["clips"][3]);
    let cut: Change = |path| {
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_len(20 * 4096).unwrap();
    };
    let no_key: Change = |path| fs::remove_file(path.with_file_name("clips.db.key")).unwrap();
    let bad_key: Change = |path| {
        fs::write(path.with_file_name("clips.db.key"), "something else").unwrap();
    };
    for (what, change) in [
        ("whole", (|_| {}) as Change),
        ("first page", first),
        ("middle", middle),
        ("cut", cut),
        ("no key", no_key),
        ("bad key", bad_key),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = crashed(dir.path());
        change(&path);
        let before = files_in(dir.path());
        assert_eq!(found(Store::open(&path)), Found::Encrypted, "{what}");
        assert!(files_in(dir.path()) == before, "{what}");
    }
}

#[test]
fn a_missing_history_starts_again_with_the_same_key() {
    type Change = fn(&Path);
    let missing: Change = |path| fs::remove_file(path).unwrap();
    let empty: Change = |path| fs::write(path, "").unwrap();
    // As after a power cut, and the log does not have the first page either.
    let zeros: Change = |path| {
        fs::write(path, [0; 8192]).unwrap();
        fs::write(path.with_file_name("clips.db-wal"), "not a log").unwrap();
    };
    for (what, change) in [("missing", missing), ("empty", empty), ("zeros", zeros)] {
        let dir = tempfile::tempdir().unwrap();
        let path = crashed(dir.path());
        change(&path);
        let mut before = files_in(dir.path());
        let mut wanted = vec![("-wal", before.remove("clips.db-wal").unwrap())];
        if what == "zeros" {
            wanted.push(("", before.remove("clips.db").unwrap()));
        }
        let wanted: Vec<_> = wanted
            .iter()
            .map(|(ending, bytes)| (*ending, bytes))
            .collect();
        let damaged = match Store::open(&path).err() {
            Some(Error::NeedsPassword {
                found: Found::KeyOnly,
                recovered_from,
                plain_copy: None,
            }) => recovered_from,
            other => panic!("{other:?}"),
        };
        assert_eq!(damaged.is_some(), what == "zeros", "{what}");
        assert!(
            is_aside(dir.path(), &wanted),
            "{what}: {:?}",
            names(dir.path())
        );
        assert!(!path.exists() || what == "empty", "{what}");
        let now = files_in(dir.path());
        assert!(
            before
                .iter()
                .all(|(name, bytes)| now.get(name) == Some(bytes))
        );

        let mut opened = Store::open_with(&path, &key(&path)).unwrap();
        assert_eq!(opened.recovered_from, damaged, "{what}");
        assert!(previews(&opened.store, 10).is_empty(), "{what}");
        opened.store.add(&text("fresh", 1)).unwrap();
        drop(opened);

        assert!(
            files_in(dir.path())["clips.db.key"] == sample().key_file,
            "{what}"
        );
        assert!(
            is_aside(dir.path(), &wanted),
            "{what}: {:?}",
            names(dir.path())
        );
        assert!(lock::is_encrypted(&path).unwrap(), "{what}");
        assert_eq!(found(Store::open(&path)), Found::Encrypted, "{what}");
        // At every start, until the person has seen to it.
        let again = Store::open_with(&path, &key(&path)).unwrap();
        assert_eq!(again.recovered_from, damaged, "{what}");
        assert_eq!(previews(&again.store, 10), ["fresh"], "{what}");
    }
}

// The key file and the key of another history.
fn other_key() -> &'static (Vec<u8>, [u8; 32]) {
    static OTHER: OnceLock<(Vec<u8>, [u8; 32])> = OnceLock::new();
    OTHER.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let store = changed(Store::open(&path).unwrap().store, |s| s.encrypt("another"));
        let key = *store.key().unwrap().bytes();
        (fs::read(dir.path().join("clips.db.key")).unwrap(), key)
    })
}

#[test]
fn a_key_that_does_not_fit_leaves_every_file_where_it_is() {
    let (other_file, other) = other_key();
    for first_page in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = crashed(dir.path());
        let bytes = if first_page {
            damage(&path, 1);
            &sample().key
        } else {
            fs::write(dir.path().join("clips.db.key"), other_file).unwrap();
            other
        };
        let key = lock::unlock_with_login(&path, bytes).unwrap();
        let before = files_in(dir.path());
        for _ in 0..2 {
            let refused = Store::open_with(&path, &key).map(|opened| opened.recovered_from);
            assert!(
                matches!(refused, Err(Error::Lock(LockError::KeyDoesNotFit))),
                "{refused:?}"
            );
            assert!(files_in(dir.path()) == before, "{:?}", names(dir.path()));
        }

        // The person has chosen a new history.
        let mut opened = Store::start_anew(&path, &key).unwrap();
        let kept = opened.recovered_from.take().unwrap();
        opened.store.add(&text("fresh", 1)).unwrap();
        drop(opened);
        let after = files_in(dir.path());
        let kept = kept.file_name().unwrap().to_str().unwrap();
        assert!(kept.starts_with("clips.db.kept-"), "{kept}");
        for ending in ["", "-wal", ".key"] {
            let moved = after.get(&format!("{kept}{ending}"));
            assert!(
                moved == Some(&before[&format!("clips.db{ending}")]),
                "{ending}"
            );
        }
        assert!(after["clips.db.key"] == before["clips.db.key"]);
        let again = Store::open_with(&path, &key).unwrap();
        assert_eq!(again.recovered_from, Some(dir.path().join(kept)));
        assert_eq!(previews(&again.store, 10), ["fresh"]);
        again.store.forget_recovered().unwrap();
        drop(again);
        let again = Store::open_with(&path, &key).unwrap();
        assert_eq!(again.recovered_from, None);
    }
}

#[test]
fn nothing_changes_without_the_key_file_of_the_key() {
    let (other_file, _) = other_key();
    for history in [true, false] {
        for key_file in [None, Some(other_file)] {
            let dir = tempfile::tempdir().unwrap();
            let path = crashed(dir.path());
            let key = key(&path);
            if !history {
                fs::remove_file(&path).unwrap();
            }
            match key_file {
                Some(other) => fs::write(dir.path().join("clips.db.key"), other).unwrap(),
                None => fs::remove_file(dir.path().join("clips.db.key")).unwrap(),
            }
            let mut before = files_in(dir.path());
            // Without a history the log makes room, whatever the key is.
            let log = before.get("clips.db-wal").cloned().unwrap();
            let log_goes = !history && key_file.is_some();
            if log_goes {
                before.remove("clips.db-wal");
            }
            for open in [Store::open_with, Store::start_anew] {
                let refused = open(&path, &key).map(|opened| opened.recovered_from);
                let known = match key_file {
                    Some(_) => matches!(refused, Err(Error::Lock(LockError::WrongKey))),
                    None => matches!(refused, Err(Error::Lock(LockError::KeyFileMissing))),
                };
                assert!(known, "{history}: {refused:?}");
                let mut now = files_in(dir.path());
                now.retain(|name, _| !name.contains(".left-"));
                assert!(now == before, "{:?}", names(dir.path()));
                assert_eq!(is_aside(dir.path(), &[("-wal", &log)]), log_goes);
            }
        }
    }
}

#[test]
fn a_history_that_can_be_opened_is_not_started_anew() {
    let dir = tempfile::tempdir().unwrap();
    let path = crashed(dir.path());
    let opened = Store::start_anew(&path, &key(&path)).unwrap();
    assert_eq!(opened.recovered_from, None);
    assert_eq!(previews(&opened.store, 1), ["only in the log"]);
    drop(opened);
    assert_eq!(names(dir.path()), ["clips.db", "clips.db.key"]);
}

#[test]
fn a_history_that_is_not_encrypted_any_more_opens_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let key = key(&path);
    drop(changed(open(&path), Store::decrypt));
    let opened = Store::open_with(&path, &key).unwrap();
    assert!(opened.store.key().is_none());
    assert_eq!(opened.store.recent(1000, None).unwrap().len() as i64, CLIPS);
}

// The first page says how many there are, so this comes to light at once.
#[test]
fn only_damage_met_while_opening_sets_an_encrypted_history_aside() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(20 * 4096).unwrap();
    drop(file);
    let before = files_in(dir.path());
    assert_eq!(found(Store::open(&path)), Found::Encrypted);
    assert!(files_in(dir.path()) == before);

    let mut opened = Store::open_with(&path, &key(&path)).unwrap();
    let kept = opened.recovered_from.take().unwrap();
    opened.store.add(&text("fresh", 1)).unwrap();
    drop(opened);
    let name = kept.file_name().unwrap().to_str().unwrap().to_owned();
    assert!(name.starts_with("clips.db.damaged-"), "{name}");
    let after = files_in(dir.path());
    assert!(after[&name] == before["clips.db"]);
    assert!(after[&format!("{name}.key")] == sample().key_file);

    // The name of the old one stays in the new one when the encryption changes.
    let store = Store::open_with(&path, &key(&path)).unwrap().store;
    drop(changed(store, Store::decrypt));
    let again = Store::open(&path).unwrap();
    assert_eq!(again.recovered_from, Some(kept));
    assert_eq!(previews(&again.store, 10), ["fresh"]);
}

fn at_most(clips: u32) -> Limits {
    Limits {
        max_clips: Some(clips),
        ..Limits::default()
    }
}

// What the store can still do with a damaged page in it.
fn go_on(store: &mut Store) -> Vec<String> {
    // Without the index it reads every clip, and that takes longer on some machines.
    store.set_search_budget(Duration::from_secs(60));
    let mut done = Vec::new();
    let mut note = |what: &str, result: Result<String, Error>| {
        let result = result.unwrap_or_else(|e| match e {
            Error::Db(_) => "a database error".into(),
            other => format!("{other:?}"),
        });
        done.push(format!("{what}: {result}"));
    };
    let search = |store: &Store, word: &str| {
        let q = Query::parse(word, 0, 0).unwrap();
        let found = store.search_report(&q, 1000)?;
        Ok(format!(
            "{}, cut short: {}",
            found.rows.len(),
            found.cut_short
        ))
    };
    // All that comes last lies on other pages than all that comes first.
    note("search", search(store, &filler(CLIPS)));
    note(
        "add",
        store
            .add(&text("newest", 1000))
            .map(|added| format!("{added:?}")),
    );
    note(
        "recent",
        store.recent(3, None).map(|rows| rows.len().to_string()),
    );
    note("search new", search(store, "newest"));
    note(
        "touch",
        store.touch(ClipId(CLIPS), 2000).map(|()| "done".into()),
    );
    note(
        "details",
        store.details(ClipId(CLIPS)).map(|d| format!("{d:?}")),
    );
    note(
        "formats",
        store.formats(ClipId(CLIPS)).map(|f| f.len().to_string()),
    );
    note("groups", store.groups().map(|g| g.len().to_string()));
    note("buffer", store.buffer(1).map(|b| b.len().to_string()));
    note(
        "remove",
        store
            .delete_now(&[ClipId(1), ClipId(2)])
            .map(|n| n.to_string()),
    );
    note(
        "delete",
        store.delete(&[ClipId(CLIPS - 1)]).map(|n| n.to_string()),
    );
    note("undo", store.undo_delete().map(|n| format!("{n:?}")));
    note(
        "delete",
        store.delete(&[ClipId(CLIPS - 1)]).map(|n| n.to_string()),
    );
    note("no undo", store.end_undo().map(|()| "done".into()));
    let mut steps = |what: &str, step: &mut dyn FnMut() -> Result<bool, Error>| {
        let ended = loop {
            match step() {
                Ok(true) => {}
                Ok(false) => break Ok("done".into()),
                Err(e) => break Err(e),
            }
        };
        note(what, ended);
    };
    steps("purge", &mut || store.purge_deleted(0));
    steps("expire", &mut || store.expire(&at_most(300), 0));
    let mut end = None;
    steps("compact", &mut || {
        end = Some(store.compact(200)?);
        Ok(!matches!(end, Some(CleanUp::Done | CleanUp::Damaged)))
    });
    note("clean-up", Ok(format!("{end:?}")));
    let is_fine = |checked| matches!(checked, Checked::Fine).to_string();
    note("fine", store.check(&Arc::default()).map(is_fine));
    note("damaged", store.is_damaged().map(|is| is.to_string()));
    note("search gone", search(store, SECRET));
    note("search after", search(store, &filler(CLIPS)));
    note(
        "add after",
        store.add(&text("last", 3000)).map(|_| "done".into()),
    );
    done
}

fn readable_clips(store: &Store) -> BTreeSet<i64> {
    let readable = |id: &i64| {
        let row = store.row(ClipId(*id));
        row.is_ok_and(|row| row.is_some()) && store.formats(ClipId(*id)).is_ok()
    };
    (1..=CLIPS + 2).filter(readable).collect()
}

#[test]
fn a_damaged_page_costs_an_encrypted_history_no_more_than_a_readable_one() {
    let plain = tempfile::tempdir().unwrap();
    let plain = plain.path().join("clips.db");
    fs::write(&plain, &sample().plain).unwrap();
    // As full as those of the encrypted one, which was written in one go. A page that is nearly empty
    // needs its neighbour with each delete.
    let conn = Connection::open(&plain).unwrap();
    conn.execute_batch("VACUUM").unwrap();
    drop(conn);
    let packed = fs::read(&plain).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let (plain_pages, encrypted_pages) = (pages(&plain, "leaf"), pages(&path, "leaf"));
    assert!(encrypted_pages.keys().eq(plain_pages.keys()));
    for (table, pages) in &encrypted_pages {
        if table == "sqlite_schema" {
            continue;
        }
        let last = pages.len() - 1;
        for at in BTreeSet::from([0, last / 2, last]) {
            let what = format!("{table}, page {at} of {last}");
            fs::write(&plain, &packed).unwrap();
            let same = &plain_pages[table];
            damage(&plain, same[(same.len() - 1) * at / last.max(1)]);
            let mut store = Store::open(&plain).unwrap().store;
            let wanted = go_on(&mut store);
            drop(store);

            let path = encrypted(dir.path());
            damage(&path, pages[at]);
            let mut store = open(&path);
            let done = go_on(&mut store);
            for (done, wanted) in done.iter().zip(&wanted) {
                assert_eq!(done, wanted, "{what}");
            }
            let left = readable_clips(&store);
            assert!(left.len() > 50, "{what}: {}", left.len());
            drop(store);
            assert_eq!(names(dir.path()), ["clips.db", "clips.db.key"], "{what}");
            assert!(left == readable_clips(&open(&path)), "{what}");
        }
    }
}

#[test]
fn a_rebuilt_index_leaves_out_only_the_clips_that_cannot_be_read() {
    for table in ["formats", "clips", "formats_clip"] {
        for at in [0, 1, 2] {
            let what = format!("{table} {at}");
            let dir = tempfile::tempdir().unwrap();
            let path = encrypted(dir.path());
            let pages = pages(&path, "leaf");
            let last = pages[table].len() - 1;
            let clips = |sql: &str| -> BTreeMap<i64, i64> {
                let conn = Connection::open(&path).unwrap();
                key(&path).apply(&conn).unwrap();
                let mut stmt = conn.prepare(sql).unwrap();
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
                rows.collect::<Result<_, _>>().unwrap()
            };
            let id_of = clips("SELECT seq, id FROM clips");
            damage(&path, pages[table][last * at / 2]);
            for page in &pages["clip_text_data"] {
                damage(&path, *page);
            }

            let mut store = open(&path);
            store.set_search_budget(Duration::from_secs(60));
            hits(&store, "filler");
            compact_to_the_end(&mut store);
            let readable = readable_clips(&store);
            let q = Query::parse("filler", 0, 0).unwrap();
            assert!(store.search_report(&q, 1000).unwrap().cut_short, "{what}");
            drop(store);
            let indexed = clips("SELECT id, 0 FROM clip_text_docsize");
            let indexed: BTreeSet<i64> = indexed.keys().map(|seq| id_of[seq]).collect();
            assert!(indexed.len() < CLIPS as usize, "{what}: not rebuilt");
            assert!(readable.len() > CLIPS as usize / 2, "{what}: {readable:?}");
            let left_out: Vec<_> = readable.difference(&indexed).collect();
            // It has no text.
            assert!(
                left_out.iter().all(|id| **id == BIG),
                "{what}: {left_out:?}"
            );
        }
    }
}

// The clips on such a page cannot be deleted, and each try ends the connection.
#[test]
fn clips_that_are_stuck_do_not_keep_the_others_in_an_encrypted_history() {
    let plain = tempfile::tempdir().unwrap();
    let plain = plain.path().join("clips.db");
    fs::write(&plain, &sample().plain).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let [left_plain, left_encrypted] = [&plain, &path].map(|path| {
        let leaves = &pages(path, "leaf")["formats"];
        let some: Vec<i64> = leaves.iter().copied().step_by(7).collect();
        some.iter().for_each(|page| damage(path, *page));
        let mut store = match path == &plain {
            true => Store::open(path).unwrap().store,
            false => open(path),
        };
        let mut steps = 0;
        while store.expire(&at_most(10), 0).unwrap() {
            steps += 1;
            assert!(steps < 200, "it never ends");
        }
        let rows = store.recent(1000, None).unwrap();
        rows.iter().map(|row| row.id.0).collect::<BTreeSet<_>>()
    });
    assert!(left_encrypted.is_superset(&(CLIPS - 9..=CLIPS).collect()));
    assert!((12..150).contains(&left_encrypted.len()));
    let more = left_encrypted.len().abs_diff(left_plain.len());
    assert!(more < 20, "{left_encrypted:?} {left_plain:?}");
}

// More than a step takes at a time. Whoever looks again finds the same ones for ever.
#[test]
fn a_hundred_clips_that_are_stuck_end_a_clean_up_of_an_encrypted_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let leaves = &pages(&path, "leaf")["formats"];
    leaves[..leaves.len() / 2]
        .iter()
        .for_each(|page| damage(&path, *page));
    let mut store = open(&path);
    let stuck = (1..=CLIPS).filter(|id| store.formats(ClipId(*id)).is_err());
    assert!(stuck.count() > 150);
    let mut steps = 0;
    while store.expire(&at_most(10), 0).unwrap() {
        steps += 1;
        assert!(steps < 20, "it never ends");
    }
}

#[test]
fn damage_that_nothing_has_met_is_found_in_an_encrypted_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let mut leaves = pages(&path, "leaf");
    leaves.remove("sqlite_schema");
    // Without its notes a history counts as damaged from the start.
    leaves.remove("meta");
    for (table, pages) in leaves {
        encrypted(dir.path());
        damage(&path, pages[pages.len() / 2]);
        let store = open(&path);
        assert!(!store.is_damaged().unwrap(), "{table}: met already");
        let checked = store.check(&Arc::default()).unwrap();
        // `compact` can make the search index again.
        let is_index = table.starts_with("clip_text");
        assert_eq!(checked == Checked::Fine, is_index, "{table}: {checked:?}");
        assert_eq!(store.is_damaged().unwrap(), !is_index, "{table}");
        drop(store);
        assert_eq!(names(dir.path()), ["clips.db", "clips.db.key"], "{table}");
    }
}

#[test]
fn a_check_of_an_encrypted_history_stops_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let page = pages(&path, "leaf")["formats"][0];
    damage(&path, page);
    let store = open(&path);
    let stop = Arc::new(true.into());
    assert_eq!(store.check(&stop).unwrap(), Checked::Interrupted);
    assert!(!store.is_damaged().unwrap());
    assert_eq!(previews(&store, 1).len(), 1);
    let checked = store.check(&Arc::default()).unwrap();
    assert!(matches!(checked, Checked::Damaged(_)));
}

// SQLCipher can give the end of a long value back as zeros and only refuse what comes after it.
#[test]
fn a_clip_with_a_damaged_page_is_never_given_out() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let long = pages(&path, "overflow")["formats"].clone();
    assert!(long.len() > 90);
    for page in long.iter().step_by(10).chain(long.last()) {
        let path = encrypted(dir.path());
        damage(&path, *page);
        let store = open(&path);
        assert!(store.formats(ClipId(BIG)).is_err(), "page {page}");
        assert_eq!(store.formats(ClipId(BIG + 1)).unwrap().len(), 1);
    }
}

// `Store::set_aside` renames the history first, then its log and then the key file.
#[test]
fn a_crash_while_a_history_is_set_aside_leaves_a_key_for_the_old_and_the_new_one() {
    for moved in [1, 2] {
        let dir = tempfile::tempdir().unwrap();
        let path = crashed(dir.path());
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let kept = format!("clips.db.kept-{}", now.unwrap().as_millis() + 1);
        for ending in ["", "-wal"].iter().take(moved) {
            let file = |name: &str| dir.path().join(format!("{name}{ending}"));
            fs::rename(file("clips.db"), file(&kept)).unwrap();
        }
        assert_eq!(found(Store::open(&path)), Found::KeyOnly);
        let of_the_old = ["", "-wal", ".key"].map(|ending| format!("{kept}{ending}"));
        let mut wanted = vec!["clips.db.key".to_string()];
        wanted.extend(of_the_old);
        wanted.sort();
        assert_eq!(names(dir.path()), wanted, "{moved} moved");

        let mut store = open(&path);
        assert!(store.key().unwrap().bytes() == &sample().key);
        let kept = dir.path().join(kept);
        let done = rescue_all(Rescue::open(&kept, &store), &mut store);
        assert_eq!(done, (CLIPS as u64 + 1, 0), "{moved} moved");
        assert_eq!(previews(&store, 1), ["only in the log"]);
        assert!(lock::unlock(&kept, PASSWORD).is_ok());
    }
}

// Two letters are too short for the index, so this reads one clip after the other.
#[test]
fn a_search_goes_on_behind_a_clip_that_cannot_be_read() {
    // With so few clips SQLite needs no more pages for the list of them, and it goes on after the
    // damage although no text can be read.
    for clips in [12, CLIPS] {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        let mut store = open(&path);
        let gone: Vec<ClipId> = (1..=CLIPS - clips).map(ClipId).collect();
        store.delete_now(&gone).unwrap();
        compact_to_the_end(&mut store);
        drop(store);
        let pages = pages(&path, "leaf")["formats"].clone();
        damage(&path, pages[pages.len() / 2]);

        let mut store = open(&path);
        store.set_search_budget(Duration::from_secs(60));
        let q = Query::parse("fi", 0, 0).unwrap();
        let found = store.search_report(&q, 1000).unwrap();
        assert!(found.cut_short, "{clips}");
        let found: BTreeSet<i64> = found.rows.iter().map(|row| row.id.0).collect();
        let mut readable = readable_clips(&store);
        readable.retain(|id| *id > BIG);
        assert!(readable.len() as i64 > clips / 3, "{clips}: {readable:?}");
        assert_eq!(found, readable, "{clips}");
    }
}

fn decrypt_page(page: &mut [u8], salt: usize) {
    // It ends with its start value and its checksum.
    let (text, end) = page.split_at_mut(4016);
    cbc::Decryptor::<Aes256>::new_from_slices(&sample().key, &end[..16])
        .unwrap()
        .decrypt_padded::<NoPadding>(&mut text[salt..])
        .unwrap();
}

// Every page of the history and of its log, decrypted.
fn disk_bytes(path: &Path) -> Vec<u8> {
    let mut file = fs::read(path).unwrap();
    let mut log = fs::read(path.with_file_name("clips.db-wal")).unwrap_or_default();
    for (i, page) in file.chunks_mut(4096).enumerate() {
        decrypt_page(page, if i == 0 { 16 } else { 0 });
    }
    for frame in log.get_mut(32..).unwrap_or_default().chunks_mut(24 + 4096) {
        let first = frame[..4] == [0, 0, 0, 1];
        decrypt_page(&mut frame[24..], if first { 16 } else { 0 });
    }
    file.extend(log);
    file
}

fn contains(hay: &[u8], needle: &str) -> bool {
    hay.windows(needle.len()).any(|w| w == needle.as_bytes())
}

#[test]
fn deleted_text_is_gone_after_compact() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    // As a whole, and as the search index has it.
    let traces = [SECRET, "жщъ", "щъэ", "wzzyxqjv"];
    let before = disk_bytes(&path);
    for trace in traces {
        assert!(contains(&before, trace), "{trace}");
    }
    let mut store = open(&path);
    assert_eq!(store.delete_now(&[ClipId(1), ClipId(BIG)]).unwrap(), 2);
    assert_eq!(compact_to_the_end(&mut store), CleanUp::Done);
    let after = disk_bytes(&path);
    for trace in traces {
        assert!(!contains(&after, trace), "{trace}");
    }
    assert!(contains(&after, &filler(3)));
}

type Everything = (Vec<Row>, Vec<Vec<Format>>, Vec<Group>, Vec<Format>);

fn everything(store: &Store) -> Everything {
    let rows = store.recent(1000, None).unwrap();
    let formats = rows.iter().map(|row| store.formats(row.id).unwrap());
    let formats = formats.collect();
    (
        rows,
        formats,
        store.groups().unwrap(),
        store.buffer(1).unwrap(),
    )
}

// Also looks for pages that are not in order. No store may be open.
fn assert_sound(path: &Path) {
    let conn = Connection::open(path).unwrap();
    if lock::is_encrypted(path).unwrap() {
        key(path).apply(&conn).unwrap();
    }
    let state: String = conn
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(state, "ok");
}

// The other program does its work and is killed, so all of it is only in the log.
fn killed_after(task: &str, path: &Path) {
    let mut child = other_program(task, path);
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    assert!(lines.any(|line| line.unwrap().ends_with("ready")));
    child.kill().unwrap();
    child.wait().unwrap();
    let log = fs::read(path.with_file_name("clips.db-wal")).unwrap();
    assert!(log.len() > 50_000, "{}", log.len());
}

fn lose_the_first_page(path: &Path) {
    let mut file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.write_all(&[0; 4096]).unwrap();
}

#[test]
fn a_backup_that_is_put_back_never_gets_the_log_of_the_old_history() {
    let sampled = tempfile::tempdir().unwrap();
    let wanted = everything(&open(&encrypted(sampled.path())));
    for (readable, gone) in [(false, false), (false, true), (true, false), (true, true)] {
        let what = format!("readable: {readable}, gone: {gone}");
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        if gone {
            killed_after("add", &path);
            fs::remove_file(&path).unwrap();
        } else {
            killed_after("mark", &path);
            lose_the_first_page(&path);
        }
        let before = files_in(dir.path());
        assert_eq!(found(Store::open(&path)), Found::KeyOnly, "{what}");
        assert_eq!(
            names(dir.path())
                .iter()
                .filter(|n| *n == "clips.db-wal")
                .count(),
            0
        );
        let old: Vec<_> = ["", "-wal", ".key"]
            .iter()
            .filter_map(|ending| Some((*ending, before.get(&format!("clips.db{ending}"))?)))
            .collect();
        assert_eq!(old.len(), if gone { 2 } else { 3 });
        assert!(
            is_aside(dir.path(), &old),
            "{what}: {:?}",
            names(dir.path())
        );

        let sample = sample();
        let backup = if readable {
            &sample.plain
        } else {
            &sample.encrypted
        };
        fs::write(&path, backup).unwrap();
        if readable {
            let key = key(&path);
            // It stays closed until the person has decided.
            let before = files_in(dir.path());
            for opened in [
                Store::open(&path),
                Store::open_with(&path, &key),
                Store::start_anew(&path, &key),
            ] {
                let refused = opened.err();
                assert!(
                    matches!(refused, Some(Error::NotEncrypted { .. })),
                    "{refused:?}"
                );
            }
            assert!(files_in(dir.path()) == before, "{what}");
            if gone {
                let key = lock::encrypt(&path, "another").unwrap();
                let store = Store::open_with(&path, &key).unwrap().store;
                assert!(everything(&store) == wanted, "{what}");
            } else {
                lock::stay_readable(&path).unwrap();
                let opened = Store::open(&path).unwrap();
                assert_eq!(opened.recovered_from, None, "{what}");
                assert!(everything(&opened.store) == wanted, "{what}");
                drop(opened);
                assert_sound(&path);
            }
            let kept = files_in(dir.path());
            let kept = kept
                .iter()
                .find(|(name, _)| name.starts_with("clips.db.key.old-"));
            assert!(*kept.unwrap().1 == sample.key_file);
        } else {
            assert!(everything(&open(&path)) == wanted, "{what}");
            assert_sound(&path);
            assert!(lock::stay_readable(&path).is_err());
        }
    }
}

#[test]
fn a_backup_that_cannot_be_encrypted_is_still_not_opened_unasked() {
    for damaged in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        fs::write(&path, &sample().plain).unwrap();
        // Another program has it open.
        let mut other = None;
        if damaged {
            damage(&path, pages(&path, "leaf")["formats"][3]);
        } else {
            let conn = Connection::open(&path).unwrap();
            conn.query_row("SELECT count(*) FROM clips", [], |_| Ok(()))
                .unwrap();
            other = Some(conn);
        }
        let before = files_in(dir.path());
        let e = lock::encrypt(&path, "another").err().unwrap();
        let known = matches!(
            (&e, damaged),
            (LockError::Damaged, true) | (LockError::Busy, false)
        );
        assert!(known, "{e:?}");
        assert_eq!(names(dir.path()), ["clips.db", "clips.db.key"]);
        assert!(files_in(dir.path())["clips.db.key"] == before["clips.db.key"]);
        for _ in 0..2 {
            let refused = Store::open(&path).err();
            assert!(
                matches!(refused, Some(Error::NotEncrypted { .. })),
                "{refused:?}"
            );
        }
        drop(other);
    }
}

// SQLite copies the log again after a power cut, so the history only looks lost.
#[test]
fn a_history_whose_first_page_is_in_its_log_comes_back_whole() {
    for readable in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        if readable {
            fs::write(&path, &sample().plain).unwrap();
            fs::remove_file(dir.path().join("clips.db.key")).unwrap();
        }
        killed_after("add", &path);
        lose_the_first_page(&path);
        let store = if readable {
            Store::open(&path).unwrap().store
        } else {
            assert_eq!(found(Store::open(&path)), Found::Encrypted);
            open(&path)
        };
        assert_eq!(store.recent(1000, None).unwrap().len() as i64, CLIPS + 50);
        assert_eq!(hits(&store, "added late"), 50);
        assert_eq!(hits(&store, SECRET), 1);
        drop(store);
        assert_sound(&path);
        assert_eq!(names(dir.path()).len(), if readable { 1 } else { 2 });
    }
}

#[test]
fn the_encryption_can_be_ended_without_the_key_file() {
    for damaged in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        let mut store = open(&path);
        let before = everything(&store);
        let key_file = dir.path().join("clips.db.key");
        if damaged {
            fs::write(&key_file, "rubbish").unwrap();
        } else {
            fs::remove_file(&key_file).unwrap();
        }
        assert!(lock::unlock(&path, PASSWORD).is_err());
        // The history has to stay open if it does not work at first.
        fs::create_dir(dir.path().join("clips.db.new")).unwrap();
        refused(&mut store, Store::decrypt);
        fs::remove_dir(dir.path().join("clips.db.new")).unwrap();

        let store = changed(store, Store::decrypt);
        assert!(everything(&store) == before);
        drop(store);
        drop(Store::open(&path).unwrap());
        assert_sound(&path);
        assert_eq!(names(dir.path()), ["clips.db"]);
    }
}

// What the other program says that can write no file larger than this. Not with `sh`: that counts in
// blocks of 512 bytes on Linux and of 1024 on macOS, and `bash` in kilobytes on both.
//
// It can leave its log beside a history that is larger than this. On macOS SQLite cannot copy the log
// back then, because the system refuses to set the length of the file, although that stays the same.
#[cfg(unix)]
fn with_a_limit(task: &str, path: &Path, kilobytes: u32) -> String {
    let limited = format!("trap '' XFSZ; ulimit -f {kilobytes}; exec \"$0\" \"$@\"");
    let run = Command::new("bash")
        .args(["-c", &limited])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", "what_the_other_program_does", "--nocapture"])
        .env("HOARDLING_TASK", task)
        .env("HOARDLING_PATH", path)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&run.stdout).into_owned();
    assert!(run.status.success(), "{task}: {said}");
    said
}

// With the key file, the next opening deletes what is left. Without it, everything readable is kept,
// because it can be the last copy.
#[cfg(unix)]
#[test]
fn an_unfinished_copy_gives_its_room_back_when_the_key_file_is_lost() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let said = with_a_limit("lose the key and decrypt", &path, 256);
    assert!(said.contains("DriveFull, open: 400"), "{said}");
    assert!(!dir.path().join("clips.db.new").exists());
    fs::write(dir.path().join("clips.db.key"), &sample().key_file).unwrap();
    assert_eq!(open(&path).recent(1000, None).unwrap().len() as i64, CLIPS);
    assert_eq!(names(dir.path()), ["clips.db", "clips.db.key"]);
}

fn holds(dir: &Path, wanted: &[u8]) -> bool {
    files_in(dir).values().any(|file| file == wanted)
}

// A readable backup was put in place of a history that was moved away without its key file, and
// something from an earlier change could not be deleted before.
#[test]
fn opening_a_readable_history_never_deletes_the_key_file_of_another() {
    for left in [".old", ".new"] {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        fs::write(&path, &sample().plain).unwrap();
        fs::write(dir.path().join(format!("clips.db{left}")), &sample().plain).unwrap();
        let said = Store::open(&path).err();
        assert!(holds(dir.path(), &sample().key_file), "{left}: {said:?}");
        assert!(
            matches!(said, Some(Error::NotEncrypted { .. })),
            "{left}: {said:?}"
        );
    }
}

// The key file was lost while the history was open, and the one that was put back does not fit.
#[test]
fn turning_the_encryption_off_keeps_a_key_file_that_does_not_fit() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let store = open(&path);
    fs::write(dir.path().join("clips.db.key"), &other_key().0).unwrap();
    drop(changed(store, Store::decrypt));
    assert!(holds(dir.path(), &other_key().0), "{:?}", names(dir.path()));
}

// The readable copy could not be deleted after the change, and later the history was lost. Its log
// is still there.
#[test]
fn the_last_readable_copy_never_gets_the_log_of_the_encrypted_history() {
    let mut wrong = Vec::new();
    for encrypt in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        killed_after("add", &path);
        fs::remove_file(&path).unwrap();
        fs::write(dir.path().join("clips.db.old"), &sample().plain).unwrap();
        let first = Store::open(&path).err();
        assert!(
            matches!(first, Some(Error::NotEncrypted { .. })),
            "{first:?}"
        );
        let opened = if encrypt {
            lock::encrypt(&path, "another")
                .map_err(Error::Lock)
                .and_then(|key| Store::open_with(&path, &key))
        } else {
            lock::stay_readable(&path).unwrap();
            Store::open(&path)
        };
        let clips = opened.and_then(|opened| Ok(opened.store.recent(1000, None)?.len()));
        if clips.as_ref().ok() != Some(&(CLIPS as usize)) {
            let whole = holds(dir.path(), &sample().plain);
            wrong.push(format!(
                "encrypt: {encrypt}, {clips:?}, the copy is still whole somewhere: {whole}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// Another Hoardling is at work on the history just then.
fn closed_by_a_refused_change(path: &Path) -> Store {
    let mut store = open(path);
    let lock_file = fs::File::open(path.with_extension("db.lock")).unwrap();
    let other = lock::hold_lock(lock_file).unwrap();
    assert!(store.decrypt().closed.is_some());
    drop(other);
    store
}

// Without its first page the history cannot be opened, but its other pages are newer than the copy.
#[test]
fn an_old_readable_copy_does_not_replace_a_newer_history() {
    for is_closed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        let store = is_closed.then(|| closed_by_a_refused_change(&path));
        killed_after("mark", &path);
        lose_the_first_page(&path);
        let newer = fs::read(&path).unwrap();
        fs::write(dir.path().join("clips.db.old"), &sample().plain).unwrap();
        let said = match store {
            Some(mut store) => store.open_again().err(),
            None => Store::open(&path).err(),
        };
        // It has to be named as well, because the person is asked now, and nothing else tells of it.
        match said {
            Some(Error::NotEncrypted {
                recovered_from: Some(kept),
            }) => assert!(fs::read(kept).unwrap() == newer),
            said => panic!("{said:?} {:?}", names(dir.path())),
        }
    }
}

#[test]
fn a_readable_copy_goes_once_the_key_has_opened_the_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let copies = ["clips.db.new", "clips.db.old"].map(|name| dir.path().join(name));
    let leave = || {
        for copy in &copies {
            fs::write(copy, &sample().plain).unwrap();
        }
    };
    leave();
    let said = Store::open(&path).err();
    assert!(
        matches!(&said, Some(Error::NeedsPassword { plain_copy, .. }) if plain_copy.is_some()),
        "{said:?}"
    );
    assert!(copies.iter().all(|copy| copy.exists()));
    let mut store = open(&path);
    assert!(!copies.iter().any(|copy| copy.exists()));

    // The same if the history was closed for a change that was refused.
    let lock_file = fs::File::open(dir.path().join("clips.db.lock")).unwrap();
    let other = lock::hold_lock(lock_file).unwrap();
    assert!(store.decrypt().closed.is_some());
    leave();
    drop(other);
    store.open_again().unwrap();
    assert!(!copies.iter().any(|copy| copy.exists()));
}

#[test]
fn the_last_readable_copy_stays_beside_a_key_file_that_does_not_fit() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    fs::write(dir.path().join("clips.db.old"), &sample().plain).unwrap();
    fs::write(dir.path().join("clips.db.key"), &other_key().0).unwrap();
    let _ = Store::open(&path).err();
    let key = lock::unlock_with_login(&path, &other_key().1).unwrap();
    let refused = Store::open_with(&path, &key).err();
    assert!(matches!(
        refused,
        Some(Error::Lock(LockError::KeyDoesNotFit))
    ));
    assert!(
        holds(dir.path(), &sample().plain),
        "{:?}",
        names(dir.path())
    );
}

// The key file is of another history, so the copy is all that anybody can still read.
#[test]
fn starting_anew_keeps_the_last_readable_copy() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    fs::write(dir.path().join("clips.db.old"), &sample().plain).unwrap();
    fs::write(dir.path().join("clips.db.key"), &other_key().0).unwrap();
    let key = lock::unlock_with_login(&path, &other_key().1).unwrap();
    let opened = Store::start_anew(&path, &key).unwrap();
    assert!(previews(&opened.store, 1).is_empty());
    let copy = opened.plain_copy.unwrap();
    drop(opened.store);
    for _ in 0..2 {
        let opened = Store::open_with(&path, &key).unwrap();
        assert_eq!(opened.plain_copy.as_ref(), Some(&copy));
        assert!(fs::read(&copy).unwrap() == sample().plain);
        assert!(fs::read(copy.with_extension("")).unwrap() == sample().encrypted);
    }
}

// Something is in the way when "Turn encryption off" gives the finished copy the name of the history.
fn stopped_at_the_last_step(store: &mut Store, path: &Path) {
    let in_the_way = path.with_extension("db.old");
    fs::create_dir_all(in_the_way.join("x")).unwrap();
    refused(store, Store::decrypt);
    fs::remove_dir_all(in_the_way).unwrap();
}

#[test]
fn turning_the_encryption_off_works_once_nothing_is_in_the_way_any_more() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let mut store = open(&path);
    fs::remove_file(dir.path().join("clips.db.key")).unwrap();
    for i in 0..3 {
        stopped_at_the_last_step(&mut store, &path);
        store.add(&text(&format!("after try {i}"), 1000)).unwrap();
    }
    let store = changed(store, Store::decrypt);
    assert_eq!(store.recent(1000, None).unwrap().len() as i64, CLIPS + 3);
    drop(store);
    assert_eq!(names(dir.path()), ["clips.db"]);
}

// Hoardling writes the version last.
fn unfinished() -> Vec<u8> {
    let mut copy = sample().plain.clone();
    copy[60..64].fill(0);
    copy
}

#[test]
fn an_unfinished_copy_does_not_keep_the_encryption_from_being_turned_off() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let store = open(&path);
    fs::remove_file(dir.path().join("clips.db.key")).unwrap();
    fs::write(dir.path().join("clips.db.new"), unfinished()).unwrap();
    drop(changed(store, Store::decrypt));
    assert_eq!(names(dir.path()), ["clips.db"]);
}

#[test]
fn the_last_readable_copy_becomes_the_history_if_the_person_wants_that() {
    for key_file in [None, Some(&b"rubbish"[..]), Some(&other_key().0[..])] {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        let mut store = open(&path);
        fs::remove_file(dir.path().join("clips.db.key")).unwrap();
        stopped_at_the_last_step(&mut store, &path);
        drop(store);
        if let Some(bytes) = key_file {
            fs::write(dir.path().join("clips.db.key"), bytes).unwrap();
        }
        // A second call has nothing left to do.
        for _ in 0..2 {
            lock::use_readable_copy(&path).unwrap();
        }
        let opened = Store::open(&path).unwrap();
        assert_eq!(opened.plain_copy, None);
        let clips = opened.store.recent(1000, None).unwrap();
        assert_eq!(clips.len() as i64, CLIPS);
        drop(opened);
        let kept = Store::set_aside(&path).unwrap();
        fs::remove_file(kept).unwrap();
        let left = files_in(dir.path());
        assert!(
            left.values()
                .any(|file| !file.starts_with(b"SQLite") && file.len() > 4096)
        );
        if let Some(bytes) = key_file {
            assert!(left.values().any(|file| file == bytes));
        }
    }
}

#[test]
fn only_a_finished_copy_is_offered() {
    let (plain, encrypted_one) = (&sample().plain, &sample().encrypted);
    let unfinished = &unfinished();
    for (new, old, wanted) in [
        (None, None, None),
        (Some(unfinished), None, None),
        (Some(encrypted_one), Some(encrypted_one), None),
        (Some(unfinished), Some(plain), Some("clips.db.old")),
        (Some(plain), Some(plain), Some("clips.db.new")),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        for (name, bytes) in [("clips.db.new", new), ("clips.db.old", old)] {
            if let Some(bytes) = bytes {
                fs::write(dir.path().join(name), bytes).unwrap();
            }
        }
        let before = files_in(dir.path());
        let offered = lock::complete_copy(&path);
        assert_eq!(offered, wanted.map(|name| dir.path().join(name)));
        assert!(files_in(dir.path()) == before);
        // The two agree.
        assert_eq!(lock::use_readable_copy(&path).is_ok(), wanted.is_some());
    }
}

fn damaged_copy() -> Vec<u8> {
    let mut copy = sample().plain.clone();
    let middle = copy.len() / 2 / 4096 * 4096;
    copy[middle..][..20 * 4096].fill(0xff);
    copy
}

// Turning the encryption off was tried twice after the key file was lost.
#[test]
fn a_damaged_copy_does_not_hide_a_good_one() {
    let plain = &sample().plain;
    let damaged = damaged_copy();
    // SQLite describes the damage in the first one, and for this one the check itself fails.
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("copy.db");
    fs::write(&copy, plain).unwrap();
    damage(&copy, pages(&copy, "leaf")["clip_text_config"][0]);
    let refused = fs::read(&copy).unwrap();
    for (older, newer, is_good) in [
        (plain, &damaged, true),
        (plain, &refused, true),
        (&refused, &damaged, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        fs::remove_file(dir.path().join("clips.db.key")).unwrap();
        fs::write(dir.path().join("clips.db.old"), older).unwrap();
        fs::write(dir.path().join("clips.db.new"), newer).unwrap();
        let before = files_in(dir.path());
        let done = lock::use_readable_copy(&path);
        if is_good {
            done.unwrap();
            let store = Store::open(&path).unwrap().store;
            assert_eq!(store.recent(1000, None).unwrap().len() as i64, CLIPS);
            // It can have clips that the older one lacks.
            assert!(holds(dir.path(), newer));
        } else {
            assert!(matches!(done, Err(LockError::Damaged)), "{done:?}");
            assert!(files_in(dir.path()) == before);
        }
    }
}

#[test]
fn a_copy_that_is_missing_unfinished_or_damaged_does_not_take_the_place_of_the_history() {
    for (copy, wanted) in [
        (None, LockError::CopyFailed),
        (Some(unfinished()), LockError::CopyFailed),
        (Some(damaged_copy()), LockError::Damaged),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        fs::remove_file(dir.path().join("clips.db.key")).unwrap();
        if let Some(copy) = copy {
            fs::write(dir.path().join("clips.db.new"), copy).unwrap();
        }
        let before = files_in(dir.path());
        let said = lock::use_readable_copy(&path).unwrap_err();
        assert_eq!(said.to_string(), wanted.to_string());
        assert!(files_in(dir.path()) == before);
    }
}

// The key file is lost, turning the encryption off fails at its last step, and the person quits and
// chooses "Start a new history".
#[test]
fn a_new_history_is_empty_and_the_last_readable_copy_goes_only_with_the_old_one() {
    for ending in ["new", "old"] {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        let mut store = open(&path);
        fs::remove_file(dir.path().join("clips.db.key")).unwrap();
        stopped_at_the_last_step(&mut store, &path);
        drop(store);
        let copy = path.with_extension(format!("db.{ending}"));
        fs::rename(path.with_extension("db.new"), &copy).unwrap();
        match Store::open(&path).err() {
            Some(Error::NeedsPassword { plain_copy, .. }) => {
                assert_eq!(plain_copy.as_ref(), Some(&copy));
            }
            said => panic!("{said:?}"),
        }
        let bytes = fs::read(&copy).unwrap();

        let kept = Store::set_aside(&path).unwrap();
        let copy = PathBuf::from(format!("{}.readable", kept.display()));
        for _ in 0..2 {
            let store = Store::open(&path).unwrap().store;
            assert!(previews(&store, 1).is_empty());
            assert!(fs::read(&copy).unwrap() == bytes);
            assert!(lock::is_encrypted(&kept).unwrap());
            assert_eq!(lock::plain_copy(&path), None, "nothing is encrypted here");
        }

        // Only its name, because SQLite tells the folder without the links that lead there.
        let is_listed = |store: &Store| {
            let copies = listed(store);
            copies.len() == 1 && copies[0].file_name() == copy.file_name()
        };
        let mut store = Store::open(&path).unwrap().store;
        assert!(is_listed(&store));
        let done = store.encrypt(PASSWORD);
        assert!(done.refused.is_none() && done.closed.is_none());
        assert_eq!(done.plain_copy.as_ref(), Some(&copy));
        assert!(is_listed(&store));
        let clips = Store::open(&copy).unwrap().store.recent(1000, None);
        assert_eq!(clips.unwrap().len() as i64, CLIPS);
        // Its key file is lost.
        Store::delete_set_aside(&kept).unwrap();
        assert!(!kept.exists() && !copy.exists());
        assert_eq!(lock::plain_copy(&path), None);
        assert!(listed(&store).is_empty());
    }
}

fn listed(store: &Store) -> Vec<PathBuf> {
    let copies = store.copies_before_update().unwrap();
    assert!(copies.iter().all(|copy| copy.is_readable));
    copies.into_iter().map(|copy| copy.path).collect()
}

// `plain_copy` says nothing there, because nobody who opens it has asked for a password.
#[test]
fn a_readable_copy_beside_a_readable_history_is_listed_until_the_person_deletes_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    fs::remove_file(dir.path().join("clips.db.key")).unwrap();
    fs::write(dir.path().join("clips.db.old"), &sample().plain).unwrap();
    fs::write(dir.path().join("clips.db.new"), unfinished()).unwrap();
    lock::use_readable_copy(&path).unwrap();

    let opened = Store::open(&path).unwrap();
    assert_eq!(opened.plain_copy, None);
    let mut store = opened.store;
    let copies = listed(&store);
    let [copy] = &copies[..] else {
        panic!("{copies:?}")
    };
    // It has a name of its own, without a history beside it.
    let alone = copy.to_str().unwrap().strip_suffix(".readable").unwrap();
    assert!(alone.contains(".kept-") && !Path::new(alone).exists());

    store.delete(&[ClipId(1)]).unwrap();
    store.forget_deleted().unwrap();
    assert_eq!(store.check(&Arc::default()).unwrap(), Checked::Fine);
    drop(store);
    let store = Store::open(&path).unwrap().store;
    assert_eq!(listed(&store), [&**copy]);
    assert!(fs::read(copy).unwrap() == unfinished());
    // The encrypted history was set aside too. It is no copy.
    Store::delete_set_aside(copy).unwrap();
    assert!(listed(&store).is_empty());
}

// Something else has removed the history. Nothing is set aside then, and the copy from before the
// last update is all that is left.
#[test]
fn the_last_copy_is_told_when_an_encrypted_history_is_gone() {
    for start in [Store::open_with, Store::start_anew] {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        // Its time is over.
        let made = now.as_millis() - 8 * 86_400_000;
        let copy = dir.path().join(format!("clips.db.before-update-{made}"));
        fs::rename(&path, &copy).unwrap();
        fs::copy(
            path.with_extension("db.key"),
            copy.with_extension(format!("before-update-{made}.key")),
        )
        .unwrap();

        match Store::open(&path).err() {
            Some(Error::NeedsPassword {
                found: Found::KeyOnly,
                recovered_from,
                ..
            }) => {
                assert_eq!(recovered_from.as_ref(), Some(&copy));
            }
            said => panic!("{said:?}"),
        }
        for created in [true, false] {
            let opened = start(&path, &key(&path)).unwrap();
            assert_eq!(opened.created, created);
            assert_eq!(opened.recovered_from.as_ref(), Some(&copy));
            assert_eq!(opened.store.check(&Arc::default()).unwrap(), Checked::Fine);
        }
        let mut store = start(&path, &key(&path)).unwrap().store;
        rescue_all(Rescue::open(&copy, &store), &mut store);
        assert_eq!(store.recent(1000, None).unwrap().len() as i64, CLIPS);
        // Nothing needs it any more.
        assert_eq!(store.check(&Arc::default()).unwrap(), Checked::Fine);
        assert!(!copy.exists());
    }
}

// The key file is lost, and the program ended while it turned the encryption off. The clips are copied
// first, so all of them can be in the copy.
#[test]
fn an_unfinished_copy_outlives_a_new_history() {
    let unfinished = unfinished();
    for what in ["set aside", "start anew", "history gone", "older copy used"] {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        let key_file = dir.path().join("clips.db.key");
        fs::write(dir.path().join("clips.db.new"), &unfinished).unwrap();
        let mut key = None;
        match what {
            "set aside" => {
                fs::remove_file(key_file).unwrap();
                Store::set_aside(&path).unwrap();
            }
            "start anew" => {
                fs::write(key_file, &other_key().0).unwrap();
                key = Some(lock::unlock_with_login(&path, &other_key().1).unwrap());
            }
            "history gone" => {
                fs::remove_file(&path).unwrap();
                key = Some(lock::unlock_with_login(&path, &sample().key).unwrap());
            }
            _ => {
                fs::remove_file(key_file).unwrap();
                fs::write(dir.path().join("clips.db.old"), &sample().plain).unwrap();
                lock::use_readable_copy(&path).unwrap();
            }
        }
        for _ in 0..2 {
            let opened = match &key {
                Some(key) => Store::start_anew(&path, key),
                None => Store::open(&path),
            };
            let named = opened.unwrap().plain_copy;
            assert_eq!(named.is_some(), key.is_some(), "{what}");
        }
        let left = files_in(dir.path());
        let copy = left.iter().find(|(_, file)| **file == unfinished);
        let (name, _) = copy.unwrap_or_else(|| panic!("{what}: {:?}", left.keys()));
        assert!(name.ends_with(".readable"), "{what}: {name}");

        let other = tempfile::tempdir().unwrap();
        let mut store = Store::open(&other.path().join("clips.db")).unwrap().store;
        rescue_all(Rescue::open(&dir.path().join(name), &store), &mut store);
        let clips = store.recent(1000, None).unwrap().len();
        assert_eq!(clips as i64, CLIPS, "{what}");
    }
}

#[test]
fn of_two_copies_both_stay_when_the_history_is_set_aside() {
    for old in [&sample().plain, &sample().encrypted] {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        let mut file = fs::File::create(dir.path().join("clips.db.old")).unwrap();
        file.write_all(old).unwrap();
        // The same bytes from the same moment would count as a second name of the history.
        file.set_modified(std::time::UNIX_EPOCH).unwrap();
        drop(file);
        let mut newer = sample().plain.clone();
        // The number of changes, so that the two differ.
        newer[27] ^= 1;
        fs::write(dir.path().join("clips.db.new"), &newer).unwrap();
        let kept = Store::set_aside(&path).unwrap();
        for _ in 0..2 {
            let store = Store::open(&path).unwrap().store;
            assert!(previews(&store, 1).is_empty());
            assert!(fs::read(format!("{}.readable", kept.display())).unwrap() == newer);
            let left = files_in(dir.path());
            // The history itself is one of the two encrypted ones.
            let wanted = if old == &sample().plain { 1 } else { 2 };
            assert_eq!(left.values().filter(|file| *file == old).count(), wanted);
            assert!(fs::read(&kept).unwrap() == sample().encrypted);
        }
    }
}

// One that nobody names would stay for ever, and anybody could read it.
#[test]
fn each_readable_copy_is_named_beside_a_new_encrypted_history() {
    // The program ended while it overwrote this one.
    let mut half = sample().plain.clone();
    let middle = half.len() / 2;
    half[16..middle].fill(0);
    let plain = &sample().plain;
    for copies in [&[(".old", plain), (".new", plain)][..], &[(".old", &half)]] {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        fs::write(dir.path().join("clips.db.key"), &other_key().0).unwrap();
        for (ending, bytes) in copies {
            fs::write(dir.path().join(format!("clips.db{ending}")), bytes).unwrap();
        }
        let key = lock::unlock_with_login(&path, &other_key().1).unwrap();
        drop(Store::start_anew(&path, &key).unwrap());
        // One after the other, as the person deletes them.
        for _ in copies {
            let copy = Store::open_with(&path, &key).unwrap().plain_copy.unwrap();
            Store::delete_set_aside(&copy).unwrap();
        }
        let left = files_in(dir.path());
        let readable = left.iter().find(|(_, file)| file.starts_with(b"SQLite"));
        assert_eq!(readable.map(|(name, _)| name), None);
    }
}

#[test]
fn a_readable_copy_is_set_aside_with_a_damaged_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(20 * 4096).unwrap();
    drop(file);
    let damaged = fs::read(&path).unwrap();
    fs::write(dir.path().join("clips.db.old"), &sample().plain).unwrap();
    for _ in 0..2 {
        let opened = Store::open_with(&path, &key(&path)).unwrap();
        let kept = opened.recovered_from.unwrap();
        assert!(fs::read(kept).unwrap() == damaged);
        assert!(holds(dir.path(), &sample().plain));
    }
}

// A change was cut short, and then somebody has put a backup in the place of the history.
#[test]
fn a_backup_never_costs_the_copies_that_a_change_has_left() {
    for copy in [&sample().plain, &unfinished()] {
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup.db");
        let mut store = Store::open(&backup).unwrap().store;
        store.add(&text("in the backup", 1)).unwrap();
        drop(store);
        let path = encrypted(dir.path());
        fs::rename(&backup, &path).unwrap();
        // As on a drive without hard links, just before the swap of `decrypt`.
        fs::write(dir.path().join("clips.db.old"), &sample().encrypted).unwrap();
        fs::write(dir.path().join("clips.db.new"), copy).unwrap();
        for _ in 0..2 {
            let said = Store::open(&path).err();
            assert!(matches!(said, Some(Error::NotEncrypted { .. })), "{said:?}");
            assert!(holds(dir.path(), copy));
            assert!(is_aside(dir.path(), &[("", &sample().encrypted)]));
        }
        lock::stay_readable(&path).unwrap();
        assert_eq!(
            previews(&Store::open(&path).unwrap().store, 10),
            ["in the backup"]
        );
        let left = names(dir.path());
        assert!(
            !left
                .iter()
                .any(|name| name.ends_with("db.new") || name.ends_with("db.old")),
            "{left:?}"
        );
    }
}

// One start as another user, for example with sudo, leaves a lock file that only that user can open.
// Root can open everything, so as root this needs `setpriv --bounding-set -dac_override`.
#[cfg(unix)]
#[test]
fn a_lock_file_that_cannot_be_opened_does_not_shut_the_history() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    drop(open(&path));
    let lock_file = dir.path().join("clips.db.lock");
    fs::set_permissions(&lock_file, fs::Permissions::from_mode(0o0)).unwrap();
    if fs::File::open(&lock_file).is_ok() {
        return;
    }
    assert_eq!(found(Store::open(&path)), Found::Encrypted);
    let store = open(&path);
    assert_eq!(store.recent(1000, None).unwrap().len() as i64, CLIPS);
}

// It was closed for a change that was refused, and then the other one made the change.
#[test]
fn a_store_that_is_closed_while_another_hoardling_changes_it_does_not_call_it_damage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    fs::write(&path, &sample().plain).unwrap();
    let mut store = Store::open(&path).unwrap().store;
    let lock_file = fs::OpenOptions::new()
        .write(true)
        .open(dir.path().join("clips.db.lock"))
        .unwrap();
    let other = lock::hold_lock(lock_file).unwrap();
    let done = store.encrypt(PASSWORD);
    assert!(matches!(done.refused, Some(LockError::InUse)));
    assert!(matches!(done.closed, Some(Error::Lock(LockError::InUse))));
    drop(other);
    let key = lock::encrypt(&path, PASSWORD).unwrap();

    let said = store.open_again().err();
    assert!(
        matches!(said, Some(Error::NeedsPassword { .. })),
        "{said:?}"
    );

    // The same the other way round.
    drop(store);
    let mut store = Store::open_with(&path, &key).unwrap().store;
    let lock_file = fs::File::open(dir.path().join("clips.db.lock")).unwrap();
    let other = lock::hold_lock(lock_file).unwrap();
    assert!(store.decrypt().closed.is_some());
    drop(other);
    lock::decrypt(&path, &key).unwrap();
    let said = store.open_again().err();
    assert!(matches!(said, Some(Error::NotEncrypted { .. })), "{said:?}");
}

// The store was closed for a change that was refused, and then the other one turned the encryption off
// and on again.
#[test]
fn a_history_with_a_new_password_is_not_called_damaged() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let mut store = closed_by_a_refused_change(&path);
    lock::decrypt(&path, &key(&path)).unwrap();
    drop(lock::encrypt(&path, "a new password").unwrap());
    let said = store.open_again().err();
    assert!(
        matches!(said, Some(Error::NeedsPassword { .. })),
        "{said:?}"
    );

    // With the key file of the store, nobody can tell this from damage.
    fs::write(dir.path().join("clips.db.key"), &sample().key_file).unwrap();
    let said = store.open_again().err();
    assert!(
        matches!(said, Some(Error::Lock(LockError::KeyDoesNotFit))),
        "{said:?}"
    );
}

#[test]
fn an_older_history_is_not_forgotten_with_a_newer_one_that_is_encrypted() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let key = key(&path);
    // Each new history has the same key as the one before.
    let set_aside = || {
        let kept = Store::set_aside(&path).unwrap();
        let key_file = format!("{}.key", kept.display());
        fs::copy(key_file, dir.path().join("clips.db.key")).unwrap();
        kept
    };
    let first = set_aside();
    let store = Store::open_with(&path, &key).unwrap().store;
    drop(Rescue::open(&first, &store).unwrap());
    drop(store);
    let second = set_aside();
    let store = Store::open_with(&path, &key).unwrap().store;
    drop(Rescue::open(&second, &store).unwrap());
    store.forget_recovered().unwrap();
    drop(store);
    let opened = Store::open_with(&path, &key).unwrap();
    assert_eq!(opened.recovered_from, Some(first));
}

// The limit does what a quota does: SQLite only says "disk I/O error" for it.
#[cfg(unix)]
#[test]
fn a_limit_on_the_size_of_a_file_is_told_as_a_full_drive() {
    let sampled = tempfile::tempdir().unwrap();
    let wanted = everything(&open(&encrypted(sampled.path())));
    for (task, readable, kilobytes) in [
        ("open", true, 16),
        ("open", false, 16),
        ("start", true, 64),
        ("start", false, 64),
        ("encrypt", true, 256),
        ("decrypt", false, 256),
    ] {
        let anew = task == "start";
        let task = if anew { "open" } else { task };
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        if readable {
            fs::write(&path, &sample().plain).unwrap();
            fs::remove_file(dir.path().join("clips.db.key")).unwrap();
        }
        if anew {
            fs::remove_file(&path).unwrap();
        }
        let before = files_in(dir.path());
        let said = with_a_limit(task, &path, kilobytes);
        assert!(said.contains("DriveFull"), "{task} {readable}: {said}");
        let mut left = names(dir.path());
        left.retain(|name| name != "clips.db-wal");
        if !anew {
            assert!(left.iter().eq(before.keys()), "{task} {readable}: {left:?}");
        }
        if task == "open" && !anew {
            assert!(files_in(dir.path()) == before, "{readable}");
        }
        let store = if readable {
            Store::open(&path).unwrap().store
        } else {
            open(&path)
        };
        if anew {
            assert!(previews(&store, 1).is_empty(), "{readable}");
            continue;
        }
        assert!(everything(&store) == wanted, "{task} {readable}");
    }
}

#[test]
fn turning_it_on_and_off_keeps_the_history_and_the_settings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    fs::write(&path, &sample().plain).unwrap();
    let mut store = Store::open(&path).unwrap().store;
    store.set_max_clip_bytes(5000);
    store.add(&text("only in the log", 1000)).unwrap();
    store.delete(&[ClipId(7)]).unwrap();
    store.end_undo().unwrap();
    store.delete(&[ClipId(8), ClipId(9)]).unwrap();
    let before = everything(&store);

    let store = changed(store, |s| s.encrypt(PASSWORD));
    assert!(store.key().is_some() && lock::is_encrypted(&path).unwrap());
    assert!(everything(&store) == before);
    let mut store = changed(store, Store::decrypt);
    assert!(store.key().is_none() && !lock::is_encrypted(&path).unwrap());
    assert!(everything(&store) == before);

    assert_eq!(hits(&store, "only in the log"), 1);
    let long = store.add(&text(&"x".repeat(5001), 1)).unwrap();
    assert_eq!(long, Added::TooLarge);
    assert_eq!(store.undo_delete().unwrap(), Some(2));
    assert_eq!(store.undo_delete().unwrap(), None, "that one was given up");
    drop(store);
    assert_eq!(names(dir.path()), ["clips.db"]);
}

#[test]
fn failed_change_reopens_the_old_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    // Another program has the history open.
    fs::write(&path, &sample().plain).unwrap();
    let other = Store::open(&path).unwrap().store;
    let mut store = Store::open(&path).unwrap().store;
    let e = refused(&mut store, |s| s.encrypt(PASSWORD));
    assert!(matches!(e, LockError::Busy), "{e:?}");
    assert!(store.key().is_none());
    store.add(&text("newest", 1000)).unwrap();
    assert_eq!(previews(&store, 1), ["newest"]);
    drop((store, other));
    assert_eq!(names(dir.path()), ["clips.db"]);

    let path = encrypted(dir.path());
    let other = open(&path);
    let mut store = open(&path);
    let e = refused(&mut store, Store::decrypt);
    assert!(matches!(e, LockError::Busy), "{e:?}");
    assert!(store.key().unwrap().bytes() == &sample().key);
    store.add(&text("newest", 1000)).unwrap();
    assert_eq!(previews(&store, 1), ["newest"]);
    drop((store, other));
    assert_eq!(names(dir.path()), ["clips.db", "clips.db.key"]);
    assert_eq!(hits(&open(&path), "newest"), 1);
}

#[test]
fn a_damaged_history_stays_as_it_is_when_the_encryption_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    fs::write(&path, &sample().plain).unwrap();
    damage(&path, pages(&path, "leaf")["formats"][3]);
    let mut store = Store::open(&path).unwrap().store;
    let e = refused(&mut store, |s| s.encrypt(PASSWORD));
    assert!(matches!(e, LockError::Damaged), "{e:?}");
    assert!(store.key().is_none());
    assert_eq!(hits(&store, &filler(CLIPS)), 1);
    drop(store);
    assert_eq!(names(dir.path()), ["clips.db"]);

    let path = encrypted(dir.path());
    damage(&path, pages(&path, "leaf")["formats"][3]);
    let mut store = open(&path);
    let e = refused(&mut store, Store::decrypt);
    assert!(matches!(e, LockError::Damaged), "{e:?}");
    assert!(store.key().unwrap().bytes() == &sample().key);
    assert_eq!(hits(&store, &filler(CLIPS)), 1);
    drop(store);
    assert_eq!(names(dir.path()), ["clips.db", "clips.db.key"]);
}

#[test]
fn only_a_history_in_a_file_can_be_encrypted() {
    let mut store = Store::in_memory().unwrap();
    store.add(&text("in memory", 1)).unwrap();
    let e = refused(&mut store, |s| s.encrypt(PASSWORD));
    assert!(matches!(e, LockError::Io(_)), "{e:?}");
    assert!(store.key().is_none());
    assert_eq!(previews(&store, 10), ["in memory"]);
    // One that is readable cannot be decrypted, and the other way round.
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let mut store = open(&path);
    let e = refused(&mut store, |s| s.encrypt("another"));
    assert!(matches!(e, LockError::Io(_)), "{e:?}");
    assert!(store.key().unwrap().bytes() == &sample().key);
    drop(store);
    assert_eq!(names(dir.path()), ["clips.db", "clips.db.key"]);
    let mut store = changed(open(&path), Store::decrypt);
    let e = refused(&mut store, Store::decrypt);
    assert!(matches!(e, LockError::Io(_)), "{e:?}");
    assert_eq!(hits(&store, &filler(CLIPS)), 1);
}

// A folder of that name cannot be deleted like a file, just as a copy that another program has
// open on Windows.
#[test]
fn a_readable_copy_that_stays_is_told_each_time() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let copy = dir.path().join("clips.db.new");
    fs::create_dir(&copy).unwrap();
    let told = Some(copy.clone());
    match Store::open(&path).map(|opened| opened.recovered_from) {
        Err(Error::NeedsPassword { plain_copy, .. }) => assert_eq!(plain_copy, told),
        other => panic!("{other:?}"),
    }
    let mut opened = Store::open_with(&path, &key(&path)).unwrap();
    assert_eq!(opened.plain_copy, told);
    let done = opened.store.decrypt();
    assert!(done.refused.is_some());
    assert_eq!(done.plain_copy, told);
    drop(opened);

    fs::remove_file(&path).unwrap();
    let anew = Store::open_with(&path, &key(&path)).unwrap();
    assert_eq!(anew.plain_copy, told);
    drop(anew);
    fs::remove_dir(&copy).unwrap();
    drop(open(&path));
}

fn rescue_all(rescue: Result<Rescue, Error>, into: &mut Store) -> (u64, u64) {
    let mut rescue = rescue.unwrap();
    while rescue.step(into).unwrap() {}
    (rescue.copied, rescue.unreadable)
}

#[test]
fn clips_come_back_from_a_damaged_encrypted_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = crashed(dir.path());
    drop(open(&path));
    let pages = pages(&path, "leaf");
    for page in [pages["formats"][3], pages["clips"][3], pages["meta"][0]] {
        damage(&path, page);
    }
    let kept = Store::set_aside(&path).unwrap();
    let before = fs::read(&kept).unwrap();
    fs::copy(
        dir.path().join(format!("{}.key", kept.display())),
        dir.path().join("clips.db.key"),
    )
    .unwrap();
    let mut store = Store::open_with(&path, &key(&path)).unwrap().store;
    let (copied, unreadable) = rescue_all(Rescue::open(&kept, &store), &mut store);
    assert_eq!(copied + unreadable, CLIPS as u64 + 1);
    assert!((1..60).contains(&unreadable), "{unreadable}");
    assert_eq!(previews(&store, 1), ["only in the log"]);
    assert_eq!(hits(&store, SECRET), 1);
    assert_eq!(store.pinned().unwrap().len(), 1);
    assert!(fs::read(&kept).unwrap() == before);
}

#[test]
fn clips_come_back_from_a_history_with_another_key() {
    let dir = tempfile::tempdir().unwrap();
    let kept = encrypted(dir.path());
    let new = tempfile::tempdir().unwrap();
    let path = new.path().join("clips.db");
    for encrypt in [false, true] {
        let mut store = Store::open(&path).unwrap().store;
        if encrypt {
            store = changed(store, |s| s.encrypt("another"));
        }
        let needs = Rescue::open(&kept, &store).err();
        assert!(
            matches!(needs, Some(Error::NeedsPassword { .. })),
            "{needs:?}"
        );
        let wrong = lock::unlock(&kept, "another").err();
        assert!(matches!(wrong, Some(LockError::WrongPassword)));
        let key = lock::unlock(&kept, PASSWORD).unwrap();
        let done = rescue_all(Rescue::open_with(&kept, &key, &store), &mut store);
        assert_eq!(done, (CLIPS as u64, 0));
        assert_eq!(hits(&store, SECRET), 1);
        let ids: Vec<ClipId> = store
            .recent(1000, None)
            .unwrap()
            .iter()
            .map(|row| row.id)
            .collect();
        store.delete_now(&ids).unwrap();
    }
    assert!(fs::read(&kept).unwrap() == sample().encrypted);
}

#[test]
fn no_error_tells_a_clip_a_password_or_a_key() {
    let mut said = Vec::new();
    let mut hear = |e: Option<Error>| {
        let e = e.unwrap();
        said.push(format!("{e} {e:?}"));
    };
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    hear(Store::open(&path).err());
    let key = key(&path);
    let all = pages(&path, "leaf");
    for page in [all["formats"][0], all["clips"][0], all["meta"][0]] {
        damage(&path, page);
    }
    let mut store = open(&path);
    hear(store.formats(ClipId(1)).err());
    hear(store.row(ClipId(1)).err());
    hear(store.add(&text(SECRET, 1)).err());
    hear(store.set_text(ClipId(3), SECRET).err());
    hear(store.set_title(ClipId(3), Some(SECRET)).err());
    hear(Some(Error::Lock(refused(&mut store, Store::decrypt))));
    drop(store);
    damage(&path, 1);
    hear(Store::open_with(&path, &key).err());
    fs::write(dir.path().join("clips.db.key"), &other_key().0).unwrap();
    hear(Store::open_with(&path, &key).err());
    hear(lock::unlock(&path, PASSWORD).err().map(Error::Lock));

    let digits: String = sample().key.iter().map(|b| format!("{b:02x}")).collect();
    for message in said {
        for secret in ["secret", "жщъ", PASSWORD, &digits, &digits[..12]] {
            assert!(!message.to_lowercase().contains(secret), "{message}");
        }
        assert!(
            !message.contains(&format!("{:?}", &sample().key[..4])[1..10]),
            "{message}"
        );
    }
    // Sorting would otherwise write clips to a file outside the history.
    let conn = Connection::open_in_memory().unwrap();
    let options = "SELECT group_concat(compile_options, ' ') FROM pragma_compile_options";
    let options: String = conn.query_row(options, [], |r| r.get(0)).unwrap();
    assert!(options.contains("TEMP_STORE=2"), "{options}");
}

// This test program again, as a second Hoardling.
fn other_program(task: &str, path: &Path) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "what_the_other_program_does", "--nocapture"])
        .env("HOARDLING_TASK", task)
        .env("HOARDLING_PATH", path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap()
}

// What comes after this word in the lines that have it.
fn said(lines: &mut impl Iterator<Item = std::io::Result<String>>, word: &str) -> Vec<String> {
    lines
        .filter_map(|line| Some(line.unwrap().split_once(word)?.1.trim().to_owned()))
        .collect()
}

#[test]
fn what_the_other_program_does() {
    let Ok(task) = std::env::var("HOARDLING_TASK") else {
        return;
    };
    let path = PathBuf::from(std::env::var("HOARDLING_PATH").unwrap());
    if task == "start" {
        let key = lock::unlock(&path, PASSWORD).unwrap();
        println!("ready");
        // All of them begin when their input is closed.
        std::io::stdin().read_to_end(&mut Vec::new()).unwrap();
        let mut opened = Store::open_with(&path, &key).unwrap();
        let me = format!("from {}", std::process::id());
        opened.store.add(&text(&me, 1)).unwrap();
        println!("start {me}");
        return;
    }
    let open = || match Store::open(&path) {
        Err(Error::NeedsPassword { .. }) => {
            Store::open_with(&path, &lock::unlock(&path, PASSWORD).unwrap())
        }
        // One that was killed while it encrypted leaves its key file.
        Err(Error::NotEncrypted { .. }) => {
            let _ = lock::stay_readable(&path);
            Store::open(&path)
        }
        opened => opened,
    };
    match &*task {
        "open" => return println!("{:?}", open().err()),
        "encrypt" => return println!("{:?}", open().unwrap().store.encrypt(PASSWORD).refused),
        "decrypt" => return println!("{:?}", open().unwrap().store.decrypt().refused),
        "lose the key and decrypt" => {
            let mut store = open().unwrap().store;
            fs::remove_file(path.with_file_name("clips.db.key")).unwrap();
            let done = store.decrypt();
            assert!(done.closed.is_none(), "{:?}", done.closed);
            let clips = store.recent(1000, None).unwrap().len();
            return println!("{:?}, open: {clips}", done.refused.unwrap());
        }
        "add" | "mark" => {
            let mut store = open().unwrap().store;
            if task == "mark" {
                // The first change after the opening always writes the first page. This one ends
                // with an empty log, and what comes then changes nothing that the page counts.
                store.delete_now(&[ClipId(3)]).unwrap();
                compact_to_the_end(&mut store);
            }
            for i in 1..=50 {
                if task == "add" {
                    store
                        .add(&text(&format!("added late {i}"), 2000 + i))
                        .unwrap();
                } else {
                    store.set_template(ClipId(i * 7), true).unwrap();
                }
            }
            println!("ready");
            loop {
                std::thread::park();
            }
        }
        "close" | "close after a change" => {
            let mut opened = open().unwrap();
            if task != "close" {
                assert!(opened.store.encrypt(PASSWORD).refused.is_none());
            }
            opened.store.add(&text("a clip", 1)).unwrap();
            let mut line = String::new();
            println!("open now");
            std::io::stdin().read_line(&mut line).unwrap();
            drop(opened);
            println!("ready");
            std::io::stdin().read_line(&mut line).unwrap();
            return;
        }
        "everything" => {
            let me = std::process::id();
            for i in 0..=i64::MAX {
                let mut store = match open() {
                    Ok(opened) => {
                        if let Some(kept) = opened.recovered_from {
                            println!("error: set aside as {kept:?}");
                        }
                        opened.store
                    }
                    Err(e) => {
                        println!("error {e:?}");
                        continue;
                    }
                };
                for j in 0..3 {
                    let clip = format!("clip {me} {i} {j}");
                    match store.add(&text(&clip, i)) {
                        Ok(_) => println!("added {clip}"),
                        Err(e) => println!("error of add {e:?}"),
                    }
                }
                if i % 2 == 0 {
                    std::thread::sleep(Duration::from_millis(u64::from(me) % 40));
                    continue;
                }
                let on = store.key().is_none();
                let done = if on {
                    store.encrypt(PASSWORD)
                } else {
                    store.decrypt()
                };
                match (done.refused, done.closed) {
                    (None, None) => println!("turned {}", if on { "on" } else { "off" }),
                    (refused, None) => println!("refused {refused:?}"),
                    (refused, closed) => println!("error: closed {refused:?} {closed:?}"),
                }
            }
        }
        _ => {}
    }
    let (sender, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        std::io::stdin().read_to_end(&mut Vec::new()).unwrap();
        sender.send(()).unwrap();
    });
    let mut added = 0;
    while ended.try_recv().is_err() {
        let opened = match Store::open(&path) {
            Err(Error::NeedsPassword { .. }) => {
                let Ok(key) = lock::unlock(&path, PASSWORD) else {
                    continue;
                };
                Store::open_with(&path, &key)
            }
            opened => opened,
        };
        // Only what the store has taken counts. The rest is for the app to keep.
        let Ok(mut opened) = opened else {
            continue;
        };
        assert_eq!(opened.recovered_from, None);
        for _ in 0..5 {
            let clip = text(&format!("while it changed {added}"), added);
            if opened.store.add(&clip).is_ok() {
                added += 1;
            }
        }
        drop(opened);
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("adds {added}");
}

#[test]
fn a_clip_that_arrives_during_a_change_is_in_the_history_afterwards() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let mut store = Store::open(&path).unwrap().store;
    for i in 1..=100 {
        store.add(&text(&filler(i), i)).unwrap();
    }
    let mut child = other_program("adds", &path);
    let mut changes = 0;
    for _ in 0..200 {
        let done = if store.key().is_some() {
            store.decrypt()
        } else {
            store.encrypt(PASSWORD)
        };
        assert!(done.closed.is_none(), "{:?}", done.closed);
        match done.refused {
            None => changes += 1,
            Some(LockError::Busy | LockError::InUse) => {}
            Some(other) => panic!("{other:?}"),
        }
        if changes == 6 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(child.stdin.take());
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let added: usize = said(&mut lines, "adds")[0].parse().unwrap();
    assert!(child.wait().unwrap().success());
    assert!(
        changes >= 2 && added >= 10,
        "{changes} changes, {added} clips"
    );
    assert_eq!(hits(&store, "while it changed"), added.min(1000));
    let rows = store.recent(u32::MAX, None).unwrap();
    assert_eq!(rows.len(), 100 + added);
}

#[test]
fn two_that_start_at_once_share_one_new_history() {
    for _ in 0..5 {
        let dir = tempfile::tempdir().unwrap();
        let path = crashed(dir.path());
        fs::remove_file(&path).unwrap();
        let mut all = [(); 3].map(|()| other_program("start", &path));
        let mut out = all.each_mut().map(|child| {
            let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
            assert!(lines.any(|line| line.unwrap().ends_with("ready")));
            lines
        });
        for child in &mut all {
            drop(child.stdin.take());
        }
        let mut wanted: Vec<String> = out
            .iter_mut()
            .flat_map(|lines| said(lines, "start"))
            .collect();
        for child in &mut all {
            assert!(child.wait().unwrap().success());
        }
        wanted.sort();
        let mut there = previews(&open(&path), 10);
        there.sort();
        assert_eq!(there, wanted);
        let left = names(dir.path());
        let logs = left.iter().filter(|name| name.ends_with("-wal"));
        assert_eq!(logs.count(), 1, "{left:?}");
    }
}

// An answer that says damage has to mean that nothing was changed, or the caller does it twice.
#[test]
fn a_change_that_reports_damage_was_not_made() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let all: BTreeSet<i64> = ["leaf", "internal", "overflow"]
        .iter()
        .flat_map(|kind| pages(&path, kind).into_values().flatten())
        .collect();
    let (mut wrong, mut refused) = (Vec::new(), 0);
    for page in all {
        fs::write(&path, &sample().encrypted).unwrap();
        damage(&path, page);
        let Ok(opened) = Store::open_with(&path, &key(&path)) else {
            continue;
        };
        let mut store = opened.store;
        if opened.recovered_from.is_some() {
            continue;
        }
        let count = |store: &Store, name: &str| {
            let groups = store.groups().ok()?;
            Some(groups.iter().filter(|g| g.name == name).count())
        };
        let done = store.add_group(None, "another").is_ok();
        if let Some(there) = count(&store, "another")
            && there != usize::from(done)
        {
            wrong.push(format!("page {page}: add_group {done}, {there} there"));
        }
        let done = store.add(&text("quite new", 5000));
        let there = store
            .recent(3, None)
            .map(|rows| rows.iter().any(|r| r.preview == "quite new"));
        match (&done, there) {
            (Ok(Added::New(_)), Ok(true)) | (Err(_), Ok(false)) | (_, Err(_)) => {}
            other => wrong.push(format!("page {page}: add {other:?}")),
        }
        refused += usize::from(done.is_err());
        let deleted = store.delete(&[ClipId(300)]);
        if let Ok(row) = store.row(ClipId(300))
            && row.is_none() != (matches!(deleted, Ok(1)))
        {
            wrong.push(format!(
                "page {page}: delete {deleted:?}, row {}",
                row.is_some()
            ));
        }
        drop(store);
        for name in ["clips.db-wal", "clips.db-shm"] {
            let _ = fs::remove_file(dir.path().join(name));
        }
    }
    println!("{refused} adds refused");
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// A crash between two of the renames of `Store::set_aside`.
#[test]
fn a_crash_while_an_encrypted_history_is_set_aside_by_hand_loses_nothing() {
    let sampled = tempfile::tempdir().unwrap();
    let source = crashed(sampled.path());
    let whole = files_in(sampled.path());
    for moved in 1..=3 {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        for name in whole.keys() {
            fs::copy(source.with_file_name(name), dir.path().join(name)).unwrap();
        }
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis();
        for ending in ["", "-wal", ".key"].iter().take(moved) {
            let to = dir.path().join(format!("clips.db.kept-{ms}{ending}"));
            fs::rename(dir.path().join(format!("clips.db{ending}")), to).unwrap();
        }
        let said = Store::open(&path).err();
        let wanted: Vec<_> = ["", "-wal", ".key"]
            .iter()
            .map(|ending| (*ending, &whole[&format!("clips.db{ending}")]))
            .collect();
        assert!(
            is_aside(dir.path(), &wanted),
            "{moved}: {said:?} {:?}",
            names(dir.path())
        );
    }
}

// Adds clips, turns the encryption on and off, and is killed at any moment.
#[test]
#[ignore = "takes a minute"]
fn three_that_add_and_change_and_are_killed_lose_no_clip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    drop(Store::open(&path).unwrap());
    let said = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let start = || {
        let mut child = other_program("everything", &path);
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let said = said.clone();
        let reader = std::thread::spawn(move || {
            for line in lines.map_while(Result::ok) {
                said.lock().unwrap().push(line);
            }
        });
        (child, reader)
    };
    let mut running: Vec<_> = (0..3).map(|_| start()).collect();
    let seconds = std::env::var("HOARDLING_SECONDS").map_or(60, |s| s.parse().unwrap());
    let until = std::time::Instant::now() + Duration::from_secs(seconds);
    let (mut kills, mut n) = (0, 12345u64);
    while std::time::Instant::now() < until {
        n = n
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        std::thread::sleep(Duration::from_millis(200 + (n >> 33) % 1500));
        let (mut child, reader) = running.remove(((n >> 40) % 3) as usize);
        child.kill().unwrap();
        child.wait().unwrap();
        reader.join().unwrap();
        kills += 1;
        running.push(start());
    }
    for (mut child, reader) in running {
        child.kill().unwrap();
        child.wait().unwrap();
        reader.join().unwrap();
    }
    let said = said.lock().unwrap();
    let count = |word: &str| said.iter().filter(|line| line.contains(word)).count();
    println!(
        "{kills} kills, {} clips, on {}, off {}, refused {}",
        count("added "),
        count("turned on"),
        count("turned off"),
        count("refused")
    );
    let mut errors: Vec<_> = said.iter().filter(|l| l.contains("error")).collect();
    errors.sort();
    errors.dedup();
    println!("{errors:#?}");
    println!("left: {:?}", names(dir.path()));
    if matches!(Store::open(&path), Err(Error::NotEncrypted { .. })) {
        lock::stay_readable(&path).unwrap();
    }
    let store = match Store::open(&path) {
        Err(Error::NeedsPassword { .. }) => {
            Store::open_with(&path, &lock::unlock(&path, PASSWORD).unwrap()).unwrap()
        }
        opened => opened.unwrap(),
    };
    assert_eq!(store.recovered_from, None);
    let there: BTreeSet<String> = previews(&store.store, u32::MAX).into_iter().collect();
    let missing: Vec<_> = said
        .iter()
        .filter_map(|line| line.split_once("added "))
        .filter(|(_, clip)| !there.contains(*clip))
        .collect();
    assert!(missing.is_empty(), "{missing:?}");
    println!("left: {:?}", names(dir.path()));
}

// Nothing of the key is left in the memory of a program that has closed the history.
#[cfg(target_os = "linux")]
#[test]
fn the_key_is_wiped_once_the_history_is_closed() {
    for task in ["close", "close after a change"] {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        if task != "close" {
            fs::write(&path, &sample().plain).unwrap();
            fs::remove_file(dir.path().join("clips.db.key")).unwrap();
        }
        let mut child = other_program(task, &path);
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut counts = Vec::new();
        for word in ["open now", "ready"] {
            assert!(lines.any(|line| line.unwrap().ends_with(word)));
            let key = *lock::unlock(&path, PASSWORD).unwrap().bytes();
            let digits: String = key.iter().map(|b| format!("{b:02x}")).collect();
            let maps = fs::read_to_string(format!("/proc/{}/maps", child.id())).unwrap();
            let mut memory = fs::File::open(format!("/proc/{}/mem", child.id())).unwrap();
            let mut count = 0;
            for line in maps.lines().filter(|l| l.contains(" rw")) {
                let (from, to) = line.split(' ').next().unwrap().split_once('-').unwrap();
                let from = u64::from_str_radix(from, 16).unwrap();
                let to = u64::from_str_radix(to, 16).unwrap();
                let mut bytes = vec![0; (to - from) as usize];
                memory.seek(SeekFrom::Start(from)).unwrap();
                if memory.read_exact(&mut bytes).is_err() {
                    continue;
                }
                count += bytes.windows(16).filter(|w| *w == &key[..16]).count();
                count += bytes
                    .windows(32)
                    .filter(|w| *w == digits.as_bytes()[..32].as_ref())
                    .count();
            }
            counts.push(count);
            child.stdin.as_mut().unwrap().write_all(b"\n").unwrap();
        }
        child.wait().unwrap();
        println!("{task}: {counts:?}");
        assert!(counts[0] > 0, "the search finds nothing at all");
        assert_eq!(counts[1], 0, "{task}: still there after closing");
    }
}

fn import(store: &mut Store, file: &[u8]) -> Outcome {
    let read = |each: &mut Clips<'_>| {
        for entry in Reader::new(file)? {
            each(Ok(entry?.into()));
        }
        Ok::<(), ArchiveError>(())
    };
    store.import(read, |_| true).unwrap()
}

// A copy with its key file, as the app makes it.
fn backed_up(store: &Store, path: &Path, to: &Path) {
    store.backup(to).unwrap();
    if store.key().is_some() {
        let [from, to] = [path, to].map(|history| format!("{}.key", history.display()));
        fs::copy(from, to).unwrap();
    }
}

#[test]
fn an_encrypted_history_syncs_imports_and_backs_up_like_a_readable_one() {
    let [plain, encrypted] = [false, true].map(|is_encrypted| {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        if !is_encrypted {
            fs::remove_file(dir.path().join("clips.db.key")).unwrap();
            fs::write(&path, &sample().plain).unwrap();
        }
        let open = |path: &Path| match is_encrypted {
            true => open(path),
            false => Store::open(path).unwrap().store,
        };
        let mut store = open(&path);
        let mut done: Vec<String> = Vec::new();
        let mut note = |what: &dyn std::fmt::Debug| done.push(format!("{what:?}"));

        let received = text("theirs", 900);
        let Added::New(id) = store.add_received(&received, "desk").unwrap() else {
            panic!("it is new")
        };
        note(&store.details(id).unwrap().unwrap().received_from);
        note(&store.head(id, Kind::Text, 3).unwrap());
        note(&store.take_back(id, &received.hash(), "laptop").unwrap());
        note(&store.add_made(&received).unwrap());
        note(&store.take_back(id, &received.hash(), "desk").unwrap());
        note(&store.holds(id).unwrap());
        let received = text("taken back", 901);
        let Added::New(id) = store.add_received(&received, "desk").unwrap() else {
            panic!("it is new")
        };
        note(&store.take_back(id, &received.hash(), "desk").unwrap());
        note(&store.holds(id).unwrap());
        let mut image = text("an image", 902);
        image.formats[0].name = "image/png".into();
        let Added::New(id) = store.add(&image).unwrap() else {
            panic!("it is new")
        };
        note(&store.set_image(id, b"another image").unwrap());
        note(&store.clear_history().unwrap());
        note(&store.take_cleared());
        note(&(store.clips().unwrap(), store.clearable().unwrap()));
        note(&store.deleted_waiting().unwrap());
        note(&store.undo_delete().unwrap());
        let mut usage = store.usage(&at_most(300), 1000).unwrap();
        (usage.path, usage.file_bytes) = (None, 0);
        note(&usage);

        let mut file = Vec::new();
        let ids: Vec<ClipId> = store
            .recent(1000, None)
            .unwrap()
            .iter()
            .map(|r| r.id)
            .collect();
        note(&store.export(&ids, &mut file).unwrap());
        store.delete_now(&ids[..50]).unwrap();
        note(&import(&mut store, &file));
        note(&hits(&store, "filler"));
        assert_eq!(compact_to_the_end(&mut store), CleanUp::Done);

        let to = dir.path().join("backup.db");
        backed_up(&store, &path, &to);
        let key = store.key().map(DbKey::bytes).copied();
        let key = key.map(|bytes| lock::unlock_with_login(&to, &bytes).unwrap());
        note(&check_backup(&to, key.as_ref()).unwrap());
        store.note_private(&[id]).unwrap();
        store.add(&text("after the backup", 2000)).unwrap();
        drop(store);
        let kept = restore(&to, key.as_ref().map(Unlock::Key), &path).unwrap();
        let mut store = open(&path);
        note(&everything(&store));
        let mut rescue = Rescue::open(&kept.unwrap(), &store).unwrap();
        note(&rescue.holds_private());
        while rescue.step(&mut store).unwrap() {}
        note(&(rescue.copied, rescue.unreadable));
        note(&previews(&store, 3));
        assert_eq!(store.check(&Arc::default()).unwrap(), Checked::Fine);
        drop(store);
        assert_sound(&path);
        done
    });
    for (plain, encrypted) in plain.iter().zip(&encrypted) {
        assert_eq!(plain, encrypted);
    }
    assert_eq!(plain.len(), encrypted.len());
}

#[test]
fn an_encrypted_backup_is_taken_if_no_more_than_its_search_index_is_damaged() {
    let from = tempfile::tempdir().unwrap();
    let mut leaves = pages(&encrypted(from.path()), "leaf");
    leaves.remove("sqlite_schema");
    for (table, pages) in leaves {
        let backup = encrypted(from.path());
        damage(&backup, pages[pages.len() / 2]);
        let key = key(&backup);
        let is_index = table.starts_with("clip_text");
        let checked = check_backup(&backup, Some(&key));
        assert_eq!(checked.is_ok(), is_index, "{table}: {checked:?}");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let restored = restore(&backup, Some(Unlock::Key(&key)), &path);
        assert_eq!(restored.is_ok(), is_index, "{table}: {restored:?}");
        if is_index {
            let mut store = open(&path);
            store.set_search_budget(Duration::from_secs(60));
            store.delete_now(&[ClipId(CLIPS)]).unwrap();
            // It cannot always make the index again, and then the search reads the clips.
            compact_to_the_end(&mut store);
            assert_eq!(hits(&store, "filler") as i64, CLIPS - 3, "{table}");
        } else {
            assert!(names(dir.path()).is_empty(), "{table}");
        }
    }
}

// After the first page that cannot be read SQLite counts all the pages behind it as damaged too.
#[test]
fn a_long_encrypted_backup_is_taken_if_no_more_than_its_search_index_is_damaged() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let mut store = open(&path);
    for i in 1000..1060 {
        let long: String = (0..60).map(|part| filler(i * 1000 + part)).collect();
        store.add(&text(&long, i)).unwrap();
    }
    drop(store);
    let whole = fs::read(&path).unwrap();
    let leaves = &pages(&path, "leaf")["clip_text_data"];
    assert!(leaves.len() > 100, "{}", leaves.len());
    for page in [leaves[0], leaves[leaves.len() / 2], *leaves.last().unwrap()] {
        fs::write(&path, &whole).unwrap();
        damage(&path, page);
        let checked = check_backup(&path, Some(&key(&path)));
        assert_eq!(checked.unwrap() as i64, CLIPS + 60, "page {page}");
    }
}

#[test]
fn an_import_goes_on_in_an_encrypted_history_with_a_damaged_search_index() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path());
    let mut file = Vec::new();
    let store = open(&path);
    let ids: Vec<ClipId> = (1..=CLIPS).map(ClipId).collect();
    store.export(&ids, &mut file).unwrap();
    drop(store);
    for table in ["clip_text_data", "clip_text_docsize"] {
        let path = encrypted(dir.path());
        let mut store = open(&path);
        store.delete_now(&ids[..CLIPS as usize / 2]).unwrap();
        drop(store);
        for page in &pages(&path, "leaf")[table] {
            damage(&path, *page);
        }
        let mut store = open(&path);
        store.set_search_budget(Duration::from_secs(60));
        let came = import(&mut store, &file);
        assert_eq!((came.added, came.merged), (200, 200), "{table}");
        assert_eq!(store.recent(1000, None).unwrap().len() as i64, CLIPS);
        for _ in 0..2 {
            assert_eq!(hits(&store, SECRET), 1, "{table}");
            compact_to_the_end(&mut store);
        }
    }
}

// The key file is lost and the history gone. A change has left this copy, and it has all the clips.
#[test]
fn a_restored_history_does_not_cost_an_unfinished_copy() {
    let from = tempfile::tempdir().unwrap();
    let backup = encrypted(from.path());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    fs::write(dir.path().join("clips.db.new"), unfinished()).unwrap();
    assert_eq!(
        restore(&backup, Some(Unlock::Key(&key(&backup))), &path).unwrap(),
        None
    );
    for _ in 0..2 {
        let opened = Store::open_with(&path, &key(&path)).unwrap();
        let copy = opened.plain_copy.expect("somebody has to tell the person");
        assert!(fs::read(copy).unwrap() == unfinished());
    }
}

// What is at the place cannot be opened, and that is why the person restores a backup.
#[test]
fn a_restore_keeps_an_encrypted_history_that_nothing_opens_any_more() {
    let from = tempfile::tempdir().unwrap();
    let backup = encrypted(from.path());
    let key = key(&backup);
    for what in ["first page", "zeros", "another key", "no key file"] {
        let dir = tempfile::tempdir().unwrap();
        let path = encrypted(dir.path());
        let mut store = open(&path);
        store.add(&text("newer than the backup", 1000)).unwrap();
        drop(store);
        let key_file = dir.path().join("clips.db.key");
        match what {
            "first page" => damage(&path, 1),
            "zeros" => lose_the_first_page(&path),
            "another key" => fs::write(&key_file, &other_key().0).unwrap(),
            _ => fs::remove_file(&key_file).unwrap(),
        }
        let history = fs::read(&path).unwrap();
        let key_file = fs::read(&key_file).ok();
        let kept = restore(&backup, Some(Unlock::Key(&key)), &path).unwrap();
        let opened = Store::open_with(&path, &key).unwrap();
        assert_eq!(opened.store.clips().unwrap() as i64, CLIPS, "{what}");
        // Without a beginning it was set aside before, and is still to be rescued.
        assert_eq!(kept.is_none(), what == "zeros");
        assert_eq!(opened.recovered_from.is_some(), what == "zeros");
        let kept = kept.or(opened.recovered_from).unwrap();
        assert!(fs::read(&kept).unwrap() == history, "{what}");
        let kept_key = fs::read(format!("{}.key", kept.display())).ok();
        assert!(kept_key == key_file, "{what}");
    }
}

// All that lies in the tables, except for the search index and the notes.
fn rows(path: &Path) -> Vec<String> {
    let conn = Connection::open(path).unwrap();
    if lock::is_encrypted(path).unwrap() {
        let key = lock::unlock(path, PASSWORD).unwrap();
        key.apply(&conn).unwrap();
    }
    let mut all = Vec::new();
    for table in ["clips", "formats", "clip_groups", "buffers", "apps"] {
        let mut stmt = conn
            .prepare(&format!("SELECT * FROM {table} ORDER BY id"))
            .unwrap();
        let columns = stmt.column_count();
        let mut rows = stmt.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let values = (0..columns).map(|at| row.get::<_, Value>(at).unwrap());
            all.push(format!("{table} {:?}", values.collect::<Vec<_>>()));
        }
    }
    all
}

// Written by 0.1.0, which could not encrypt a history, with all that it can store. It was killed
// then, and the last clip is only in the log.
fn from_the_first_version(dir: &Path) -> PathBuf {
    let path = dir.join("clips.db");
    fs::write(&path, include_bytes!("fixtures/first-version.sqlite")).unwrap();
    let log = include_bytes!("fixtures/first-version-log.bin");
    fs::write(dir.join("clips.db-wal"), log).unwrap();
    path
}

#[test]
fn a_history_of_the_first_version_opens_and_is_encrypted_without_a_loss() {
    let dir = tempfile::tempdir().unwrap();
    let wanted = rows(&from_the_first_version(dir.path()));
    let has = |what: &str| wanted.iter().filter(|row| row.starts_with(what)).count();
    let seen = ["clips", "formats", "clip_groups", "buffers", "apps"].map(has);
    assert_eq!(seen, [19, 23, 3, 4, 1]);

    let shown = |store: &Store| {
        let ids: Vec<ClipId> = (1..=20).map(ClipId).collect();
        let details = ids.iter().map(|id| store.details(*id).unwrap());
        let originals = ids.iter().map(|id| store.original(*id).unwrap());
        let words = ["größe", "你好", "a page", "only in the log", "Editor"];
        let found = words.map(|word| hits(store, word));
        assert_eq!(found, [10, 10, 1, 1, 0]);
        let organised = (store.pinned().unwrap(), store.hotkeys().unwrap());
        let lists = (details.collect::<Vec<_>>(), originals.collect::<Vec<_>>());
        (
            everything(store),
            organised,
            lists,
            store.buffer(3).unwrap(),
        )
    };
    let dir = tempfile::tempdir().unwrap();
    let path = from_the_first_version(dir.path());
    let opened = Store::open(&path).unwrap();
    assert!(!opened.created);
    assert_eq!(opened.recovered_from, None);
    assert_eq!(opened.saved_before_update, None);
    let readable = shown(&opened.store);
    assert_eq!(readable.0.0.len(), 18);
    assert_eq!(opened.store.check(&Arc::default()).unwrap(), Checked::Fine);
    drop(opened);
    assert_eq!(rows(&path), wanted);

    // It is encrypted from there, once out of its log and once after a start.
    for killed in [true, false] {
        if killed {
            from_the_first_version(dir.path());
            drop(lock::encrypt(&path, PASSWORD).unwrap());
        } else {
            let store = Store::open(&path).unwrap().store;
            drop(changed(store, |s| s.encrypt(PASSWORD)));
        }
        assert_eq!(names(dir.path()), ["clips.db", "clips.db.key"]);
        assert_eq!(rows(&path), wanted);
        let key = lock::unlock(&path, PASSWORD).unwrap();
        let mut store = Store::open_with(&path, &key).unwrap().store;
        assert!(shown(&store) == readable);
        assert_eq!(store.check(&Arc::default()).unwrap(), Checked::Fine);
        store = changed(store, Store::decrypt);
        assert!(shown(&store) == readable);
    }
    // The delete is as old as the file, and an undo is only possible for some minutes.
    Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE clips SET deleted_at = unixepoch() * 1000 WHERE deleted_at IS NOT NULL",
            [],
        )
        .unwrap();
    let mut store = Store::open(&path).unwrap().store;
    assert_eq!(store.undo_delete().unwrap(), Some(1));
}
