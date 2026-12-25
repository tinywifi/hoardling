use crate::conn::Conn;
use crate::expire::UNPROTECTED;
use crate::lock::{self, DbKey, Found, LockError};
use crate::organise::hotkey_owner;
use crate::store::{Added, Error, MIGRATIONS, ROW_COLUMNS, STEP_TIME, Store};
use crate::store::{
    add_in, format_from, index_clip, is_damage, is_plain, row_from, schema_version, total_size,
};
use crate::{Capture, ClipId, Format, HotkeyTarget, Origin};
use rusqlite::types::Value;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, params, params_from_iter};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Instant;

// Rows of a table that are listed at once.
const LISTED: usize = 500;
// Groups inside each other. Damage could make a circle of them.
const DEEPEST_GROUP: usize = 100;
// Columns of a clip that are not simply copied. The first ones follow from its
// formats, `seq` and `group_id` are different in the new history, and `hotkey`
// can be taken there. Deleted clips are not copied at all.
const NOT_COPIED: [&str; 9] = [
    "id",
    "hash",
    "kind",
    "preview",
    "size",
    "seq",
    "group_id",
    "hotkey",
    "deleted_at",
];

/// Copies what can still be read of a history that was set aside into another,
/// for a person who does not want to start with an empty one.
///
/// Each clip keeps its formats, its times and everything that was set for it,
/// such as its group. If a clip or group in the new history has its hotkey, it
/// comes without one and is marked "keep" instead, or the next expiry could
/// remove it. Hotkeys of groups and the copy buffers are not copied. The clips
/// come below those that are in the new history already, the last used first. One
/// that is there already stays where it is, and gains only what it lacks.
///
/// The old files are not changed, but SQLite can leave an empty `-wal` and a
/// `-shm` beside them. They still hold the text of clips that were deleted, so
/// offer to delete them all afterwards.
///
/// Call [`Rescue::step`] until it returns false, with a pause of 5 ms between
/// two steps. Dropping this cancels the rest, and what was copied stays. To go
/// on with it later, also after a restart, open the same history again: only
/// the rest is copied then.
pub struct Rescue {
    old: Conn,
    /// Clips that are now whole in the new history, or were there before.
    pub copied: u64,
    /// Clips that cannot be read, or only in part. Such a part is copied too.
    /// A clip of which nothing at all is left is not known and not counted.
    pub unreadable: u64,
    // The tables that are still to be listed, the last one first.
    tables: Vec<(&'static str, String)>,
    next_id: i64,
    // Where the damage begins that the list is going through.
    damaged_from: Option<i64>,
    formats_missing: bool,
    // The ids of the formats that belong to each clip.
    formats: HashMap<i64, Vec<i64>>,
    // The clips to copy, by `seq` once all are listed.
    clips: Vec<(i64, i64)>,
    next_seq: i64,
    columns: Vec<String>,
    has_groups: bool,
}

// What a clip has beside its formats.
struct Rest {
    hash: Vec<u8>,
    size: i64,
    group: Option<i64>,
    hotkey: Option<String>,
    values: Vec<Value>,
}

impl Rescue {
    /// `kept` is what [`Store::set_aside`] returned, or `recovered_from`. No
    /// store may be open on it.
    ///
    /// An encrypted one is opened with the key of `into`. If that has none or
    /// another, this gives [`Error::NeedsPassword`], and `unlock` in
    /// [`lock`](crate::lock) makes the key for [`Rescue::open_with`] from `kept`
    /// and its password.
    pub fn open(kept: &Path, into: &Store) -> Result<Rescue, Error> {
        if !lock::is_encrypted(kept)? {
            return Self::open_locked(kept, None, into);
        }
        let key = into.key().map(DbKey::copy);
        if key.is_some() {
            match Self::open_locked(kept, key, into) {
                Err(Error::Lock(LockError::KeyDoesNotFit)) => {}
                opened => return opened,
            }
        }
        Err(Error::NeedsPassword {
            found: Found::Encrypted,
            recovered_from: None,
            plain_copy: None,
        })
    }

    /// The same for an encrypted history with a key of its own.
    pub fn open_with(kept: &Path, key: &DbKey, into: &Store) -> Result<Rescue, Error> {
        Self::open_locked(kept, Some(key.copy()), into)
    }

