use hoardling_core::{
    Added, Capture, ClipId, Format, Limits, Origin, Pin, Query, Store, count_clips, holds_only_ours,
};
use rusqlite::Connection;
use std::path::Path;

fn old_file(path: &Path) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; PRAGMA journal_mode = WAL;")
        .unwrap();
    conn.execute_batch(include_str!("fixtures/layout-1.sql"))
        .unwrap();
}

fn text(s: &str) -> Capture {
    Capture {
        formats: vec![Format {
            name: "text/plain".into(),
            data: s.as_bytes().to_vec(),
        }],
        source_app: None,
        at: 1000,
        origin: Origin::default(),
    }
}

fn list(store: &Store) -> Vec<String> {
    let rows = store.recent(100, None).unwrap();
    rows.into_iter().map(|r| r.preview).collect()
}

fn find(store: &Store, input: &str) -> Vec<String> {
    let q = Query::parse(input, 1000, 0).unwrap();
    let rows = store.search(&q, 100).unwrap();
    rows.into_iter().map(|r| r.preview).collect()
}

#[test]
fn a_database_of_the_first_layout_opens() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    old_file(&path);
    // Fails if a new SQLite words its own tables in another way.
    let ours = holds_only_ours(&mut Connection::open(&path).unwrap());
    assert!(ours.unwrap());
    // Only a new history can still have to get clips from this one.
    std::fs::write(dir.path().join("clips.db.damaged-1"), "").unwrap();
    let opened = Store::open(&path).unwrap();
    assert!(opened.recovered_from.is_none());
    let mut store = opened.store;

    assert_eq!(list(&store), ["ısı ölçer", "budget.xlsx", "first words"]);
    let [first, second, files] = [1, 2, 4].map(ClipId);
    assert!(store.row(second).unwrap().unwrap().keep);
    assert_eq!(store.formats(first).unwrap().len(), 2);
    assert!(store.original(first).unwrap().is_empty());
    for (input, expected) in [
        ("words", "first words"),
        ("fi*wo", "first words"),
        ("wo", "first words"),
        ("yearly", "budget.xlsx"),
        ("is:kept", "ısı ölçer"),
        ("app:NOTES", "first words"),
        // The old index has these letters as they were.
        ("ısı ö", "ısı ölçer"),
        ("ıs", "ısı ölçer"),
    ] {
        assert_eq!(find(&store, input), [expected], "{input}");
    }

    let Added::New(new) = store.add(&text("ısı new")).unwrap() else {
        panic!("not new")
    };
    assert!(new > files);
    assert_eq!(find(&store, "ısı "), ["ısı new", "ısı ölçer"]);
    store.delete(&[first, new]).unwrap();
    assert_eq!(list(&store), ["ısı ölçer", "budget.xlsx"]);
    assert!(find(&store, "words").is_empty());
    assert_eq!(store.undo_delete().unwrap(), Some(2));
    assert_eq!(find(&store, "words"), ["first words"]);

    let group = store.add_group(None, "one").unwrap();
    store.set_group(&[files], Some(group)).unwrap();
    store.set_pin(&[first], Some(Pin::Top)).unwrap();
    store.set_title(files, Some("this year")).unwrap();
    assert_eq!(find(&store, "in:one this"), ["budget.xlsx"]);
    let rule = Limits {
        max_clips: Some(0),
        max_age_days: None,
        ..Limits::default()
    };
    while store.expire(&rule, 2000).unwrap() {}

    drop(store);
    let store = Store::open(&path).unwrap().store;
    assert_eq!(list(&store), ["ısı ölçer", "budget.xlsx", "first words"]);
}

// Everything that decides how a file behaves: tables, indexes, and the settings
// of the search index.
fn layout(path: &Path) -> Vec<String> {
    let conn = Connection::open(path).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT name || ': ' || sql FROM sqlite_master WHERE sql IS NOT NULL
             UNION ALL SELECT k || ' = ' || v FROM clip_text_config
             UNION ALL SELECT 'version = ' || user_version FROM pragma_user_version
             ORDER BY 1",
        )
        .unwrap();
    let lines = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
    // The two files are written with different line breaks and indents.
    lines
        .map(|l| {
            let words: Vec<String> = l.unwrap().split_whitespace().map(String::from).collect();
            words.join(" ")
        })
        .collect()
}

// As in a backup from before and after an update.
#[test]
fn a_file_of_either_layout_is_ours_and_deleted_clips_do_not_count() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    old_file(&path);
    let look = || {
        let mut conn = Connection::open(&path).unwrap();
        (
            holds_only_ours(&mut conn).unwrap(),
            count_clips(&conn).unwrap(),
        )
    };
    assert_eq!(look(), (true, 3));
    let mut store = Store::open(&path).unwrap().store;
    store.delete(&[ClipId(1)]).unwrap();
    drop(store);
    assert_eq!(look(), (true, 2));
}

#[test]
fn old_and_new_databases_end_up_with_one_layout() {
    let dir = tempfile::tempdir().unwrap();
    let [old, new] = ["old.db", "new.db"].map(|name| dir.path().join(name));
    old_file(&old);
    drop(Store::open(&old).unwrap());
    drop(Store::open(&new).unwrap());
    let new = layout(&new);
    assert_eq!(layout(&old), new);
    // The index is merged by `add` and `compact`, never within some commit.
    assert!(new.contains(&"automerge = 0".into()));
}

#[test]
fn a_file_from_before_the_index_of_long_texts_opens() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    old_file(&path);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("DROP INDEX formats_long").unwrap();
    drop(conn);
    assert_eq!(list(&Store::open(&path).unwrap().store).len(), 3);
}
