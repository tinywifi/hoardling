use crate::search::{StopAt, one_i, read_head};
use crate::{Capture, ClipId, Format, GroupId, HotkeyTarget, Kind, Origin, Pin, QueryError};
use rusqlite::config::DbConfig;
use rusqlite::{
    Connection, ErrorCode, OptionalExtension, Transaction, TransactionBehavior, params,
};
use std::fmt;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

// How much of a clip's text can be found, by the index and by the scans in
// search.rs alike. The formats_long index in the schema repeats the number.
pub(crate) const INDEXED_TEXT_BYTES: usize = 256 * 1024;
const DEFAULT_MAX_CLIP_BYTES: u64 = 64 * 1024 * 1024;
pub(crate) const WAL_LIMIT_BYTES: i64 = 4 * 1024 * 1024;
const SCRUB_KEY: &str = "scrub";
// Set while the search index is not to be trusted: INDEX_DAMAGED until it has
// been emptied, then the lowest clip id that is back in it.
const REINDEX_KEY: &str = "reindex";
const INDEX_DAMAGED: i64 = i64::MAX;
const FREE_PAGES_PER_DELETE: u32 = 256;
// How long a step that goes clip by clip holds the write lock before it stops.
pub(crate) const STEP_TIME: Duration = Duration::from_millis(5);
// Whichever commit takes the log past its limit copies it into the database.
// The limit is lower during a step, so that `add` is not the one to do it.
const LOG_PAGES: u32 = 1000;
const LOG_PAGES_IN_STEPS: u32 = 256;
const LOCK_POLL: Duration = Duration::from_millis(2);
const LOCK_POLLS: i32 = 1000;
// Index pages one step of `compact` writes. A step can go over, because FTS5
// only stops between two trigrams.
const MERGE_PAGES: i32 = 8;
const EMPTIED_PER_STEP: u32 = 64;
const MERGE_PAGES_PER_ADD: i32 = 32;
// In an FTS5 data table the rowids from here on hold the marks of deleted rows.
// This is part of its file format: segment ids from 1 << 16 up, shifted by 37.
const FIRST_TOMBSTONE_ROWID: i64 = 1 << 53;

// One entry per schema version. Databases made with version 1 are in use, so an
// entry is never edited; changes go in a new one.
const MIGRATIONS: &[&str] = &[
    "CREATE TABLE clips (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        seq INTEGER NOT NULL,
        hash BLOB NOT NULL,
        kind INTEGER NOT NULL,
        preview TEXT NOT NULL,
        source_app TEXT,
        created_at INTEGER NOT NULL,
        used_at INTEGER NOT NULL,
        size INTEGER NOT NULL,
        keep INTEGER NOT NULL DEFAULT 0
    );
    CREATE UNIQUE INDEX clips_hash ON clips(hash);
    CREATE UNIQUE INDEX clips_seq ON clips(seq);
    CREATE TABLE formats (
        id INTEGER PRIMARY KEY,
        clip_id INTEGER NOT NULL REFERENCES clips(id) ON DELETE CASCADE,
        name TEXT NOT NULL,
        data BLOB NOT NULL
    );
    CREATE UNIQUE INDEX formats_clip ON formats(clip_id, name);
    CREATE INDEX formats_long ON formats(clip_id)
        WHERE length(data) > 262144 AND name IN ('text/plain', 'text/uri-list');
    CREATE TABLE meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL) WITHOUT ROWID;
    CREATE VIRTUAL TABLE clip_text USING fts5(
        text, content='', contentless_delete=1, tokenize='trigram'
    );",
    "CREATE TABLE clip_groups (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        parent INTEGER REFERENCES clip_groups(id),
        name TEXT NOT NULL,
        hotkey TEXT,
        deleted_at INTEGER
    );
    CREATE INDEX clip_groups_parent ON clip_groups(parent, name);
    ALTER TABLE clips ADD COLUMN deleted_at INTEGER;
    ALTER TABLE clips ADD COLUMN group_id INTEGER REFERENCES clip_groups(id) ON DELETE SET NULL;
    ALTER TABLE clips ADD COLUMN pin INTEGER;
    ALTER TABLE clips ADD COLUMN pin_order INTEGER;
    ALTER TABLE clips ADD COLUMN expires_at INTEGER;
    ALTER TABLE clips ADD COLUMN wipe_after_paste INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE clips ADD COLUMN template INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE clips ADD COLUMN hotkey TEXT;
    ALTER TABLE clips ADD COLUMN title TEXT;
    ALTER TABLE clips ADD COLUMN window_title TEXT;
    ALTER TABLE clips ADD COLUMN page_address TEXT;
    DROP INDEX clips_seq;
    CREATE UNIQUE INDEX clips_seq ON clips(seq) WHERE deleted_at IS NULL;
    CREATE INDEX clips_kept ON clips(seq)
        WHERE deleted_at IS NULL AND (keep = 1 OR pin IS NOT NULL);
    CREATE INDEX clips_deleted ON clips(deleted_at) WHERE deleted_at IS NOT NULL;
    CREATE INDEX clips_deleted_seq ON clips(seq) WHERE deleted_at IS NOT NULL;
    CREATE INDEX clips_group ON clips(group_id, deleted_at) WHERE group_id IS NOT NULL;
    CREATE INDEX clips_expires ON clips(expires_at) WHERE expires_at IS NOT NULL;
    CREATE UNIQUE INDEX clips_hotkey ON clips(hotkey) WHERE hotkey IS NOT NULL;
    CREATE INDEX clips_pin ON clips(pin, pin_order) WHERE pin IS NOT NULL;
    ALTER TABLE formats ADD COLUMN original INTEGER NOT NULL DEFAULT 0;
    DROP INDEX formats_clip;
    CREATE UNIQUE INDEX formats_clip ON formats(clip_id, original, name);
    DROP INDEX IF EXISTS formats_long;
    CREATE INDEX formats_long ON formats(clip_id)
        WHERE length(data) > 262144 AND original = 0 AND name IN ('text/plain', 'text/uri-list');
    CREATE TABLE buffers (
        id INTEGER PRIMARY KEY,
        slot INTEGER NOT NULL,
        name TEXT NOT NULL,
        data BLOB NOT NULL
    );
    CREATE UNIQUE INDEX buffers_slot ON buffers(slot, name);
    INSERT INTO clip_text (clip_text, rank) VALUES ('automerge', 0);",
];