    fn open_locked(kept: &Path, key: Option<DbKey>, into: &Store) -> Result<Rescue, Error> {
        if key.is_none() && !is_plain(kept)? {
            return Err(Error::NotPlain);
        }
        // SQLite puts the log of a history into it when it closes it, unless
        // the history was opened only for reading.
        let old = Conn::open(
            Some(kept),
            key,
            OpenFlags::SQLITE_OPEN_READ_ONLY,
            |_, _, _| Ok(()),
        )?;
        old.run(|old| schema_version(old, MIGRATIONS))?;
        let theirs = old.run(|old| Ok(columns_of_clips(old)?))?;
        let both = |name: &str| theirs.iter().any(|c| c == name);
        let columns = into
            .conn
            .run(|conn| Ok(columns_of_clips(conn)?))?
            .into_iter()
            .filter(|c| both(c) && !NOT_COPIED.contains(&c.as_str()))
            .collect();
        let deleted = if both("deleted_at") {
            "deleted_at IS NOT NULL"
        } else {
            "0"
        };
        let next_seq = "SELECT COALESCE(MIN(seq), 1) - 1 FROM clips";
        Ok(Rescue {
            copied: 0,
            unreadable: 0,
            tables: vec![
                ("clips", format!("seq, {deleted}")),
                ("formats", "clip_id, 0".into()),
            ],
            next_id: 0,
            damaged_from: None,
            formats_missing: false,
            formats: HashMap::new(),
            clips: Vec::new(),
            next_seq: into
                .conn
                .run(|conn| Ok(conn.query_row(next_seq, [], |r| r.get(0))?))?,
            columns,
            has_groups: both("group_id"),
            old,
        })
    }

    /// Does the next few milliseconds of it, and returns whether there is more
    /// to do. While another connection holds a lock on the new history, a step
    /// does nothing. After an error the same step can be tried again.
    pub fn step(&mut self, into: &mut Store) -> Result<bool, Error> {
        let more = into.background_step(|store| {
            let started = Instant::now();
            while started.elapsed() < STEP_TIME {
                if !self.tables.is_empty() {
                    self.list_some()?;
                } else if let Some(&(_, id)) = self.clips.last() {
                    self.copy(store, id)?;
                    self.clips.pop();
                } else {
                    return Ok(false);
                }
            }
            Ok(true)
        })?;
        Ok(more.unwrap_or(true))
    }

    // Goes through a table by the ids of its rows and without any index, which
    // could be damaged as well.
    fn list_some(&mut self) -> Result<(), Error> {
        let Some((table, columns)) = self.tables.last() else {
            return Ok(());
        };
        let sql = format!(
            "SELECT id, {columns} FROM {table} NOT INDEXED WHERE id >= ?1 ORDER BY id LIMIT {LISTED}"
        );
        let mut rows = Vec::new();
        let read = self
            .old
            .run(|old| Ok(read_rows(old, &sql, self.next_id, &mut rows)?));
        let read = readable(read)?;
        let of_formats = *table == "formats";
        for &(id, value, deleted) in &rows {
            if of_formats {
                self.formats.entry(value).or_default().push(id);
            } else if deleted {
                self.formats.remove(&id);
            } else {
                self.clips.push((value, id));
            }
        }
        let next = rows.last().map_or(0, |(id, ..)| id.saturating_add(1));
        let mut ended = read.is_some() && rows.len() < LISTED;
        if next > self.next_id {
            self.next_id = next;
            self.damaged_from = None;
        }
        if !ended && (read.is_none() || self.next_id != next) {
            // Every id on a damaged page fails, so look for the first one behind
            // it. shortcut: the search goes faster after 1,024 of them and can
            // then miss one in 1,024. Worth more if people lose clips that way.
            let from = *self.damaged_from.get_or_insert(self.next_id);
            let ahead = 1 + (self.next_id - from) / 1024;
            self.next_id = self.next_id.saturating_add(ahead);
            self.formats_missing |= of_formats;
            ended = self.next_id == i64::MAX;
        }
        if ended {
            self.next_id = 0;
            self.damaged_from = None;
            self.tables.pop();
            if self.tables.is_empty() {
                self.clips.sort_unstable();
                let clips: HashSet<i64> = self.clips.iter().map(|(_, id)| *id).collect();
                let lost = self.formats.keys().filter(|id| !clips.contains(id));
                // What is left of them is not copied: without its row nobody can
                // tell whether a clip was deleted.
                self.unreadable += lost.count() as u64;
            }
        }
        Ok(())
    }

