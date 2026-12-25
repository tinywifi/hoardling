//! Tells a history that only Hoardling has written from one that holds something else as well.

use crate::Error;
use crate::store::MIGRATIONS;
use rusqlite::Connection;

/// Kind, name, table and definition of everything in a database.
type Entries = Vec<[String; 4]>;

/// Whether the history holds the tables and indexes that Hoardling makes, each
/// as Hoardling makes it, and nothing more. A trigger in a file from outside
/// would change later clips, and a condition in a table can take hours to check.
///
/// A history of an older layout is compared with that layout, and one of a newer
/// Hoardling is [`Error::NewerSchema`]. This says nothing about the clips
/// themselves or about damage.
pub fn holds_only_ours(conn: &Connection) -> Result<bool, Error> {
    let found: i64 = conn.query_row("PRAGMA main.user_version", [], |r| r.get(0))?;
    let supported = MIGRATIONS.len();
    if found > supported as i64 {
        let supported = supported as i64;
        return Err(Error::NewerSchema { found, supported });
    }
    if found < 1 {
        return Ok(false);
    }
    let empty = Connection::open_in_memory()?;
    for sql in &MIGRATIONS[..found as usize] {
        empty.execute_batch(sql)?;
    }
    let ours = entries(&empty)?;
    let mut theirs = entries(conn)?;
    theirs.retain(|entry| !is_set_aside(entry, &ours));
    Ok(theirs == ours)
}

fn entries(conn: &Connection) -> rusqlite::Result<Entries> {
    conn.prepare(
        "SELECT type, name, tbl_name, coalesce(sql, '') FROM main.sqlite_schema
         ORDER BY type, name, tbl_name, sql",
    )?
    .query_map([], |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?]))?
    .collect()
}