const PLAIN_START: &[u8] = b"SQLite format 3\0";

#[derive(Debug)]
pub enum Error {
    Db(rusqlite::Error),
    Io(std::io::Error),
    Query(QueryError),
    NewerSchema {
        found: i64,
        supported: i64,
    },
    /// The clip or group is gone, or never was.
    Missing,
    EmptyName,
    /// A group would have ended up inside itself.
    GroupLoop,
    HotkeyTaken(HotkeyTarget),
    /// The new content is over the size limit for a clip.
    TooLarge,
    NoSuchBuffer(u8),
    /// A clip cannot be edited down to nothing.
    EmptyText,
    /// The file does not start like a plain SQLite file. Nothing was changed.
    NotPlain,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Db(e) => write!(f, "database error: {e}"),
            Error::Io(e) => write!(f, "file error: {e}"),
            Error::Query(e) => write!(f, "{e}"),
            Error::NewerSchema { found, supported } => write!(
                f,
                "the history was written by a newer Hoardling (schema {found}, this one reads {supported})"
            ),
            Error::Missing => write!(f, "that clip or group is not there any more"),
            Error::EmptyName => write!(f, "a group needs a name"),
            Error::GroupLoop => write!(f, "a group cannot be moved into itself"),
            Error::HotkeyTaken(_) => write!(f, "another clip or group has that hotkey"),
            Error::TooLarge => write!(f, "the clip would be too large"),
            Error::NoSuchBuffer(slot) => write!(f, "there is no copy buffer {slot}"),
            Error::EmptyText => write!(f, "a clip needs some text"),
            Error::NotPlain => f.write_str(
                "the history is encrypted or was changed by something else, and was left alone",
            ),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Db(e) => Some(e),
            Error::Io(e) => Some(e),
            Error::Query(e) => Some(e),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Db(e)
    }
}

impl From<QueryError> for Error {
    fn from(e: QueryError) -> Self {
        Error::Query(e)
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub id: ClipId,
    pub seq: i64,
    pub kind: Kind,
    pub preview: String,
    pub source_app: Option<String>,
    pub used_at: i64,
    pub size: u64,
    pub keep: bool,
    pub group: Option<GroupId>,
    pub pin: Option<Pin>,
    pub title: Option<String>,
    pub hotkey: Option<String>,
}

/// What the preview shows about a clip and the list does not need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Details {
    pub created_at: i64,
    pub origin: Origin,
    pub expires_at: Option<i64>,
    pub wipe_after_paste: bool,
    /// Placeholders in the text are filled in when pasting.
    pub template: bool,
    /// The text was cleaned, and `restore_original` can undo that.
    pub has_original: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Added {
    New(ClipId),
    Moved(ClipId),
    TooLarge,
}

pub struct Opened {
    pub store: Store,
    pub recovered_from: Option<PathBuf>,
}

pub struct Store {
    pub(crate) conn: Connection,
    pub(crate) max_clip_bytes: u64,
    pub(crate) search_budget: Duration,
    pub(crate) stop_at: StopAt,
    // The last delete that `end_undo` gave up.
    pub(crate) undo_ended: i64,
}

pub(crate) const ROW_COLUMNS: &str = "c.id, c.seq, c.kind, c.preview, c.source_app, c.used_at, c.size, c.keep, c.group_id, c.pin, c.title, c.hotkey";
pub(crate) const ROW_WIDTH: usize = 12;
pub(crate) const TITLE_COLUMN: usize = 10;

pub(crate) fn row_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        id: ClipId(r.get(0)?),
        seq: r.get(1)?,
        kind: kind_from(r.get(2)?),
        preview: r.get(3)?,
        source_app: r.get(4)?,
        used_at: r.get(5)?,
        size: r.get::<_, i64>(6)?.max(0) as u64,
        keep: r.get(7)?,
        group: r.get::<_, Option<i64>>(8)?.map(GroupId),
        pin: r.get::<_, Option<i64>>(9)?.map(Pin::from_number),
        title: r.get(TITLE_COLUMN)?,
        hotkey: r.get(11)?,
    })
}

pub(crate) fn format_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<Format> {
    Ok(Format {
        name: r.get(0)?,
        data: r.get(1)?,
    })
}

fn kind_from(n: i64) -> Kind {
    match n {
        0 => Kind::Text,
        1 => Kind::Image,
        2 => Kind::Files,
        _ => Kind::Other,
    }
}