    fn copy(&mut self, store: &Store, id: i64) -> Result<(), Error> {
        let mut clip = Capture {
            formats: Vec::new(),
            source_app: None,
            at: 0,
            origin: Origin::default(),
        };
        let mut original = Vec::new();
        let mut whole = true;
        for format in self.formats.get(&id).into_iter().flatten() {
            let read = self.old.run(|old| {
                Ok(old
                    .prepare_cached(&format!(
                        "SELECT name, data, {} FROM formats NOT INDEXED WHERE id = ?1",
                        if self.has_groups { "original" } else { "0" }
                    ))?
                    .query_row([format], |r| Ok((format_from(r)?, r.get(2)?)))?)
            });
            match readable(read)? {
                Some((format, false)) => clip.formats.push(format),
                Some((format, true)) => original.push(format),
                None => whole = false,
            }
        }
        let rest = readable(self.rest_of(id))?.filter(|_| !clip.formats.is_empty());
        let Some(rest) = rest else {
            self.unreadable += 1;
            return Ok(());
        };
        let size = (total_size(&clip.formats) + total_size(&original)) as i64;
        // Without damage the two can differ as well: when a program has offered
        // two formats of one name, only the first was saved.
        whole &= !self.formats_missing || size == rest.size;
        // Not every page that was overwritten looks damaged to SQLite.
        whole &= clip.hash()[..] == rest.hash;
        let path = self.group_path(rest.group)?;
        whole &= path.is_some();
        let path = path.unwrap_or_default();

        match store.write(|tx| self.put(tx, &clip, &original, &rest, &path)) {
            Ok(()) => {
                self.next_seq -= 1;
                store.merge_a_little();
            }
            Err(Error::Db(e)) if is_wrong_value(&e) => whole = false,
            Err(e) => return Err(e),
        }
        if whole {
            self.copied += 1;
        } else {
            self.unreadable += 1;
        }
        Ok(())
    }

    fn rest_of(&self, id: i64) -> Result<Rest, Error> {
        let apart = if self.has_groups {
            "group_id, hotkey"
        } else {
            "NULL, NULL"
        };
        let sql = format!(
            "SELECT hash, size, {apart}, {} FROM clips NOT INDEXED WHERE id = ?1",
            self.columns.join(", ")
        );
        self.old.run(|old| {
            Ok(old.prepare_cached(&sql)?.query_row([id], |r| {
                Ok(Rest {
                    hash: r.get(0)?,
                    size: r.get(1)?,
                    group: r.get(2)?,
                    hotkey: r.get(3)?,
                    values: (0..self.columns.len())
                        .map(|i| r.get(i + 4))
                        .collect::<Result<_, _>>()?,
                })
            })?)
        })
    }

    // The names from a group up to the outermost, or None if damage hides one.
    fn group_path(&self, group: Option<i64>) -> Result<Option<Vec<String>>, Error> {
        let mut path = Vec::new();
        let mut group = group;
        while let Some(id) = group.filter(|_| path.len() < DEEPEST_GROUP) {
            let read = self.old.run(|old| {
                let sql =
                    "SELECT name, parent FROM clip_groups WHERE id = ?1 AND deleted_at IS NULL";
                Ok(old
                    .prepare_cached(sql)?
                    .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()?)
            });
            match readable(read)? {
                Some(Some((name, parent))) => {
                    path.push(name);
                    group = parent;
                }
                Some(None) => break,
                None => return Ok(None),
            }
        }
        Ok(Some(path))
    }

