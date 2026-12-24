use hoardling_core::{Added, Capture, ClipId, Error, Format, Kind, Origin, Store};
use std::fs;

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

fn new_id(added: Added) -> ClipId {
    match added {
        Added::New(id) => id,
        other => panic!("expected a new clip, got {other:?}"),
    }
}

fn previews(store: &Store, limit: u32) -> Vec<String> {
    let rows = store.recent(limit, None).unwrap();
    rows.into_iter().map(|r| r.preview).collect()
}

#[test]
fn newest_first() {
    let mut store = Store::in_memory().unwrap();
    for (i, word) in ["one", "two", "three"].iter().enumerate() {
        store.add(&text(word, i as i64)).unwrap();
    }
    assert_eq!(previews(&store, 10), ["three", "two", "one"]);
    let top = &store.recent(1, None).unwrap()[0];
    assert_eq!(top.kind, Kind::Text);
    assert_eq!(top.source_app.as_deref(), Some("notes"));
    assert_eq!(top.size, 5);
    assert_eq!(top.used_at, 2);
}

#[test]
fn equal_timestamps_keep_insertion_order() {
    let mut store = Store::in_memory().unwrap();
    for word in ["a", "b", "c"] {
        store.add(&text(word, 7)).unwrap();
    }
    assert_eq!(previews(&store, 10), ["c", "b", "a"]);
}

#[test]
fn paging_has_no_gaps_or_repeats() {
    let mut store = Store::in_memory().unwrap();
    for i in 0..250 {
        store.add(&text(&format!("clip {i}"), 1)).unwrap();
    }
    let mut seen = Vec::new();
    let mut before = None;
    loop {
        let page = store.recent(100, before).unwrap();
        let Some(last) = page.last() else { break };
        before = Some(last.seq);
        seen.extend(page.into_iter().map(|r| r.preview));
    }
    let expected: Vec<String> = (0..250).rev().map(|i| format!("clip {i}")).collect();
    assert_eq!(seen, expected);
}

#[test]
fn copying_again_moves_to_top() {
    let mut store = Store::in_memory().unwrap();
    let first = new_id(store.add(&text("first", 1)).unwrap());
    store.add(&text("second", 2)).unwrap();

    let mut again = text("first", 3);
    again.formats.push(Format {
        name: "text/html".into(),
        data: b"<b>first</b>".to_vec(),
    });
    assert_eq!(store.add(&again).unwrap(), Added::Moved(first));

    assert_eq!(previews(&store, 10), ["first", "second"]);
    let names: Vec<String> = store
        .formats(first)
        .unwrap()
        .into_iter()
        .map(|f| f.name)
        .collect();
    assert_eq!(names, ["text/plain", "text/html"]);
    assert_eq!(store.recent(1, None).unwrap()[0].used_at, 3);
}

#[test]
fn formats_round_trip() {
    let mut store = Store::in_memory().unwrap();
    let bytes: Vec<u8> = (0..=255).collect();
    let capture = Capture {
        formats: vec![Format {
            name: "win:Custom".into(),
            data: bytes.clone(),
        }],
        source_app: None,
        at: 1,
        origin: Origin::default(),
    };
    let id = new_id(store.add(&capture).unwrap());
    let back = store.formats(id).unwrap();
    assert_eq!(back, capture.formats);
    assert_eq!(back[0].data, bytes);
    assert_eq!(store.recent(1, None).unwrap()[0].kind, Kind::Other);
}

#[test]
fn too_large_is_skipped() {
    let mut store = Store::in_memory().unwrap();
    store.set_max_clip_bytes(10);
    assert_eq!(store.add(&text("12345678901", 1)).unwrap(), Added::TooLarge);
    assert!(store.recent(10, None).unwrap().is_empty());
    assert!(matches!(
        store.add(&text("1234567890", 1)).unwrap(),
        Added::New(_)
    ));
}

#[test]
fn delete_removes_formats() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let mut store = Store::open(&path).unwrap().store;
    let a = new_id(store.add(&text("a", 1)).unwrap());
    let b = new_id(store.add(&text("b", 2)).unwrap());
    store.add(&text("c", 3)).unwrap();
    assert_eq!(store.delete_now(&[a, b, ClipId(9999)]).unwrap(), 2);
    assert_eq!(previews(&store, 10), ["c"]);
    assert!(store.formats(a).unwrap().is_empty());
    let side = rusqlite::Connection::open(&path).unwrap();
    let rows: i64 = side
        .query_row("SELECT count(*) FROM formats", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 1);
    let indexed: i64 = side
        .query_row("SELECT count(*) FROM clip_text_docsize", [], |r| r.get(0))
        .unwrap();
    assert_eq!(indexed, 1);
    assert_eq!(store.delete_now(&[]).unwrap(), 0);
}

#[test]
fn touch_moves_to_top() {
    let mut store = Store::in_memory().unwrap();
    let a = new_id(store.add(&text("a", 1)).unwrap());
    store.add(&text("b", 2)).unwrap();
    store.touch(a, 50).unwrap();
    assert_eq!(previews(&store, 10), ["a", "b"]);
    assert_eq!(store.recent(1, None).unwrap()[0].used_at, 50);
}