impl Store {
    /// Opens the history at `path`, or starts one if the file is missing or empty.
    ///
    /// A damaged history is set aside and a new one is started. A file that does
    /// not start like a plain SQLite file is not touched, and neither is anything
    /// beside it: that is [`Error::NotPlain`], and [`Store::set_aside`] is there
    /// for a person who wants to start with an empty history.
    ///
    /// Open a history once per process. On macOS and Linux, opening it again
    /// drops the locks that keep other processes out.
    pub fn open(path: &Path) -> Result<Opened, Error> {
        if !is_plain(path)? {
            return Err(Error::NotPlain);
        }
        match Self::open_file(path) {
            Ok(store) => Ok(Opened {
                store,
                recovered_from: None,
            }),
            Err(Error::Db(e)) if is_damage(&e) => {
                let kept = set_aside(path, "damaged")?;
                Ok(Opened {
                    store: Self::open_file(path)?,
                    recovered_from: Some(kept),
                })
            }
            Err(e) => Err(e),
        }
    }

    /// Renames the history at `path`, together with its log and its key file, so
    /// that the next [`Store::open`] starts an empty one. Returns the new name.
    /// No store may be open on it. Only for when the person asked for it.
    pub fn set_aside(path: &Path) -> Result<PathBuf, Error> {
        set_aside(path, "kept")
    }

    pub fn in_memory() -> Result<Store, Error> {
        Self::setup(Connection::open_in_memory()?)
    }

    pub fn set_max_clip_bytes(&mut self, n: u64) {
        self.max_clip_bytes = n;
    }

    /// A clip that is already stored moves to the top, and one that was deleted
    /// comes back. Both count as `Moved`.
    pub fn add(&mut self, c: &Capture) -> Result<Added, Error> {
        self.put(c, &[])
    }

    /// Stores the cleaned text as the content of the clip and keeps the formats
    /// as copied beside it. Those are neither shown, searched nor pasted, as
    /// HTML or RTF would bring back what was cleaned away.
    ///
    /// Does the same as `add` if the capture is not text, or if the text did not
    /// change or nothing is left of it.
    pub fn add_cleaned(&mut self, copied: &Capture, cleaned: &str) -> Result<Added, Error> {
        let is_text = copied.kind() == Kind::Text;
        let changed = copied.text().is_some_and(|text| text != cleaned);
        if !is_text || !changed || cleaned.trim().is_empty() {
            return self.add(copied);
        }
        let shown = Capture {
            formats: vec![plain_text(cleaned)],
            source_app: copied.source_app.clone(),
            at: copied.at,
            origin: copied.origin.clone(),
        };
        self.put(&shown, &copied.formats)
    }

    fn put(&mut self, c: &Capture, original: &[Format]) -> Result<Added, Error> {
        let size = total_size(&c.formats) + total_size(original);
        if size > self.max_clip_bytes {
            return Ok(Added::TooLarge);
        }
        let added = self.past_index_damage(|store| store.try_add(c, original, size))?;
        self.merge_a_little();
        Ok(added)
    }

    // FTS5's own merging is off in the schema. It would do up to 64 pages for
    // every level of the index inside the commit of one clip, which can take a
    // second. While a clean-up is pending, `compact` does all the merging. The
    // clip is saved by now, so an error here is not the caller's: damage is
    // noted, and anything else is met again by the next merge.
    pub(crate) fn merge_a_little(&self) {
        if !matches!(meta(&self.conn, SCRUB_KEY), Ok(None)) {
            return;
        }
        if let Err(e) = self.merge(MERGE_PAGES_PER_ADD) {
            let _ = self.note_index_damage(e);
        }
    }