    fn put(
        &self,
        tx: &Connection,
        clip: &Capture,
        original: &[Format],
        rest: &Rest,
        path: &[String],
    ) -> Result<(), Error> {
        let hash = clip.hash();
        let known: Option<i64> = tx
            .prepare_cached("SELECT id FROM clips WHERE hash = ?1")?
            .query_row([hash], |r| r.get(0))
            .optional()?;
        let id = match known {
            Some(id) => id,
            None => match add_in(
                tx,
                clip,
                original,
                None,
                &hash,
                clip.kind(),
                &clip.preview(),
            )? {
                Added::New(id) | Added::Moved(id) => id.0,
                Added::TooLarge => return Ok(()),
            },
        };
        let group = group_in(tx, path)?;
        let owner = match &rest.hotkey {
            Some(keys) => hotkey_owner(tx, keys)?,
            None => None,
        };
        let taken = owner.is_some_and(|owner| owner != HotkeyTarget::Clip(ClipId(id)));
        let hotkey = rest.hotkey.clone().filter(|_| !taken);

        let mut set = Vec::new();
        if known.is_none() {
            set.push("seq = ?2".to_string());
        }
        if self.has_groups {
            set.push(assign("group_id", 3, known.is_some()));
            set.push(assign("hotkey", 4, known.is_some()));
        }
        for (i, column) in self.columns.iter().enumerate() {
            set.push(assign(column, i + 5, known.is_some()));
        }
        let first = [id.into(), self.next_seq.into(), group.into(), hotkey.into()];
        tx.prepare_cached(&format!(
            "UPDATE clips SET {} WHERE id = ?1",
            set.join(", ")
        ))?
        .execute(params_from_iter(first.iter().chain(&rest.values)))?;
        if taken || (rest.group.is_some() && group.is_none()) {
            // What it has lost here protected it from the limits.
            tx.prepare_cached("UPDATE clips SET keep = 1 WHERE id = ?1 AND hotkey IS NULL")?
                .execute([id])?;
        }
        let mut set = self.columns.iter().zip(&rest.values);
        if set.any(|(column, value)| column == "title" && *value != Value::Null) {
            // It went into the search index before it had a title.
            index_clip(tx, id)?;
        }
        // One row that cannot be read would spoil every list of the new history.
        tx.prepare_cached(&format!(
            "SELECT {ROW_COLUMNS} FROM clips c WHERE c.id = ?1"
        ))?
        .query_row([id], row_from)?;
        Ok(())
    }
}

// A clip that is in the new history already gains only what it lacks. The marks
// that remove a clip follow the same rule as when two clips become one.
fn assign(column: &str, value: usize, known: bool) -> String {
    match column {
        _ if !known => format!("{column} = ?{value}"),
        "created_at" => format!("{column} = MIN({column}, ?{value})"),
        "keep" | "template" => format!("{column} = MAX({column}, ?{value})"),
        "expires_at" => format!(
            "{column} = CASE WHEN {UNPROTECTED}
                THEN MIN(COALESCE({column}, ?{value}), COALESCE(?{value}, {column}))
                ELSE {column} END"
        ),
        "wipe_after_paste" => format!(
            "{column} = CASE WHEN {UNPROTECTED}
                THEN MAX({column}, ?{value}) ELSE {column} END"
        ),
        // As with `add`, a copy that was made on this computer clears it.
        "received_from" => {
            format!("{column} = CASE WHEN ?{value} IS NOT NULL THEN {column} END")
        }
        _ => format!("{column} = COALESCE({column}, ?{value})"),
    }
}

// Finds the group with this path, given from the inside out, and makes what is
// missing of it.
fn group_in(conn: &Connection, path: &[String]) -> rusqlite::Result<Option<i64>> {
    let mut group = None;
    for name in path.iter().rev() {
        let found = conn
            .prepare_cached(
                "SELECT id FROM clip_groups
                 WHERE parent IS ?1 AND name = ?2 AND deleted_at IS NULL ORDER BY id",
            )?
            .query_row(params![group, name], |r| r.get(0))
            .optional()?;
        group = match found {
            Some(id) => Some(id),
            None => {
                conn.prepare_cached("INSERT INTO clip_groups (parent, name) VALUES (?1, ?2)")?
                    .execute(params![group, name])?;
                Some(conn.last_insert_rowid())
            }
        };
    }
    Ok(group)
}

fn columns_of_clips(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    conn.prepare("SELECT name FROM pragma_table_info('clips')")?
        .query_map([], |r| r.get(0))?
        .collect()
}

// Keeps the rows it has read when it fails at a later one.
fn read_rows(
    conn: &Connection,
    sql: &str,
    from: i64,
    rows: &mut Vec<(i64, i64, bool)>,
) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare_cached(sql)?;
    let mut found = stmt.query([from])?;
    while let Some(r) = found.next()? {
        rows.push((r.get(0)?, r.get(1)?, r.get(2)?));
    }
    Ok(())
}

// A value that is damaged in a way that SQLite has not noticed.
fn is_wrong_value(e: &rusqlite::Error) -> bool {
    e.sqlite_error_code()
        .is_none_or(|code| code == ErrorCode::ConstraintViolation)
}

// Every error of the old history comes through here. None stands for something
// that cannot be read, on a failing drive too, or has a value of the wrong kind.
fn readable<T>(read: Result<T, Error>) -> Result<Option<T>, Error> {
    match read {
        Err(Error::Db(e))
            if is_damage(&e)
                || e.sqlite_error_code()
                    .is_none_or(|code| code == ErrorCode::SystemIoFailure) =>
        {
            Ok(None)
        }
        read => read.map(Some),
    }
}
