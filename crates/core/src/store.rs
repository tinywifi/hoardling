use crate::search::{StopAt, one_i, read_head};
use crate::{Capture, ClipId, Format, GroupId, HotkeyTarget, Kind, Origin, Pin, QueryError};
use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode, OptionalExtension, TransactionBehavior, params};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// Longer text is indexed only up to this point; short queries and regexes still
// see more.
const INDEXED_TEXT_BYTES: usize = 256 * 1024;
const DEFAULT_MAX_CLIP_BYTES: u64 = 64 * 1024 * 1024;
pub(crate) const WAL_LIMIT_BYTES: i64 = 4 * 1024 * 1024;
const SCRUB_KEY: &str = "scrub";
pub(crate) const FREE_PAGES_PER_DELETE: u32 = 256;
pub(crate) const STEP_TIME: Duration = Duration::from_millis(5);
const AUTOMERGE_DEFAULT: i64 = 4;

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
    CREATE UNIQUE INDEX buffers_slot ON buffers(slot, name);",
];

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
    pub fn open(path: &Path) -> Result<Opened, Error> {
        match Self::open_file(path) {
            Ok(store) => Ok(Opened {
                store,
                recovered_from: None,
            }),
            Err(Error::Db(e)) if is_damage(&e) => {
                let kept = set_aside(path)?;
                Ok(Opened {
                    store: Self::open_file(path)?,
                    recovered_from: Some(kept),
                })
            }
            Err(e) => Err(e),
        }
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
                    ask_for_scrub(&tx)?;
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
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let removed = delete_in(&tx, ids)?;
        tx.commit()?;
        if removed > 0 {
            self.release_pages(FREE_PAGES_PER_DELETE)?;
        }
        Ok(removed)
    }

    /// Finishes the clean-up that `delete_now`, `purge_deleted` and `expire` leave
    /// for idle time and returns how many free pages are still in the file.
    ///
    /// Right after those the clip is gone from every query, its rows are
    /// zeroed on their pages, and up to 256 free pages go back to the file
    /// system. Two copies can remain on disk until this runs: older page
    /// images in the write-ahead log, and the clip's trigrams in the search
    /// index. This rebuilds the index, truncates the log and releases up to
    /// `pages` more free pages. Zero pages skips only that last step. Safe to
    /// call at any time; it does nothing when no clean-up is pending.
    pub fn compact(&mut self, pages: u32) -> Result<u32, Error> {
        let pending = self.scrub_pending()?;
        if pending {
            self.conn
                .execute("INSERT INTO clip_text (clip_text) VALUES ('optimize')", [])?;
        }
        let left = self.release_pages(pages)?;
        if pending {
            let busy: i64 = self
                .conn
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
            // A reader held the log open; try again on the next call.
            if busy == 0 {
                self.conn
                    .execute("DELETE FROM meta WHERE key = ?1", [SCRUB_KEY])?;
            }
        }
        Ok(left)
    }

    fn scrub_pending(&self) -> Result<bool, Error> {
        let found: Option<i64> = self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [SCRUB_KEY], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(found.is_some())
    }

    pub(crate) fn release_pages(&mut self, pages: u32) -> Result<u32, Error> {
        // incremental_vacuum(0) would free everything at once.
        if pages > 0 {
            self.conn
                .execute_batch(&format!("PRAGMA incremental_vacuum({pages})"))?;
        }
        let left: i64 = self
            .conn
            .query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
        Ok(left.max(0) as u32)
    }

    fn open_file(path: &Path) -> Result<Store, Error> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_millis(2000))?;
        // Has to come before anything is written; it cannot be changed later.
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "journal_size_limit", WAL_LIMIT_BYTES)?;
        let mut store = Self::setup(conn)?;
        store.finish_pending()?;
        Ok(store)
    }

    fn finish_pending(&mut self) -> Result<(), Error> {
        let free: i64 = self
            .conn
            .query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
        if free > 0 || self.scrub_pending()? {
            self.compact(FREE_PAGES_PER_DELETE)?;
        }
        Ok(())
    }

    fn setup(mut conn: Connection) -> Result<Store, Error> {
        conn.pragma_update(None, "secure_delete", true)?;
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
    let mut stmt = conn.prepare_cached("DELETE FROM clips WHERE id = ?1")?;
    let mut unindex = conn.prepare_cached("DELETE FROM clip_text WHERE rowid = ?1")?;
    let mut removed = 0;
    for id in ids {
        removed += stmt.execute([id.0])?;
        unindex.execute([id.0])?;
    }
    if removed > 0 {
        ask_for_scrub(conn)?;
    }
    Ok(removed)
}

pub(crate) fn set_automerge(conn: &Connection, on: bool) -> rusqlite::Result<()> {
    let wanted = if on { AUTOMERGE_DEFAULT } else { 0 };
    let current: Option<i64> = conn
        .prepare_cached("SELECT v FROM clip_text_config WHERE k = 'automerge'")?
        .query_row([], |r| r.get(0))
        .optional()?;
    if current.unwrap_or(AUTOMERGE_DEFAULT) != wanted {
        conn.execute(
            "INSERT INTO clip_text (clip_text, rank) VALUES ('automerge', ?1)",
            [wanted],
        )?;
    }
    Ok(())
}

// Text that was replaced or removed is still in the index and the log until
// `compact` has run.
pub(crate) fn ask_for_scrub(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, 1)",
        [SCRUB_KEY],
    )?;
    Ok(())
}

// Reads the clip back from the tables, so that the index always holds what is
// stored. The title comes first and leaves the text its full length.
pub(crate) fn index_text(conn: &Connection, id: i64) -> Result<(), Error> {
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
        .execute(params![id, one_i(&text)])?;
    Ok(())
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

fn is_damage(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    )
}

// The -wal and -shm files go with the main file, or the new database would
// replay a log that belongs to the old one.
fn set_aside(path: &Path) -> Result<PathBuf, Error> {
    let ms = now_ms();
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let kept = path.with_file_name(format!("{name}.damaged-{ms}"));
    std::fs::rename(path, &kept)?;
    for suffix in ["-wal", "-shm"] {
        let side = path.with_file_name(format!("{name}{suffix}"));
        let to = path.with_file_name(format!("{name}.damaged-{ms}{suffix}"));
        match std::fs::rename(&side, &to) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