    fn try_add(&mut self, c: &Capture, original: &[Format], size: u64) -> Result<Added, Error> {
        let hash = c.hash();
        let kind = c.kind() as u8;
        let preview = c.preview();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: Option<i64> = tx
            .prepare_cached("SELECT id FROM clips WHERE hash = ?1")?
            .query_row([&hash[..]], |r| r.get(0))
            .optional()?;
        let seq = next_seq(&tx)?;
        let size = size as i64;
        let (id, moved, indexed) = match existing {
            Some(id) => {
                tx.prepare_cached(
                    "UPDATE clips SET seq = ?2, used_at = ?3, preview = ?4, source_app = ?5, size = ?6,
                        window_title = ?7, page_address = ?8, deleted_at = NULL,
                        group_id = (SELECT g.id FROM clip_groups g
                                    WHERE g.id = group_id AND g.deleted_at IS NULL)
                     WHERE id = ?1",
                )?
                .execute(params![
                    id,
                    seq,
                    c.at,
                    preview,
                    c.source_app,
                    size,
                    c.origin.window_title,
                    c.origin.page_address
                ])?;
                // A moved clip keeps its text unless it is a file list: those hash
                // only the uri list, so the text beside it can differ.
                let files = kind == Kind::Files as u8;
                let same_text = !files || has_plain_text(&tx, id, c)?;
                tx.prepare_cached("DELETE FROM formats WHERE clip_id = ?1")?
                    .execute([id])?;
                // A file list is indexed again if its text has changed, and then
                // `compact` rewrites the whole index. Without that, spare it.
                if !files || !same_text {
                    count_delete(&tx)?;
                }
                (id, true, same_text)
            }
            None => {
                tx.prepare_cached(
                    "INSERT INTO clips (seq, hash, kind, preview, source_app, created_at, used_at, size,
                        window_title, page_address)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7, ?8, ?9)",
                )?
                .execute(params![
                    seq,
                    &hash[..],
                    kind,
                    preview,
                    c.source_app,
                    c.at,
                    size,
                    c.origin.window_title,
                    c.origin.page_address
                ])?;
                (tx.last_insert_rowid(), false, false)
            }
        };
        add_formats(&tx, id, &c.formats, false)?;
        add_formats(&tx, id, original, true)?;
        if !indexed {
            index_text(&tx, id)?;
        }
        tx.commit()?;

        let id = ClipId(id);
        Ok(if moved {
            Added::Moved(id)
        } else {
            Added::New(id)
        })
    }

    pub fn recent(&self, limit: u32, before_seq: Option<i64>) -> Result<Vec<Row>, Error> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {ROW_COLUMNS} FROM clips c WHERE c.deleted_at IS NULL AND c.seq < ?2
             ORDER BY c.seq DESC LIMIT ?1"
        ))?;
        let rows = stmt.query_map(params![limit, before_seq.unwrap_or(i64::MAX)], row_from)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn row(&self, id: ClipId) -> Result<Option<Row>, Error> {
        Ok(self
            .conn
            .prepare_cached(&format!(
                "SELECT {ROW_COLUMNS} FROM clips c WHERE c.id = ?1 AND c.deleted_at IS NULL"
            ))?
            .query_row([id.0], row_from)
            .optional()?)
    }

    pub fn details(&self, id: ClipId) -> Result<Option<Details>, Error> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT created_at, window_title, page_address, expires_at, wipe_after_paste, template,
                    EXISTS (SELECT 1 FROM formats WHERE clip_id = clips.id AND original = 1)
                 FROM clips WHERE id = ?1 AND deleted_at IS NULL",
            )?
            .query_row([id.0], |r| {
                Ok(Details {
                    created_at: r.get(0)?,
                    origin: Origin {
                        window_title: r.get(1)?,
                        page_address: r.get(2)?,
                    },
                    expires_at: r.get(3)?,
                    wipe_after_paste: r.get(4)?,
                    template: r.get(5)?,
                    has_original: r.get(6)?,
                })
            })
            .optional()?)
    }

    /// The clip with up to `each_side` newer and older ones, newest first like
    /// `recent`. Empty when the clip is gone.
    pub fn around(&self, id: ClipId, each_side: u32) -> Result<Vec<Row>, Error> {
        let Some(row) = self.row(id)? else {
            return Ok(Vec::new());
        };
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {ROW_COLUMNS} FROM clips c WHERE c.deleted_at IS NULL AND c.seq > ?2
             ORDER BY c.seq LIMIT ?1"
        ))?;
        let newer = stmt.query_map(params![each_side, row.seq], row_from)?;
        let mut rows: Vec<Row> = newer.collect::<Result<_, _>>()?;
        rows.reverse();
        let older = self.recent(each_side, Some(row.seq))?;
        rows.push(row);
        rows.extend(older);
        Ok(rows)
    }

    pub fn formats(&self, id: ClipId) -> Result<Vec<Format>, Error> {
        Ok(format_set(&self.conn, id, false)?)
    }

    /// The formats as copied, if the text was cleaned. Empty if not.
    pub fn original(&self, id: ClipId) -> Result<Vec<Format>, Error> {
        Ok(format_set(&self.conn, id, true)?)
    }

    pub fn touch(&mut self, id: ClipId, at: i64) -> Result<(), Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let seq = next_seq(&tx)?;
        tx.prepare_cached(
            "UPDATE clips SET seq = ?2, used_at = ?3 WHERE id = ?1 AND deleted_at IS NULL",
        )?
        .execute(params![id.0, seq, at])?;
        tx.commit()?;
        Ok(())
    }

    /// Removes the clips for good. `delete` leaves room for an undo.
    pub fn delete_now(&mut self, ids: &[ClipId]) -> Result<usize, Error> {
        if ids.is_empty() {
            return Ok(0);
        }
        let removed = self.past_index_damage(|store| store.try_delete(ids))?;
        if removed > 0 {
            // The clips are gone by now, so an error here is not the caller's.
            let _ = self.release_pages(FREE_PAGES_PER_DELETE);
        }
        Ok(removed)
    }

    fn try_delete(&mut self, ids: &[ClipId]) -> Result<usize, Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let removed = delete_in(&tx, ids)?;
        tx.commit()?;
        Ok(removed)
    }

    /// Does one short step of the clean-up that `delete_now`, `purge_deleted`,
    /// `expire` and a change of a stored clip leave for idle time. Returns whether
    /// work is left; call it again until it is not.
    ///
    /// Right after `delete_now` the clip is gone from every query. Three copies can
    /// remain on disk until this returns false: on free pages of the file, in
    /// the write-ahead log, and as trigrams in the search index. What is pending is
    /// noted in the file, so the clean-up carries on when this is next called,
    /// also after a restart. A search index that was found damaged is rebuilt
    /// here as well.
    ///
    /// When to call it, each time until it returns false:
    /// - After every start, once the window can be used, even if nothing is
    ///   deleted in that session.
    /// - After `delete_now`, and after the last step of `purge_deleted`.
    /// - After `expire` at once if a clip had a time of its own, because those are
    ///   often secrets. For the usual limits at most once an hour, because
    ///   removing one clip rewrites the whole search index. Do not call `expire`
    ///   until it is finished.
    /// - When idle after `add` returned `Moved`. That is quick: a copy of a text
    ///   that is already stored leaves nothing to do in the search index.
    ///
    /// Pause 5 ms between calls, so that a waiting `add` on another connection
    /// gets its turn. If it still returns true after a minute, something else
    /// keeps the file in use: try again every few minutes. Quitting need not
    /// wait for it.
    ///
    /// A step never waits for a lock: if another connection holds it, nothing
    /// is done and work is left. A step releases up to `pages` free pages, at
    /// most 256, and with zero pages it gets no further than the index.
    pub fn compact(&mut self, pages: u32) -> Result<bool, Error> {
        let pending = meta(&self.conn, SCRUB_KEY)?;
        let free = self.free_pages()?;
        if pending.is_none() && free == 0 {
            return Ok(false);
        }
        self.background_step(|store| store.compact_step(pending, free, pages))
    }

    // Runs one step of work that nobody waits for. It returns whether work is
    // left, which is also the answer when another connection holds the lock.
    pub(crate) fn background_step(
        &mut self,
        step: impl FnOnce(&mut Store) -> Result<bool, Error>,
    ) -> Result<bool, Error> {
        self.conn.busy_timeout(Duration::ZERO)?;
        let left = self
            .checkpoint_after(LOG_PAGES_IN_STEPS)
            .and_then(|()| step(self))
            .or_else(|e| self.note_index_damage(e).map(|()| true));
        let restored = self.checkpoint_after(LOG_PAGES);
        // Without this every later `add` would fail at once on a locked file,
        // so no error above may return before it.
        self.conn.busy_handler(Some(wait_for_lock))?;
        match left {
            Err(Error::Db(e)) if e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => Ok(true),
            left => restored.and(left),
        }
    }

    fn checkpoint_after(&self, pages: u32) -> Result<(), Error> {
        Ok(self.conn.pragma_update(None, "wal_autocheckpoint", pages)?)
    }

    fn compact_step(&mut self, pending: Option<i64>, free: u32, pages: u32) -> Result<bool, Error> {
        if let Some(from) = meta(&self.conn, REINDEX_KEY)? {
            self.rebuild_index(from)?;
            return Ok(true);
        }
        if pending.is_some() && self.index_has_deleted_text()? {
            self.merge_index()?;
            return Ok(true);
        }
        if free > 0 {
            let left = self.release_pages(pages.min(FREE_PAGES_PER_DELETE))?;
            return Ok(pending.is_some() || left > 0);
        }
        let Some(deletes) = pending else {
            return Ok(false);
        };
        if !self.empty_log()? {
            return Ok(true);
        }
        // A delete since the start of this step has changed the count.
        let cleared = self.conn.execute(
            "DELETE FROM meta WHERE key = ?1 AND value = ?2",
            params![SCRUB_KEY, deletes],
        )?;
        Ok(cleared == 0)
    }

    // For everything that writes to the search index. If that turns out to be
    // damaged, the work is done again and leaves it alone.
    pub(crate) fn past_index_damage<T>(
        &mut self,
        mut work: impl FnMut(&mut Store) -> Result<T, Error>,
    ) -> Result<T, Error> {
        work(self).or_else(|e| {
            self.note_index_damage(e)?;
            work(self)
        })
    }

    // If `e` comes from a damaged search index, puts the index out of use until
    // `compact` has rebuilt it, so that the caller can go on without it. Any
    // other error is given back.
    pub(crate) fn note_index_damage(&self, e: Error) -> Result<(), Error> {
        let suspect = matches!(&e, Error::Db(e) if may_be_index_damage(e));
        if !suspect || self.index_is_damaged()? {
            return Err(e);
        }
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        count_delete(&tx)?;
        set_meta(&tx, REINDEX_KEY, INDEX_DAMAGED)?;
        Ok(tx.commit()?)
    }

    fn index_is_damaged(&self) -> Result<bool, Error> {
        Ok(meta(&self.conn, REINDEX_KEY)? == Some(INDEX_DAMAGED))
    }

    pub(crate) fn index_is_whole(&self) -> Result<bool, Error> {
        Ok(meta(&self.conn, REINDEX_KEY)?.is_none())
    }

    // Empties a damaged index, then fills it from the stored text with the
    // newest clips first, a little of either in each step.
    fn rebuild_index(&self, from: i64) -> Result<(), Error> {
        // Each step adds a segment, so they are merged before there are many.
        if from != INDEX_DAMAGED && self.merge(MERGE_PAGES)? {
            return Ok(());
        }
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        if from == INDEX_DAMAGED {
            // Rows up to 10 are FTS5's own records, which `delete-all` resets.
            let emptied = tx.execute(
                "DELETE FROM clip_text_data WHERE id IN
                 (SELECT id FROM clip_text_data WHERE id > 10 LIMIT ?1)",
                [EMPTIED_PER_STEP],
            )?;
            if emptied < EMPTIED_PER_STEP as usize {
                tx.execute(
                    "INSERT INTO clip_text (clip_text) VALUES ('delete-all')",
                    [],
                )?;
                let end = "SELECT COALESCE(MAX(id), 0) + 1 FROM clips";
                set_meta(&tx, REINDEX_KEY, tx.query_row(end, [], |r| r.get(0))?)?;
            }
            return Ok(tx.commit()?);
        }
        let started = Instant::now();
        let mut from = from;
        while started.elapsed() < STEP_TIME {
            let next: Option<i64> = tx
                .prepare_cached("SELECT MAX(id) FROM clips WHERE id < ?1")?
                .query_row([from], |r| r.get(0))?;
            let Some(id) = next else {
                tx.execute("DELETE FROM meta WHERE key = ?1", [REINDEX_KEY])?;
                return Ok(tx.commit()?);
            };
            index_text(&tx, id)?;
            from = id;
        }
        set_meta(&tx, REINDEX_KEY, from)?;
        Ok(tx.commit()?)
    }

    // A delete only marks the clip in the index. FTS5 keeps those marks beside
    // the segment that holds the text and drops both once the segment has been
    // merged into another.
    fn index_has_deleted_text(&self) -> Result<bool, Error> {
        Ok(self
            .conn
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM clip_text_data WHERE id >= ?1)")?
            .query_row([FIRST_TOMBSTONE_ROWID], |r| r.get(0))?)
    }

    fn merge_index(&self) -> Result<(), Error> {
        // A negative count starts a rewrite of the whole index. Only do that
        // when no merge is under way, or every `add` would start it again.
        if !self.merge(MERGE_PAGES)? {
            self.add_passing_segment()?;
            self.merge(-MERGE_PAGES)?;
        }
        Ok(())
    }

    // Returns whether there was anything to merge.
    fn merge(&self, pages: i32) -> Result<bool, Error> {
        let before = self.conn.total_changes();
        self.conn
            .prepare_cached("INSERT INTO clip_text (clip_text, rank) VALUES ('merge', ?1)")?
            .execute([pages])?;
        // FTS5 documents one change as "found nothing to merge".
        Ok(self.conn.total_changes() - before > 1)
    }

    // Rewriting an index of one segment puts it one level higher each time, and
    // FTS5 calls an index of more than 2,000 levels corrupt. With a second
    // segment at the bottom it starts again from level 64 at most. No clip has
    // this id, and the rewrite drops the row.
    fn add_passing_segment(&self) -> Result<(), Error> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        tx.execute("INSERT INTO clip_text (rowid, text) VALUES (-1, 'aaa')", [])?;
        tx.execute("DELETE FROM clip_text WHERE rowid = -1", [])?;
        Ok(tx.commit()?)
    }

    // Copying the log does not block writers when passive, so what is left for
    // the truncating run, which does, is short.
    fn empty_log(&self) -> Result<bool, Error> {
        let mut busy = 0;
        for mode in ["PASSIVE", "TRUNCATE"] {
            busy = self
                .conn
                .query_row(&format!("PRAGMA wal_checkpoint({mode})"), [], |r| {
                    r.get::<_, i64>(0)
                })?;
        }
        Ok(busy == 0)
    }

    fn release_pages(&mut self, pages: u32) -> Result<u32, Error> {
        // incremental_vacuum(0) would free everything at once.
        if pages > 0 {
            // The pragma frees one page each time a row is read from it.
            let mut stmt = self
                .conn
                .prepare(&format!("PRAGMA incremental_vacuum({pages})"))?;
            let mut rows = stmt.query([])?;
            while rows.next()?.is_some() {}
        }
        self.free_pages()
    }

    fn free_pages(&self) -> Result<u32, Error> {
        let free: i64 = self
            .conn
            .prepare_cached("PRAGMA freelist_count")?
            .query_row([], |r| r.get(0))?;
        Ok(free.max(0) as u32)
    }

    fn open_file(path: &Path) -> Result<Store, Error> {
        let mut conn = Connection::open(path)?;
        conn.busy_handler(Some(wait_for_lock))?;
        Self::setup(conn)
    }

    fn setup(mut conn: Connection) -> Result<Store, Error> {
        // Has to come before anything is written; it cannot be changed later.
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "journal_size_limit", WAL_LIMIT_BYTES)?;
        // Zeroes what is deleted inside a page, but not pages that become free,
        // or deleting a large image would write it out once more. `compact`
        // gives those back to the file system.
        conn.pragma_update(None, "secure_delete", "FAST")?;
        conn.pragma_update(None, "cache_size", -256)?;
        conn.pragma_update(None, "mmap_size", 0)?;
        conn.pragma_update(None, "foreign_keys", true)?;
        // Without this SQLite looks at the bound values while planning, and
        // compiles a cached statement again each time a LIMIT is bound.
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG, true)?;
        crate::search::add_functions(&conn)?;
        let stop_at = StopAt::default();
        stop_at.watch(&mut conn)?;
        migrate(&conn, MIGRATIONS)?;
        Ok(Store {
            conn,
            max_clip_bytes: DEFAULT_MAX_CLIP_BYTES,
            search_budget: crate::search::DEFAULT_SEARCH_BUDGET,
            stop_at,
            undo_ended: i64::MIN,
        })
    }
}