/// Whether this is a table of a damaged search index, which the store gives
/// another name when it makes a new one.
fn is_set_aside([kind, name, table, sql]: &[String; 4], ours: &Entries) -> bool {
    let Some((number, part)) = name
        .strip_prefix("bad")
        .and_then(|rest| rest.split_once('_'))
    else {
        return false;
    };
    kind == "table"
        && name == table
        && part.starts_with("clip_text_")
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
        && ours.iter().any(|[_, our_name, _, our_sql]| {
            our_name == part
                && our_sql.split_once('(').is_some_and(|(_, columns)| {
                    *sql == format!("CREATE TABLE \"{name}\"({columns}")
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Capture, Format, Store, lock};
    use std::path::{Path, PathBuf};

    /// A history that has been in use, and is closed.
    fn used(dir: &Path) -> PathBuf {
        let path = dir.join("history.db");
        let mut store = Store::open(&path).unwrap().store;
        for text in ["first words", "second words"] {
            let formats = vec![Format {
                name: "text/plain".into(),
                data: text.into(),
            }];
            let capture = Capture {
                formats,
                source_app: None,
                at: 1000,
            };
            store.add(&capture).unwrap();
        }
        path
    }

    /// The same history with `sql` run on it.
    fn with(sql: &str) -> Connection {
        let dir = tempfile::tempdir().unwrap();
        let copy = Connection::open_in_memory().unwrap();
        let from = used(dir.path());
        let from = Connection::open(from).unwrap();
        copy.execute_batch(MIGRATIONS[0]).unwrap();
        for sql in &MIGRATIONS[1..] {
            copy.execute_batch(sql).unwrap();
        }
        let version = MIGRATIONS.len() as i64;
        copy.pragma_update(None, "user_version", version).unwrap();
        assert_eq!(entries(&copy).unwrap(), entries(&from).unwrap());
        copy.execute_batch(sql).unwrap();
        copy
    }

    #[test]
    fn a_history_of_ours_passes_also_as_a_copy_and_encrypted() {
        let dir = tempfile::tempdir().unwrap();
        let path = used(dir.path());
        let copy = dir.path().join("copy.db");
        let conn = Connection::open(&path).unwrap();
        assert!(holds_only_ours(&conn).unwrap());
        conn.execute("VACUUM INTO ?1", [copy.to_str().unwrap()])
            .unwrap();
        drop(conn);
        assert!(holds_only_ours(&Connection::open(&copy).unwrap()).unwrap());

        let key = lock::encrypt(&path, "password").unwrap();
        let conn = Connection::open(&path).unwrap();
        key.apply(&conn).unwrap();
        assert!(holds_only_ours(&conn).unwrap());
        conn.execute_batch("CREATE TRIGGER t AFTER DELETE ON clips BEGIN SELECT 1; END;")
            .unwrap();
        assert!(!holds_only_ours(&conn).unwrap());
        drop(conn);
        lock::decrypt(&path, &key).unwrap();
        assert!(!holds_only_ours(&Connection::open(&path).unwrap()).unwrap());
    }

    #[test]
    fn anything_else_in_the_file_is_noticed() {
        assert!(holds_only_ours(&with("")).unwrap());
        for sql in [
            "CREATE TRIGGER t AFTER INSERT ON formats BEGIN
                 UPDATE formats SET data = 'other' WHERE id = new.id;
             END;",
            "CREATE VIEW v AS SELECT * FROM clips;",
            "CREATE TABLE kept (data BLOB);",
            "CREATE INDEX i ON clips(preview);",
            "CREATE VIRTUAL TABLE more USING fts5(text);",
            "DROP INDEX clips_hash;",
            "DROP INDEX clips_hash; CREATE INDEX clips_hash ON clips(hash);",
            "DROP TABLE meta;
             CREATE TABLE meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL CHECK (value > 0))
             WITHOUT ROWID;",
            // Names that belong to SQLite itself hide nothing.
            "PRAGMA writable_schema = ON;
             INSERT INTO sqlite_schema VALUES ('trigger', 'sqlite_sequence', 'formats', 0,
                 'CREATE TRIGGER t AFTER INSERT ON formats BEGIN SELECT 1; END');",
            "PRAGMA writable_schema = ON;
             UPDATE sqlite_schema SET sql = replace(sql, 'INTEGER NOT NULL', 'INTEGER')
                 WHERE name = 'clips';",
            // SQLite takes this kind of space for a letter.
            "PRAGMA writable_schema = ON;
             UPDATE sqlite_schema SET sql = replace(sql, 'kind INTEGER', 'kind' || char(160) || 'INTEGER')
                 WHERE name = 'clips';",
        ] {
            assert!(!holds_only_ours(&with(sql)).unwrap(), "{sql}");
        }
    }

    // A backup of an older Hoardling can be restored, and the store then changes its layout.
    #[test]
    fn every_layout_is_compared_with_itself() {
        for version in 1..=MIGRATIONS.len() {
            let conn = Connection::open_in_memory().unwrap();
            for sql in &MIGRATIONS[..version] {
                conn.execute_batch(sql).unwrap();
            }
            let set = |n: i64| conn.pragma_update(None, "user_version", n).unwrap();
            set(version as i64);
            assert!(holds_only_ours(&conn).unwrap(), "{version}");
            for not_a_layout in [0, -1] {
                set(not_a_layout);
                assert!(!holds_only_ours(&conn).unwrap());
            }
            let newer = MIGRATIONS.len() as i64 + 1;
            set(newer);
            let refused = holds_only_ours(&conn);
            assert!(matches!(refused, Err(Error::NewerSchema { found, .. }) if found == newer));
        }
    }

    // The store does this when a page of the search index is damaged.
    #[test]
    fn a_search_index_that_was_set_aside_is_ours() {
        let mut set_aside = String::new();
        for number in 0..2 {
            for part in ["data", "idx", "docsize", "config"] {
                let layout: String = with("")
                    .query_row(
                        "SELECT sql FROM sqlite_schema WHERE name = 'clip_text_' || ?1",
                        [part],
                        |r| r.get(0),
                    )
                    .unwrap();
                set_aside += &format!(
                    "ALTER TABLE clip_text_{part} RENAME TO bad{number}_clip_text_{part}; {layout};"
                );
            }
        }
        assert!(holds_only_ours(&with(&set_aside)).unwrap());
        for more in [
            "CREATE TABLE bad2_clip_text_data (data BLOB);",
            "CREATE TABLE bad_clip_text_data (id INTEGER PRIMARY KEY, block BLOB);",
            "CREATE TRIGGER bad3_clip_text_data AFTER DELETE ON clips BEGIN SELECT 1; END;",
            "ALTER TABLE bad0_clip_text_data ADD COLUMN more;",
            "CREATE VIRTUAL TABLE bad3_clip_text_data USING rtree(id, low, high);",
        ] {
            assert!(
                !holds_only_ours(&with(&format!("{set_aside}{more}"))).unwrap(),
                "{more}"
            );
        }
    }
}