#[test]
fn reopen_keeps_clips() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    {
        let mut opened = Store::open(&path).unwrap();
        assert!(opened.recovered_from.is_none());
        opened.store.add(&text("kept", 1)).unwrap();
    }
    let opened = Store::open(&path).unwrap();
    assert!(opened.recovered_from.is_none());
    assert_eq!(previews(&opened.store, 10), ["kept"]);
}

#[test]
fn damaged_file_is_kept_aside() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let junk: Vec<u8> = (0..5000u32).map(|i| (i * 7919 % 251) as u8).collect();
    fs::write(&path, &junk).unwrap();

    let mut opened = Store::open(&path).unwrap();
    let kept = opened.recovered_from.clone().expect("file was set aside");
    assert_eq!(fs::read(&kept).unwrap(), junk);
    let name = kept.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with("clips.db.damaged-"), "{name}");
    assert!(opened.store.recent(10, None).unwrap().is_empty());
    opened.store.add(&text("fresh", 1)).unwrap();
}

#[test]
fn locked_is_an_error_not_a_reset() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let holder = rusqlite::Connection::open(&path).unwrap();
    holder
        .execute_batch(
            "PRAGMA locking_mode=EXCLUSIVE; CREATE TABLE t(x); INSERT INTO t VALUES (1);",
        )
        .unwrap();
    let before = fs::read(&path).unwrap();

    assert!(Store::open(&path).is_err());

    let after = fs::read(&path).unwrap();
    assert_eq!(before, after);
    let files = fs::read_dir(dir.path()).unwrap().count();
    drop(holder);
    assert!(files <= 2, "no damaged copy may be made");
}

#[test]
fn newer_schema_is_an_error_not_damage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    drop(Store::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "user_version", 99).unwrap();
    drop(conn);

    let err = Store::open(&path).err().expect("must refuse");
    assert!(matches!(err, Error::NewerSchema { found: 99, .. }), "{err}");
    assert!(
        !fs::read_dir(dir.path()).unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains("damaged"))
    );
}

#[test]
fn deleting_gives_space_back_in_steps() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let mut store = Store::open(&path).unwrap().store;
    let big = Capture {
        formats: vec![Format {
            name: "win:Big".into(),
            data: vec![7; 4 * 1024 * 1024],
        }],
        source_app: None,
        at: 1,
        origin: Origin::default(),
    };
    let id = new_id(store.add(&big).unwrap());
    store.delete_now(&[id]).unwrap();
    let mut left = store.compact(0).unwrap();
    assert!(left > 0, "a bounded delete leaves some pages for later");
    while left > 0 {
        let now = store.compact(200).unwrap();
        assert!(now < left);
        left = now;
    }
}

#[test]
fn clip_ids_are_never_reused() {
    let mut store = Store::in_memory().unwrap();
    let a = new_id(store.add(&text("a", 1)).unwrap());
    let b = new_id(store.add(&text("b", 2)).unwrap());
    store.delete_now(&[b]).unwrap();
    let c = new_id(store.add(&text("c", 3)).unwrap());
    assert!(c.0 > b.0 && b.0 > a.0, "{a:?} {b:?} {c:?}");
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn disk_bytes(path: &std::path::Path) -> Vec<u8> {
    let mut all = fs::read(path).unwrap();
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    all.extend(fs::read(wal).unwrap_or_default());
    all
}

#[test]
fn deleted_text_leaves_the_disk_after_compact() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let mut store = Store::open(&path).unwrap().store;
    let marker = "qjzxkwvq-secret";
    let mut body = format!("password is {marker} ");
    body.push_str(&"lorem ipsum dolor sit amet ".repeat(400));
    let doomed = new_id(store.add(&text(&body, 1)).unwrap());
    for i in 0..30 {
        store
            .add(&text(&format!("filler clip number {i} lorem ipsum"), 2 + i))
            .unwrap();
    }
    let probes: [&[u8]; 4] = [b"qjzxkwvq-secret", b"qjz", b"jzx", b"wvq-"];
    let before = disk_bytes(&path);
    for p in probes {
        assert!(contains(&before, p), "probe must be visible before delete");
    }

    store.delete_now(&[doomed]).unwrap();
    while store.compact(1000).unwrap() > 0 {}

    let after = disk_bytes(&path);
    for p in probes {
        let shown = String::from_utf8_lossy(p).into_owned();
        assert!(!contains(&after, p), "{shown} is still on disk");
    }
}

#[test]
fn pending_scrub_is_finished_at_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let mut store = Store::open(&path).unwrap().store;
    let id = new_id(store.add(&text("zzqjxk-gone zzqjxk-gone", 1)).unwrap());
    store.add(&text("stays", 2)).unwrap();
    store.delete_now(&[id]).unwrap();
    drop(store);

    let reopened = Store::open(&path).unwrap().store;
    drop(reopened);
    let after = disk_bytes(&path);
    assert!(!contains(&after, b"zzq"));
    assert!(!contains(&after, b"jxk"));
}