// SQLite's own busy timeout sleeps up to 100 ms between tries, which can miss
// the pauses between the steps of `compact` many times in a row.
fn wait_for_lock(tries: i32) -> bool {
    std::thread::sleep(LOCK_POLL);
    tries < LOCK_POLLS
}

fn migrate(conn: &Connection, migrations: &[&str]) -> Result<(), Error> {
    let supported = migrations.len() as i64;
    let found: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if found > supported {
        return Err(Error::NewerSchema { found, supported });
    }
    for (i, sql) in migrations.iter().enumerate().skip(found as usize) {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", i as i64 + 1)?;
        tx.commit()?;
    }
    Ok(())
}

pub(crate) fn plain_text(text: &str) -> Format {
    Format {
        name: "text/plain".into(),
        data: text.into(),
    }
}

pub(crate) fn total_size(formats: &[Format]) -> u64 {
    formats.iter().map(|f| f.data.len() as u64).sum()
}

pub(crate) fn format_set(
    conn: &Connection,
    id: ClipId,
    original: bool,
) -> rusqlite::Result<Vec<Format>> {
    let mut stmt = conn.prepare_cached(
        "SELECT f.name, f.data FROM clips c JOIN formats f ON f.clip_id = c.id
         WHERE c.id = ?1 AND c.deleted_at IS NULL AND f.original = ?2 ORDER BY f.id",
    )?;
    stmt.query_map(params![id.0, original], format_from)?
        .collect()
}

fn has_plain_text(conn: &Connection, id: i64, c: &Capture) -> rusqlite::Result<bool> {
    let text = c.formats.iter().find(|f| f.name == "text/plain");
    conn.prepare_cached(
        "SELECT (SELECT data FROM formats
                 WHERE clip_id = ?1 AND original = 0 AND name = 'text/plain') IS ?2",
    )?
    .query_row(params![id, text.map(|f| &f.data)], |r| r.get(0))
}

pub(crate) fn add_formats(
    conn: &Connection,
    id: i64,
    formats: &[Format],
    original: bool,
) -> rusqlite::Result<()> {
    // The first format of a name wins, matching how kind detection looks them up.
    let mut insert = conn.prepare_cached(
        "INSERT OR IGNORE INTO formats (clip_id, name, data, original) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for f in formats {
        insert.execute(params![id, f.name, f.data, original])?;
    }
    Ok(())
}

pub(crate) fn delete_in(conn: &Connection, ids: &[ClipId]) -> rusqlite::Result<usize> {
    let index_works = meta(conn, REINDEX_KEY)? != Some(INDEX_DAMAGED);
    let mut stmt = conn.prepare_cached("DELETE FROM clips WHERE id = ?1")?;
    let mut unindex = conn.prepare_cached("DELETE FROM clip_text WHERE rowid = ?1")?;
    let mut removed = 0;
    for id in ids {
        removed += stmt.execute([id.0])?;
        if index_works {
            unindex.execute([id.0])?;
        }
    }
    if removed > 0 {
        count_delete(conn)?;
    }
    Ok(removed)
}

// Tells `compact` that there is something to clean up. That is also so after a
// change: what was replaced is still in the log, and in the index if it was there.
pub(crate) fn count_delete(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, 1)
         ON CONFLICT (key) DO UPDATE SET value = value + 1",
        [SCRUB_KEY],
    )?;
    Ok(())
}

fn meta(conn: &Connection, key: &str) -> rusqlite::Result<Option<i64>> {
    conn.prepare_cached("SELECT value FROM meta WHERE key = ?1")?
        .query_row([key], |r| r.get(0))
        .optional()
}

fn set_meta(conn: &Connection, key: &str, value: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        params![key, value],
    )?;
    Ok(())
}

// Reads the clip back from the tables, so that the index always holds what is
// stored. The title comes first and leaves the text its full length.
pub(crate) fn index_text(conn: &Connection, id: i64) -> Result<(), Error> {
    if meta(conn, REINDEX_KEY)? == Some(INDEX_DAMAGED) {
        return Ok(());
    }
    conn.prepare_cached("DELETE FROM clip_text WHERE rowid = ?1")?
        .execute([id])?;
    let title: Option<String> = conn
        .prepare_cached("SELECT title FROM clips WHERE id = ?1")?
        .query_row([id], |r| r.get(0))?;
    let mut text = title.unwrap_or_default();
    let mut room = INDEXED_TEXT_BYTES;
    let mut head = Vec::new();
    let mut blob = None;
    for name in ["text/plain", "text/uri-list"] {
        let format: Option<i64> = conn
            .prepare_cached(
                "SELECT id FROM formats WHERE clip_id = ?1 AND original = 0 AND name = ?2",
            )?
            .query_row(params![id, name], |r| r.get(0))
            .optional()?;
        let Some(format) = format else {
            continue;
        };
        read_head(conn, &mut blob, format, room, &mut head)?;
        room -= head.len();
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&String::from_utf8_lossy(&head));
    }
    if text.trim().is_empty() {
        return Ok(());
    }
    conn.prepare_cached("INSERT INTO clip_text (rowid, text) VALUES (?1, ?2)")?
        .execute(params![id, one_i(&shorten_gaps(&text))])?;
    Ok(())
}

// Cuts runs of whitespace to two characters. A query has at most one in a row,
// so it finds the same clips, but three spaces would be by far the most common
// trigram in source code, and `compact` cannot stop inside a trigram.
fn shorten_gaps(text: &str) -> String {
    let mut run = 0;
    text.chars()
        .filter(|c| {
            run = if c.is_whitespace() { run + 1 } else { 0 };
            run <= 2
        })
        .collect()
}

fn next_seq(conn: &Connection) -> rusqlite::Result<i64> {
    // A deleted clip may come back to its old place, so that stays taken.
    conn.prepare_cached(
        "SELECT MAX(
            COALESCE((SELECT MAX(seq) FROM clips WHERE deleted_at IS NULL), 0),
            COALESCE((SELECT MAX(seq) FROM clips WHERE deleted_at IS NOT NULL), 0)
         ) + 1",
    )?
    .query_row([], |r| r.get(0))
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

// FTS5 reports some damage as a failed constraint in its own tables. SQLite
// passes that on without saying which one, unlike a constraint of ours.
fn may_be_index_damage(e: &rusqlite::Error) -> bool {
    match e.sqlite_error_code() {
        Some(ErrorCode::DatabaseCorrupt) => true,
        Some(ErrorCode::ConstraintViolation) => e.to_string() == "constraint failed",
        _ => false,
    }
}

fn is_damage(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    )
}

// Looks at the file without SQLite, which would copy a log it finds beside the
// file into it.
fn is_plain(path: &Path) -> std::io::Result<bool> {
    let file = match File::open(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(true),
        file => file?,
    };
    let mut start = Vec::new();
    file.take(PLAIN_START.len() as u64)
        .read_to_end(&mut start)?;
    Ok(start.is_empty() || start == PLAIN_START)
}

fn set_aside(path: &Path, why: &str) -> Result<PathBuf, Error> {
    let ms = now_ms();
    let kept = with_ending(path, &format!(".{why}-{ms}"));
    move_history(path, &kept)?;
    Ok(kept)
}

// The files beside the history go with it. The new database would throw away or
// replay a log that belongs to the old one, and without its key file an encrypted
// history is lost.
fn move_history(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut moved = Vec::new();
    for ending in ["", "-wal", "-shm", "-journal", ".key"] {
        let (old, new) = (with_ending(from, ending), with_ending(to, ending));
        match std::fs::rename(&old, &new) {
            Ok(()) => moved.push((old, new)),
            Err(e) if e.kind() == ErrorKind::NotFound && !ending.is_empty() => {}
            Err(e) => {
                for (old, new) in moved {
                    let _ = std::fs::rename(new, old);
                }
                return Err(e);
            }
        }
    }
    Ok(())
}

fn with_ending(path: &Path, ending: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(ending);
    name.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use std::thread;

    #[test]
    fn a_history_that_cannot_be_moved_whole_stays_where_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("clips.db"), dir.path().join("kept"));
        for ending in ["", "-wal", ".key"] {
            std::fs::write(with_ending(&from, ending), ending).unwrap();
        }
        // The key file is the last to go, and its new name is taken by a folder.
        std::fs::create_dir(with_ending(&to, ".key")).unwrap();

        assert!(move_history(&from, &to).is_err());
        for ending in ["", "-wal", ".key"] {
            let there = std::fs::read_to_string(with_ending(&from, ending));
            assert_eq!(there.unwrap(), ending);
        }
        assert!(!to.exists() && !with_ending(&to, "-wal").exists());
    }

    #[test]
    fn a_build_that_knows_only_the_first_layout_refuses_a_newer_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        drop(Store::open(&path).unwrap());
        let conn = Connection::open(&path).unwrap();
        let err = migrate(&conn, &MIGRATIONS[..1]).unwrap_err();
        assert!(
            matches!(err, Error::NewerSchema { found, supported: 1 } if found > 1),
            "{err}"
        );
    }

    #[test]
    fn a_failed_step_leaves_the_wait_for_locks_on() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        for allowed in [0, 1] {
            let mut store = Store::open(&path).unwrap().store;
            count_delete(&store.conn).unwrap();
            let mut seen = 0;
            let fail_later = move |ctx: AuthContext<'_>| match ctx.action {
                AuthAction::Pragma {
                    pragma_name: "wal_autocheckpoint",
                    ..
                } => {
                    seen += 1;
                    if seen > allowed {
                        Authorization::Deny
                    } else {
                        Authorization::Allow
                    }
                }
                _ => Authorization::Allow,
            };
            store.conn.authorizer(Some(fail_later)).unwrap();
            assert!(store.compact(10).is_err());
            store
                .conn
                .authorizer(None::<fn(AuthContext<'_>) -> Authorization>)
                .unwrap();

            let other = Connection::open(&path).unwrap();
            other.execute_batch("BEGIN IMMEDIATE").unwrap();
            let writer = thread::spawn(move || {
                thread::sleep(Duration::from_millis(100));
                other.execute_batch("COMMIT").unwrap();
            });
            let waited = store.touch(ClipId(1), 1);
            writer.join().unwrap();
            assert!(waited.is_ok(), "after {allowed}: {waited:?}");
        }
    }

    #[test]
    fn only_damage_to_the_index_puts_it_out_of_use() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let mut store = Store::open(&path).unwrap().store;
        let group = store.add_group(None, "a").unwrap().0;
        for sql in [
            "INSERT INTO formats (clip_id, name, data) VALUES (99, 'a', '')".to_string(),
            format!("INSERT INTO clip_groups (id, name) VALUES ({group}, 'b')"),
            "INSERT INTO clip_groups (name) VALUES (NULL)".to_string(),
        ] {
            let e = store.conn.execute(&sql, []).unwrap_err();
            assert_eq!(e.sqlite_error_code(), Some(ErrorCode::ConstraintViolation));
            assert!(store.note_index_damage(e.into()).is_err(), "{sql}");
            assert!(store.index_is_whole().unwrap(), "{sql}");
        }

        let mut add = |text: &str| {
            let formats = vec![plain_text(text)];
            let copied = Capture {
                formats,
                source_app: None,
                at: 1,
                origin: Origin::default(),
            };
            store.add(&copied).unwrap();
            store.index_is_whole().unwrap()
        };
        // With an old list of its segments the index takes one number twice.
        let side = Connection::open(&path).unwrap();
        let list = "FROM clip_text_data WHERE id = 10";
        let old: Vec<u8> = side
            .query_row(&format!("SELECT block {list}"), [], |r| r.get(0))
            .unwrap();
        assert!(add("one"));
        side.execute("UPDATE clip_text_data SET block = ?1 WHERE id = 10", [old])
            .unwrap();
        assert!(!add("two"));
        assert_eq!(store.recent(10, None).unwrap().len(), 2);
    }
}
