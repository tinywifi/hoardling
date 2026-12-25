use crate::{Capture, ClipId, Format, Kind, QueryError};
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
// Set while there is something to clean up, to the number of clips that were
// deleted since the last clean-up was done.
const SCRUB_KEY: &str = "scrub";
// Where a search index that is made again is on its way back. It is out of use
// while it is being emptied. While it is being filled it is used, and this is
// the lowest clip id that is back in it, or INDEX_FILLED once all are.
const REINDEX_KEY: &str = "reindex";
// Found damaged, or hardly any of the clips in it are left.
const INDEX_DAMAGED: i64 = i64::MAX;
// Damaged again before the clean-up was done. One rebuild has to do, or the
// clean-up might never end, so it is emptied and then out of use for good.
const INDEX_DAMAGED_AGAIN: i64 = i64::MAX - 1;
const INDEX_GIVEN_UP: i64 = i64::MAX - 2;
const INDEX_FILLED: i64 = 0;
// The value of SCRUB_KEY for which the whole index was last rewritten.
const REWRITTEN_KEY: &str = "rewritten";
// Set when the index was filled again without clips that could not be read.
const GAPS_KEY: &str = "gaps";
// There once a free page could not be given back, because SQLite would have to
// move a damaged page for it. From then on free pages stay in the file, and
// this is the value of SCRUB_KEY for which they were last overwritten.
const STUCK_KEY: &str = "stuck";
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
// FTS5's own default. With less, every clip is written again more often.
const FEWEST_TO_MERGE: i32 = 4;
const EMPTIED_PER_STEP: u32 = 64;
// FTS5 counts only the pages that a merge writes and not those it reads, so
// with hardly any clips left in it one merge could go through the whole index.
// With more clips deleted than this for each one left, it is made again.
const DELETED_PER_CLIP: i64 = 16;
// Text that is read for one step of filling the index again.
const REFILL_BYTES: usize = 64 * 1024;
const MERGE_PAGES_PER_ADD: i32 = 32;
// `compact` does most of it then, so an `add` need not take as long.
const MERGE_PAGES_PER_ADD_IN_CLEAN_UP: i32 = 16;
// In an FTS5 data table the rowids from here on hold the marks of deleted rows.
// This is part of its file format: segment ids from 1 << 16 up, shifted by 37.
const FIRST_TOMBSTONE_ROWID: i64 = 1 << 53;

// One entry per schema version. Nothing has shipped yet, so version 1 is
// still edited in place; once it ships, changes go in a new entry.
const MIGRATIONS: &[&str] = &["CREATE TABLE clips (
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
    );
    INSERT INTO clip_text (clip_text, rank) VALUES ('automerge', 0);"];

const PLAIN_START: &[u8] = b"SQLite format 3\0";
// The files of one history, in the order in which they are renamed.
const ENDINGS: [&str; 5] = ["", "-wal", "-shm", ".key", "-journal"];

#[derive(Debug)]
pub enum Error {
    Db(rusqlite::Error),
    Io(std::io::Error),
    Query(QueryError),
    NewerSchema {
        found: i64,
        supported: i64,
    },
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
            Error::NewerSchema { .. } | Error::NotPlain => None,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Added {
    New(ClipId),
    Moved(ClipId),
    TooLarge,
}

/// What one step of [`Store::compact`] came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanUp {
    /// Nothing is left to clean up.
    Done,
    /// The step did its part. Pause, then do the next.
    More,
    /// Another connection held a lock, so nothing was done. Try again later.
    Locked,
}

pub struct Opened {
    pub store: Store,
    pub recovered_from: Option<PathBuf>,
}

pub struct Store {
    pub(crate) conn: Connection,
    max_clip_bytes: u64,
    pub(crate) search_budget: Duration,
}

pub(crate) const ROW_COLUMNS: &str =
    "c.id, c.seq, c.kind, c.preview, c.source_app, c.used_at, c.size";

pub(crate) fn row_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        id: ClipId(r.get(0)?),
        seq: r.get(1)?,
        kind: kind_from(r.get(2)?),
        preview: r.get(3)?,
        source_app: r.get(4)?,
        used_at: r.get(5)?,
        size: r.get::<_, i64>(6)?.max(0) as u64,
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
    /// A damaged history is set aside and a new one is started. If the file is
    /// missing or empty and a log or a key file is still there, those are renamed
    /// to `<name>.left-<ms>` with their ending and never used. A file that does
    /// not start like a plain SQLite file is not touched, and neither is anything
    /// beside it: that is [`Error::NotPlain`], and [`Store::set_aside`] is there
    /// for a person who wants to start with an empty history.
    ///
    /// While a store is open, this process must never read or copy the file by
    /// any other way than the store, not even to back it up. On macOS and Linux
    /// that drops the locks on it when it closes the file. Another program can
    /// then delete the log, and with it the clips that are only in there.
    pub fn open(path: &Path) -> Result<Opened, Error> {
        if !is_plain(path)? {
            return Err(Error::NotPlain);
        }
        keep_leftovers(path)?;
        match Self::open_file(path) {
            Ok(store) => Ok(Opened {
                store,
                recovered_from: None,
            }),
            Err(Error::Db(e)) if is_damage(&e) => {
                // It may have been replaced since the first look.
                if !is_plain(path)? {
                    return Err(Error::NotPlain);
                }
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

    pub fn add(&mut self, c: &Capture) -> Result<Added, Error> {
        let size: u64 = c.formats.iter().map(|f| f.data.len() as u64).sum();
        if size > self.max_clip_bytes {
            return Ok(Added::TooLarge);
        }
        let (hash, kind, preview) = (c.hash(), c.kind(), c.preview());
        let added = self.write(|tx| add_in(tx, c, &hash, kind, &preview, size as i64))?;
        self.merge_a_little();
        Ok(added)
    }

    // Runs `work` in a transaction. If it fails in a way that the search index
    // can be the cause of, it runs once more without the index. The mark that
    // the index is damaged is part of that second transaction, so damage in any
    // other table is never blamed on the index.
    pub(crate) fn write<T>(
        &self,
        work: impl Fn(&Connection) -> rusqlite::Result<T>,
    ) -> Result<T, Error> {
        let run = |without_index: bool| {
            let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
            if without_index {
                mark_index_damaged(&tx)?;
            }
            let done = work(&tx)?;
            tx.commit()?;
            Ok(done)
        };
        let done = match run(false) {
            Err(e) if may_be_the_index(&e) && index_works(&self.conn)? => run(true),
            done => done,
        };
        Ok(done?)
    }

    // FTS5's automatic merging is off in the schema. It would do up to 64 pages
    // for every level of the index inside the commit of one clip, which can take
    // a second. What cannot be turned off is that it merges a whole level once
    // there are 16 segments on it, so this has to come before that, also while a
    // clean-up is pending that nobody carries on with. The clip is saved by now,
    // so an error here is not the caller's: damage is noted, and anything else
    // is met again by the next merge.
    fn merge_a_little(&self) {
        let pages = match (meta(&self.conn, SCRUB_KEY), self.index_is_whole()) {
            (Ok(None), Ok(true)) => MERGE_PAGES_PER_ADD,
            (Ok(Some(deleted)), Ok(true))
                if matches!(self.hardly_any_clip_is_left(deleted), Ok(false)) =>
            {
                MERGE_PAGES_PER_ADD_IN_CLEAN_UP
            }
            _ => return,
        };
        if let Err(e) = self.merge(pages) {
            let _ = self.note_index_damage(e);
        }
    }

    // Only for errors of statements that read nothing but the index. Takes the
    // index out of use until `compact` has rebuilt it. Any error that damage
    // does not explain is given back.
    pub(crate) fn note_index_damage(&self, e: rusqlite::Error) -> Result<(), Error> {
        if !may_be_the_index(&e) || !index_works(&self.conn)? {
            return Err(e.into());
        }
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        mark_index_damaged(&tx)?;
        Ok(tx.commit()?)
    }

    pub fn recent(&self, limit: u32, before_seq: Option<i64>) -> Result<Vec<Row>, Error> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {ROW_COLUMNS} FROM clips c WHERE c.seq < ?2 ORDER BY c.seq DESC LIMIT ?1"
        ))?;
        let rows = stmt.query_map(params![limit, before_seq.unwrap_or(i64::MAX)], row_from)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn formats(&self, id: ClipId) -> Result<Vec<Format>, Error> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT name, data FROM formats WHERE clip_id = ?1 ORDER BY id")?;
        let rows = stmt.query_map([id.0], |r| {
            Ok(Format {
                name: r.get(0)?,
                data: r.get(1)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn touch(&mut self, id: ClipId, at: i64) -> Result<(), Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let seq = next_seq(&tx)?;
        tx.prepare_cached("UPDATE clips SET seq = ?2, used_at = ?3 WHERE id = ?1")?
            .execute(params![id.0, seq, at])?;
        tx.commit()?;
        Ok(())
    }

    /// Deletes clips and returns how many of them there were. It is an error
    /// only when none of them was deleted.
    ///
    /// Call this with small groups when there is much to delete, with a pause of
    /// 5 ms between them. All of a group go in one transaction, and every other
    /// connection waits that long: 2,000 clips took 0.2 to 0.4 s in a history of
    /// 100,000. An `add` gives up after 2 s. [`Store::compact`] does the rest.
    pub fn delete(&mut self, ids: &[ClipId]) -> Result<usize, Error> {
        if ids.is_empty() {
            return Ok(0);
        }
        let removed = self.write(|tx| delete_in(tx, ids))?;
        if removed > 0 {
            // The clips are gone by now, and `compact` tries this again.
            let _ = self.release_pages(FREE_PAGES_PER_DELETE);
        }
        Ok(removed)
    }

    /// Does one short step of the clean-up that `delete` and `expire` leave for
    /// idle time. Call it again until it is [`CleanUp::Done`].
    ///
    /// Right after `delete` the clip is gone from every query. Three copies can
    /// remain on disk until this is done: on free pages of the file, in the
    /// write-ahead log, and as trigrams in the search index. What is pending is
    /// noted in the file, so the clean-up carries on when this is next called,
    /// also after a restart. A search index that was found damaged is made again
    /// here as well, but not a second time in the same clean-up: then every
    /// search reads the clips themselves from there on, and `cut_short` tells
    /// when it could not read them all.
    ///
    /// When to call it, each time until it is done:
    /// - After every start, once the window can be used, even if nothing is
    ///   deleted in that session.
    /// - After the user deletes something.
    /// - After `expire` at most once an hour, because removing one clip rewrites
    ///   the whole search index. Do not call `expire` until it is finished.
    ///
    /// Pause 5 ms after [`CleanUp::More`], so that a waiting `add` on another
    /// connection gets its turn. In a long history the whole can take minutes.
    /// After [`CleanUp::Locked`] pause for longer, and if it stays locked for a
    /// minute, try again every few minutes. After an error stop, and call it
    /// again after the next start and not before: the same error would come
    /// again. Quitting need not wait for any of it.
    ///
    /// A step releases up to `pages` free pages, at most 256, and with zero
    /// pages it gets no further than the index.
    pub fn compact(&mut self, pages: u32) -> Result<CleanUp, Error> {
        let pending = meta(&self.conn, SCRUB_KEY)?;
        if pending.is_none() && (self.free_pages()? == 0 || meta(&self.conn, STUCK_KEY)?.is_some())
        {
            return Ok(CleanUp::Done);
        }
        let pages = pages.min(FREE_PAGES_PER_DELETE);
        let step = self.background_step(|store| store.compact_step(pending, pages))?;
        Ok(step.unwrap_or(CleanUp::Locked))
    }

    // Runs one step of work that nobody waits for, so it does not wait for a
    // lock either: None means that another connection holds it.
    pub(crate) fn background_step<T>(
        &mut self,
        step: impl FnOnce(&mut Store) -> Result<T, Error>,
    ) -> Result<Option<T>, Error> {
        self.conn.busy_timeout(Duration::ZERO)?;
        let done = self
            .checkpoint_after(LOG_PAGES_IN_STEPS)
            .and_then(|()| step(self));
        let restored = self.checkpoint_after(LOG_PAGES);
        // Without this every later `add` would fail at once on a locked file,
        // so no error above may return before it.
        self.conn.busy_handler(Some(wait_for_lock))?;
        match done {
            Err(Error::Db(e)) if e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => Ok(None),
            done => restored.and(done.map(Some)),
        }
    }

    fn checkpoint_after(&self, pages: u32) -> Result<(), Error> {
        Ok(self.conn.pragma_update(None, "wal_autocheckpoint", pages)?)
    }

    fn compact_step(&mut self, pending: Option<i64>, pages: u32) -> Result<CleanUp, Error> {
        if let Some(pending) = pending {
            match self.index_step(pending) {
                Ok(false) => {}
                Ok(true) => return Ok(CleanUp::More),
                Err(e) => {
                    self.note_index_damage(e)?;
                    return Ok(CleanUp::More);
                }
            }
        }
        let stuck = meta(&self.conn, STUCK_KEY)?;
        if stuck.is_none() && self.free_pages()? > 0 {
            self.release_pages(pages)?;
            return Ok(if pending.is_none() && self.free_pages()? == 0 {
                CleanUp::Done
            } else {
                CleanUp::More
            });
        }
        let Some(deletes) = pending else {
            return Ok(CleanUp::Done);
        };
        if stuck.is_some() && self.blank_free_pages(pages, stuck == pending)? {
            return Ok(CleanUp::More);
        }
        if !self.empty_log()? {
            return Ok(CleanUp::Locked);
        }
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        // A delete since the start of this step has changed the count.
        if meta(&tx, SCRUB_KEY)? != Some(deletes) {
            return Ok(CleanUp::More);
        }
        tx.execute(
            "DELETE FROM meta WHERE key IN (?1, ?2) OR (key = ?3 AND value = ?4)",
            params![SCRUB_KEY, REWRITTEN_KEY, REINDEX_KEY, INDEX_FILLED],
        )?;
        // SCRUB_KEY starts from one again.
        tx.execute("UPDATE meta SET value = 0 WHERE key = ?1", [STUCK_KEY])?;
        tx.commit()?;
        Ok(CleanUp::Done)
    }

    pub(crate) fn index_has_gaps(&self) -> rusqlite::Result<bool> {
        Ok(meta(&self.conn, GAPS_KEY)?.is_some())
    }

    pub(crate) fn index_is_whole(&self) -> Result<bool, Error> {
        let state = meta(&self.conn, REINDEX_KEY)?;
        Ok(state.is_none_or(|state| state == INDEX_FILLED))
    }

    // Returns whether there was anything to do. Errors come from the index and
    // never from the tables of the clips.
    fn index_step(&self, pending: i64) -> rusqlite::Result<bool> {
        let state = meta(&self.conn, REINDEX_KEY)?;
        match state.unwrap_or(INDEX_FILLED) {
            INDEX_GIVEN_UP => return Ok(false),
            state @ (INDEX_DAMAGED | INDEX_DAMAGED_AGAIN) => self.empty_index(state)?,
            INDEX_FILLED if !self.index_has_deleted_text()? => return self.end_rewrite(),
            // Only once in a clean-up, or it might never end.
            INDEX_FILLED if state.is_none() && self.hardly_any_clip_is_left(pending)? => {
                set_meta(&self.conn, REINDEX_KEY, INDEX_DAMAGED)?;
            }
            INDEX_FILLED => self.merge_index(pending)?,
            from => self.refill_index(from)?,
        }
        Ok(true)
    }

    fn hardly_any_clip_is_left(&self, deleted: i64) -> rusqlite::Result<bool> {
        // Neither counts further than it has to.
        let at_least = |table: &str, rows: i64| {
            let sql = format!("SELECT count(*) FROM (SELECT 1 FROM {table} LIMIT ?1)");
            let count = self
                .conn
                .prepare_cached(&sql)?
                .query_row([rows], |r| r.get::<_, i64>(0))?;
            Ok(count >= rows)
        };
        let few = match at_least("clips", deleted / DELETED_PER_CLIP) {
            Err(e) if is_damage(&e) => false,
            enough => !enough?,
        };
        // Taking a small index apart is no faster than merging it.
        Ok(few && at_least("clip_text_idx", EMPTIED_PER_STEP.into())?)
    }

    // Empties a damaged index a little in each step, and then resets it. The
    // tables are written directly, since FTS5 may refuse to work with them.
    fn empty_index(&self, state: i64) -> rusqlite::Result<()> {
        // Rows up to 10 are FTS5's own records and hold no text.
        let tables = [
            ("clip_text_data WHERE id > 10", "id"),
            ("clip_text_idx WHERE 1", "segid, term"),
        ];
        for (rows, key) in tables {
            // Nothing beside a damaged page can be removed, so once the rows
            // before it are gone, those behind it go from the other end.
            for order in ["ASC", "DESC"] {
                let table = rows.split(' ').next().unwrap_or_default();
                let by = key.replace(',', &format!(" {order},"));
                let sql = format!(
                    "DELETE FROM {table} WHERE ({key}) IN
                     (SELECT {key} FROM {rows} ORDER BY {by} {order} LIMIT {EMPTIED_PER_STEP})"
                );
                match self.conn.execute(&sql, []) {
                    Ok(0) => break,
                    Ok(_) => return Ok(()),
                    Err(e) if is_damage(&e) => {}
                    Err(e) => return Err(e),
                }
            }
        }
        self.blank_index_rows()?;

        type Way = fn(&Connection) -> rusqlite::Result<()>;
        let ways: [Way; 2] = [reset_index, replace_index];
        for way in ways.iter().take(if state == INDEX_DAMAGED { 2 } else { 0 }) {
            let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
            // The highest id ever used, read without the table of the clips.
            let last = "SELECT COALESCE(MAX(seq), 0) + 1 FROM sqlite_sequence WHERE name = 'clips'";
            let done = way(&tx)
                .and_then(|()| tx.query_row(last, [], |r| r.get(0)))
                .and_then(|from| set_meta(&tx, REINDEX_KEY, from))
                .and_then(|()| tx.execute("DELETE FROM meta WHERE key = ?1", [GAPS_KEY]))
                .and_then(|_| tx.commit());
            match done {
                Err(e) if may_be_the_index(&e) => {}
                done => return done,
            }
        }
        set_meta(&self.conn, REINDEX_KEY, INDEX_GIVEN_UP)
    }

    // Overwrites the rows that could not be removed where they are. They lie
    // beside a damaged page, less than one step's worth on either side of it.
    // shortcut: rows between two damaged pages stay as they are, and so does
    // what is on a damaged page. Those are trigrams, never a whole text.
    fn blank_index_rows(&self) -> rusqlite::Result<()> {
        for order in ["ASC", "DESC"] {
            for nth in 0..=EMPTIED_PER_STEP {
                let sql = format!(
                    "UPDATE clip_text_data SET block = zeroblob(length(block)) WHERE id =
                     (SELECT id FROM clip_text_data WHERE id > 10
                      ORDER BY id {order} LIMIT 1 OFFSET ?1)"
                );
                match self.conn.execute(&sql, [nth]) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(e) if is_damage(&e) => break,
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }

    // Fills an emptied index from the stored text, newest clips first, a little
    // in each step.
    fn refill_index(&self, from: i64) -> rusqlite::Result<()> {
        // Each step adds a segment, so they are merged before there are many.
        if self.merge(MERGE_PAGES)? {
            return Ok(());
        }
        // The clips are read before the transaction starts. Once a read has met
        // damage, SQLite refuses every write in the same transaction.
        let version = self.data_version()?;
        let started = Instant::now();
        let mut texts = Vec::new();
        let mut bytes = 0;
        let mut from = from;
        let mut left_out = false;
        while from > INDEX_FILLED && bytes < REFILL_BYTES && started.elapsed() < STEP_TIME {
            let next = self
                .conn
                // With `id < from` the search starts on the page of `from`, and
                // fails for the last clip before a damaged page.
                .prepare_cached("SELECT MAX(id) FROM clips WHERE id <= ?1")?
                .query_row([from - 1], |r| r.get::<_, Option<i64>>(0));
            from = match next {
                // Every id on a damaged page fails. No list shows those clips.
                Err(e) if is_damage(&e) => {
                    from -= 1;
                    left_out = true;
                    continue;
                }
                next => next?.unwrap_or(INDEX_FILLED),
            };
            if from == INDEX_FILLED {
                break;
            }
            match self.text_heads(from) {
                Ok(text) => {
                    bytes += text.iter().map(|f| f.data.len()).sum::<usize>();
                    texts.push((from, text));
                }
                Err(_) => left_out = true,
            }
        }

        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        if self.data_version()? != version {
            // Another connection has changed something. Read it again.
            return Ok(());
        }
        let started = Instant::now();
        for (i, (id, text)) in texts.iter().enumerate() {
            if i > 0 && started.elapsed() >= STEP_TIME {
                from = id + 1;
                break;
            }
            index_text(&tx, *id, text)?;
        }
        if left_out {
            set_meta(&tx, GAPS_KEY, 1)?;
        }
        set_meta(&tx, REINDEX_KEY, from)?;
        tx.commit()
    }

    // Changes whenever another connection has written something.
    fn data_version(&self) -> rusqlite::Result<i64> {
        self.conn.query_row("PRAGMA data_version", [], |r| r.get(0))
    }

    fn text_heads(&self, id: i64) -> rusqlite::Result<Vec<Format>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, name FROM formats
             WHERE clip_id = ?1 AND name IN ('text/plain', 'text/uri-list')",
        )?;
        let mut rows = stmt.query([id])?;
        let mut heads = Vec::new();
        while let Some(r) = rows.next()? {
            let mut data = Vec::new();
            self.read_head(r.get(0)?, &mut data)?;
            heads.push(Format {
                name: r.get(1)?,
                data,
            });
        }
        Ok(heads)
    }

    // A delete only marks the clip in the index. FTS5 keeps those marks beside
    // the segment that holds the text and drops both once the segment has been
    // merged into another.
    fn index_has_deleted_text(&self) -> rusqlite::Result<bool> {
        self.conn
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM clip_text_data WHERE id >= ?1)")?
            .query_row([FIRST_TOMBSTONE_ROWID], |r| r.get(0))
    }

    fn merge_index(&self, pending: i64) -> rusqlite::Result<()> {
        // A negative count starts a rewrite of the whole index. Only do that
        // when no merge is under way, or every `add` would start it again.
        if self.merge(MERGE_PAGES)? {
            return Ok(());
        }
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        if meta(&tx, SCRUB_KEY)? != Some(pending) {
            return Ok(());
        }
        if meta(&tx, REWRITTEN_KEY)? == Some(pending) {
            // Nothing was deleted since the last rewrite, and still there are
            // marks of deleted rows. No rewrite will ever drop those.
            mark_index_damaged(&tx)?;
            return tx.commit();
        }
        set_meta(&tx, REWRITTEN_KEY, pending)?;
        // FTS5 goes on with a merge only if it has at least this many segments,
        // and says that there is nothing to merge otherwise.
        set_fewest_to_merge(&tx, 2)?;
        add_passing_segment(&tx)?;
        // Not after the commit: ending between the two would look like a
        // rewrite that is over and has dropped nothing.
        self.merge(-MERGE_PAGES)?;
        tx.commit()
    }

    // Returns whether there was a rewrite to end.
    fn end_rewrite(&self) -> rusqlite::Result<bool> {
        if meta(&self.conn, REWRITTEN_KEY)?.is_none() {
            return Ok(false);
        }
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        set_fewest_to_merge(&tx, FEWEST_TO_MERGE)?;
        tx.execute("DELETE FROM meta WHERE key = ?1", [REWRITTEN_KEY])?;
        tx.commit()?;
        Ok(true)
    }

    // Returns whether there was anything to merge.
    fn merge(&self, pages: i32) -> rusqlite::Result<bool> {
        let before = self.conn.total_changes();
        self.conn
            .prepare_cached("INSERT INTO clip_text (clip_text, rank) VALUES ('merge', ?1)")?
            .execute([pages])?;
        // FTS5 documents one change as "found nothing to merge".
        Ok(self.conn.total_changes() - before > 1)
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

    fn release_pages(&self, pages: u32) -> Result<(), Error> {
        if pages == 0 || meta(&self.conn, STUCK_KEY)?.is_some() {
            return Ok(());
        }
        // Damage undoes the whole statement, so go up to it in smaller ones.
        let mut pages = pages;
        while pages > 0 {
            match self.vacuum(pages) {
                Err(e) if is_damage(&e) => pages /= 2,
                done => return Ok(done?),
            }
        }
        Ok(set_meta(&self.conn, STUCK_KEY, 0)?)
    }

    // Must not be called with zero, which would free everything at once.
    fn vacuum(&self, pages: u32) -> rusqlite::Result<()> {
        // The pragma frees one page each time a row is read from it.
        let mut stmt = self
            .conn
            .prepare(&format!("PRAGMA incremental_vacuum({pages})"))?;
        let mut rows = stmt.query([])?;
        while rows.next()?.is_some() {}
        Ok(())
    }

    // Overwrites the free pages where they are, by using them all for rows of
    // zeros and removing those again. Returns whether there was anything to do.
    fn blank_free_pages(&self, pages: u32, all_used: bool) -> Result<bool, Error> {
        if pages == 0 {
            return Ok(true);
        }
        if all_used {
            // Pages are zeroed as they become free only when this is on, and
            // the last page of a row still has old text behind the zeros.
            self.conn.pragma_update(None, "secure_delete", true)?;
            let removed = self.conn.execute(
                "DELETE FROM meta WHERE key =
                 (SELECT key FROM meta WHERE key BETWEEN 'blank' AND 'blank~' LIMIT 1)",
                [],
            );
            self.conn.pragma_update(None, "secure_delete", "FAST")?;
            return Ok(removed? > 0);
        }
        let pages = self.free_pages()?.min(pages);
        if pages > 0 {
            // A page of a long value holds 4092 bytes of it.
            self.conn.execute(
                "INSERT INTO meta (key, value)
                 VALUES ('blank' || hex(randomblob(8)), zeroblob(?1 * 4092))",
                [pages],
            )?;
        } else {
            self.conn.execute(
                "INSERT OR REPLACE INTO meta (key, value)
                 SELECT ?1, value FROM meta WHERE key = ?2",
                [STUCK_KEY, SCRUB_KEY],
            )?;
        }
        Ok(true)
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

    fn setup(conn: Connection) -> Result<Store, Error> {
        // First, because it is all that can be read of a layout with something
        // in it that this SQLite does not know. The rest would call it damage.
        schema_version(&conn)?;
        // Has to come before anything is written; it cannot be changed later.
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // On macOS a plain fsync leaves the data in the cache of the drive, and
        // a power cut could then damage the file. Does nothing elsewhere.
        conn.pragma_update(None, "checkpoint_fullfsync", true)?;
        conn.pragma_update(None, "journal_size_limit", WAL_LIMIT_BYTES)?;
        // Zeroes what is deleted inside a page, but not pages that become free,
        // or deleting a large image would write it out once more. `compact`
        // gives those back to the file system.
        conn.pragma_update(None, "secure_delete", "FAST")?;
        conn.pragma_update(None, "cache_size", -256)?;
        conn.pragma_update(None, "mmap_size", 0)?;
        conn.pragma_update(None, "foreign_keys", true)?;
        migrate(&conn)?;
        Ok(Store {
            conn,
            max_clip_bytes: DEFAULT_MAX_CLIP_BYTES,
            search_budget: crate::search::DEFAULT_SEARCH_BUDGET,
        })
    }
}

// SQLite's own busy timeout sleeps up to 100 ms between tries, which can miss
// the pauses between the steps of `compact` many times in a row.
fn wait_for_lock(tries: i32) -> bool {
    std::thread::sleep(LOCK_POLL);
    tries < LOCK_POLLS
}

fn schema_version(conn: &Connection) -> Result<usize, Error> {
    let supported = MIGRATIONS.len() as i64;
    let found: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if found > supported {
        return Err(Error::NewerSchema { found, supported });
    }
    Ok(found as usize)
}

fn migrate(conn: &Connection) -> Result<(), Error> {
    while schema_version(conn)? < MIGRATIONS.len() {
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        // Another process may have done it while this one waited for the lock.
        let found = schema_version(&tx)?;
        if let Some(sql) = MIGRATIONS.get(found) {
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", found as i64 + 1)?;
        }
        tx.commit()?;
    }
    Ok(())
}

fn add_in(
    conn: &Connection,
    c: &Capture,
    hash: &[u8],
    kind: Kind,
    preview: &str,
    size: i64,
) -> rusqlite::Result<Added> {
    let existing: Option<i64> = conn
        .prepare_cached("SELECT id FROM clips WHERE hash = ?1")?
        .query_row([hash], |r| r.get(0))
        .optional()?;
    let seq = next_seq(conn)?;
    let (id, moved) = match existing {
        Some(id) => {
            conn.prepare_cached(
                "UPDATE clips SET seq = ?2, used_at = ?3, preview = ?4, source_app = ?5, size = ?6
                 WHERE id = ?1",
            )?
            .execute(params![id, seq, c.at, preview, c.source_app, size])?;
            conn.prepare_cached("DELETE FROM formats WHERE clip_id = ?1")?
                .execute([id])?;
            (id, true)
        }
        None => {
            conn.prepare_cached(
                "INSERT INTO clips (seq, hash, kind, preview, source_app, created_at, used_at, size)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7)",
            )?
            .execute(params![seq, hash, kind as u8, preview, c.source_app, c.at, size])?;
            (conn.last_insert_rowid(), false)
        }
    };
    // The first format of a name wins, matching how kind detection looks them up.
    let mut insert = conn.prepare_cached(
        "INSERT OR IGNORE INTO formats (clip_id, name, data) VALUES (?1, ?2, ?3)",
    )?;
    for f in &c.formats {
        insert.execute(params![id, f.name, f.data])?;
    }
    // Only the image or the uri list of these goes into the hash, so the text
    // beside it can differ between copies.
    if !moved || matches!(kind, Kind::Files | Kind::Image) {
        index_text(conn, id, &c.formats)?;
    }
    let id = ClipId(id);
    Ok(if moved {
        Added::Moved(id)
    } else {
        Added::New(id)
    })
}

pub(crate) fn delete_in(conn: &Connection, ids: &[ClipId]) -> rusqlite::Result<usize> {
    let mut stmt = conn.prepare_cached("DELETE FROM clips WHERE id = ?1")?;
    // With a damaged index even preparing this can fail.
    let mut unindex = if index_works(conn)? {
        Some(conn.prepare_cached("DELETE FROM clip_text WHERE rowid = ?1")?)
    } else {
        None
    };
    let mut removed = 0;
    for id in ids {
        removed += stmt.execute([id.0])?;
        if let Some(unindex) = &mut unindex {
            unindex.execute([id.0])?;
        }
    }
    if removed > 0 {
        count_deleted(conn, removed)?;
    }
    Ok(removed)
}

// Rewriting an index of one segment puts it one level higher each time, and
// FTS5 calls an index of more than 2,000 levels corrupt. With a second segment
// at the bottom it starts again from level 64 at most. No clip has this id, and
// the rewrite drops the row.
fn add_passing_segment(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute("INSERT INTO clip_text (rowid, text) VALUES (-1, 'aaa')", [])?;
    conn.execute("DELETE FROM clip_text WHERE rowid = -1", [])?;
    Ok(())
}

fn set_fewest_to_merge(conn: &Connection, segments: i32) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO clip_text (clip_text, rank) VALUES ('usermerge', ?1)",
        [segments],
    )?;
    Ok(())
}

// Enough when the pages of the index can all be read.
fn reset_index(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO clip_text (clip_text) VALUES ('delete-all')",
        [],
    )?;
    Ok(())
}

// A table with a damaged page can be neither emptied nor dropped, only renamed.
// So the tables of the index get other names and stay in the file, and new ones
// take their place. FTS5 sets up a new index in its first two rows and in its
// settings, which are copied from a fresh one.
fn replace_index(conn: &Connection) -> rusqlite::Result<()> {
    let earlier: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE name LIKE 'bad%_clip_text_data'",
        [],
        |r| r.get(0),
    )?;
    for part in ["data", "idx", "docsize", "config"] {
        let layout: String = conn.query_row(
            "SELECT sql FROM sqlite_schema WHERE name = 'clip_text_' || ?1",
            [part],
            |r| r.get(0),
        )?;
        conn.execute_batch(&format!(
            "ALTER TABLE clip_text_{part} RENAME TO bad{earlier}_clip_text_{part}; {layout};"
        ))?;
    }
    conn.execute_batch(
        "CREATE VIRTUAL TABLE temp.fresh USING fts5(
             text, content='', contentless_delete=1, tokenize='trigram'
         );
         INSERT INTO temp.fresh (fresh, rank) VALUES ('automerge', 0);
         INSERT INTO clip_text_data SELECT * FROM temp.fresh_data;
         INSERT INTO clip_text_config SELECT * FROM temp.fresh_config;
         DROP TABLE temp.fresh;",
    )
}

fn index_works(conn: &Connection) -> rusqlite::Result<bool> {
    Ok(meta(conn, REINDEX_KEY)?.is_none_or(|state| state < INDEX_GIVEN_UP))
}

fn mark_index_damaged(conn: &Connection) -> rusqlite::Result<()> {
    count_deleted(conn, 1)?;
    let again = meta(conn, REINDEX_KEY)?.is_some();
    let state = if again {
        INDEX_DAMAGED_AGAIN
    } else {
        INDEX_DAMAGED
    };
    set_meta(conn, REINDEX_KEY, state)
}

// Whether damage in the search index can be the cause of an error. FTS5 reports
// some of it as a failed constraint in its own tables or as a plain SQL error.
pub(crate) fn may_be_the_index(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqlInputError { .. })
        || matches!(
            e.sqlite_error_code(),
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::ConstraintViolation | ErrorCode::Unknown)
        )
}

// Tells `compact` that there is something to clean up.
fn count_deleted(conn: &Connection, clips: usize) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = value + excluded.value",
        params![SCRUB_KEY, clips as i64],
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

fn index_text(conn: &Connection, id: i64, formats: &[Format]) -> rusqlite::Result<()> {
    if !index_works(conn)? {
        return Ok(());
    }
    let replaced = conn
        .prepare_cached("DELETE FROM clip_text WHERE rowid = ?1")?
        .execute([id])?;
    if replaced > 0 {
        // A clean-up that is under way has one more mark to drop. This does not
        // start one, since nobody has deleted anything.
        conn.execute(
            "UPDATE meta SET value = value + 1 WHERE key = ?1",
            [SCRUB_KEY],
        )?;
    }
    let mut text = String::new();
    for name in ["text/plain", "text/uri-list"] {
        let Some(f) = formats.iter().find(|f| f.name == name) else {
            continue;
        };
        if !text.is_empty() {
            text.push('\n');
        }
        let room = INDEXED_TEXT_BYTES.saturating_sub(text.len());
        text.push_str(&String::from_utf8_lossy(&f.data[..f.data.len().min(room)]));
    }
    if text.trim().is_empty() {
        return Ok(());
    }
    conn.prepare_cached("INSERT INTO clip_text (rowid, text) VALUES (?1, ?2)")?
        .execute(params![id, shorten_gaps(&text)])?;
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
    conn.prepare_cached("SELECT COALESCE(MAX(seq), 0) + 1 FROM clips")?
        .query_row([], |r| r.get(0))
}

pub(crate) fn is_damage(e: &rusqlite::Error) -> bool {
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
    let read = (&file)
        .take(PLAIN_START.len() as u64)
        .read_to_end(&mut start);
    // Closing any handle of a file drops every lock this process has on it, and
    // a store may be open on it. That costs one open file for each `open`.
    #[cfg(unix)]
    std::mem::forget(file);
    read?;
    Ok(start.is_empty() || start == PLAIN_START)
}

fn set_aside(path: &Path, why: &str) -> Result<PathBuf, Error> {
    let kept = free_name(path, why);
    move_history(path, &kept, &ENDINGS)?;
    Ok(kept)
}

// What belongs to a history has to stay when the history itself is missing or
// empty, for example after a crash in the middle of `move_history`. SQLite would
// delete the log, and the key would be taken for one of the new history.
fn keep_leftovers(path: &Path) -> std::io::Result<()> {
    if ENDINGS[1..].iter().all(|e| !with_ending(path, e).exists()) {
        return Ok(());
    }
    let left = match std::fs::metadata(path) {
        Ok(file) if file.len() > 0 => return Ok(()),
        // Another process may be creating the history. It has a journal then.
        Ok(_) => &ENDINGS[1..4],
        Err(e) if e.kind() == ErrorKind::NotFound => &ENDINGS[1..],
        Err(e) => return Err(e),
    };
    move_history(path, &free_name(path, "left"), left)
}

fn free_name(path: &Path, why: &str) -> PathBuf {
    let mut ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    loop {
        let name = with_ending(path, &format!(".{why}-{ms}"));
        if ENDINGS.iter().all(|e| !with_ending(&name, e).exists()) {
            return name;
        }
        ms += 1;
    }
}

// The files beside the history go with it. The new database would throw away or
// replay a log that belongs to the old one, and without its key file an encrypted
// history is lost.
fn move_history(from: &Path, to: &Path, endings: &[&str]) -> std::io::Result<()> {
    let mut moved = Vec::new();
    for ending in endings {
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

        assert!(move_history(&from, &to, &ENDINGS).is_err());
        for ending in ["", "-wal", ".key"] {
            let there = std::fs::read_to_string(with_ending(&from, ending));
            assert_eq!(there.unwrap(), ending);
        }
        assert!(!to.exists() && !with_ending(&to, "-wal").exists());
    }

    #[test]
    fn copying_the_log_empties_the_cache_of_the_drive() {
        let store = Store::in_memory().unwrap();
        let on: i64 = store
            .conn
            .query_row("PRAGMA checkpoint_fullfsync", [], |r| r.get(0))
            .unwrap();
        assert_eq!(on, 1);
    }

    #[test]
    fn two_starts_at_once_make_one_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let first = Connection::open(&path).unwrap();
        first
            .execute_batch("PRAGMA auto_vacuum = INCREMENTAL; PRAGMA journal_mode = WAL;")
            .unwrap();
        // The first start is in the middle of making the tables.
        first.execute_batch("BEGIN IMMEDIATE").unwrap();
        first.execute_batch(MIGRATIONS[0]).unwrap();
        first.pragma_update(None, "user_version", 1).unwrap();
        let second = thread::spawn(move || {
            let mut conn = Connection::open(&path).unwrap();
            conn.busy_handler(Some(wait_for_lock)).unwrap();
            migrate(&conn)
        });
        thread::sleep(Duration::from_millis(200));
        first.execute_batch("COMMIT").unwrap();
        let second = second.join().unwrap();
        assert!(second.is_ok(), "{second:?}");
    }

    fn numbered(i: i64) -> Capture {
        let word = i.wrapping_mul(0x9e37_79b9_7f4a_7c15_u64 as i64);
        let text = format!("filler {i} {}", format!("{word:x} ").repeat(20));
        Capture {
            formats: vec![Format {
                name: "text/plain".into(),
                data: text.into(),
            }],
            source_app: None,
            at: i,
        }
    }

    // Clip 1 was deleted and cleaned up, so the index is one large segment.
    fn store_with_one_segment(path: &Path) -> Store {
        let mut store = Store::open(path).unwrap().store;
        for i in 1..=600 {
            store.add(&numbered(i)).unwrap();
        }
        store.delete(&[ClipId(1)]).unwrap();
        clean_up_without_a_rebuild(&mut store);
        store
    }

    fn clean_up_without_a_rebuild(store: &mut Store) {
        for _ in 0..5000 {
            let done = store.compact(200).unwrap() == CleanUp::Done;
            let state = meta(&store.conn, REINDEX_KEY).unwrap();
            assert!(state.is_none_or(|s| s == INDEX_FILLED), "taken for damaged");
            if done {
                return;
            }
        }
        panic!("the clean-up never ends");
    }

    // Copies the history at every commit of a clean-up, as a crash would leave
    // it, and goes on from each copy.
    fn crash_at_every_commit(path: &Path, mut store: Store) {
        let copies = tempfile::tempdir().unwrap();
        let (from, to) = (path.to_owned(), copies.path().to_owned());
        let mut commits = 0;
        let hook = move || {
            let copy = to.join(format!("{commits}.db"));
            commits += 1;
            for ending in ["", "-wal"] {
                std::fs::copy(with_ending(&from, ending), with_ending(&copy, ending)).unwrap();
            }
            false
        };
        store.conn.commit_hook(Some(hook)).unwrap();
        clean_up_without_a_rebuild(&mut store);
        store.conn.commit_hook(None::<fn() -> bool>).unwrap();

        let mut tried = 0;
        while let copy = copies.path().join(format!("{tried}.db"))
            && copy.exists()
        {
            clean_up_without_a_rebuild(&mut Store::open(&copy).unwrap().store);
            tried += 1;
        }
        assert!(tried > 10, "{tried} commits");
    }

    #[test]
    fn a_crash_in_a_clean_up_does_not_cost_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let mut store = store_with_one_segment(&path);
        store.delete(&[ClipId(2)]).unwrap();
        crash_at_every_commit(&path, store);
    }

    #[test]
    fn a_crash_after_a_rebuild_does_not_cost_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let mut store = store_with_one_segment(&path);
        set_meta(&store.conn, REINDEX_KEY, INDEX_DAMAGED).unwrap();
        store.delete(&[ClipId(2)]).unwrap();
        while meta(&store.conn, REINDEX_KEY).unwrap() != Some(INDEX_FILLED) {
            store.compact(200).unwrap();
        }
        // Until the index is one segment. Then one more clip goes.
        store.delete(&[ClipId(500)]).unwrap();
        while store.index_has_deleted_text().unwrap() {
            store.compact(200).unwrap();
        }
        store.delete(&[ClipId(400)]).unwrap();
        crash_at_every_commit(&path, store);
    }

    #[test]
    fn a_delete_after_the_count_was_read_does_not_cost_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = store_with_one_segment(&dir.path().join("clips.db"));
        store.delete(&[ClipId(2)]).unwrap();
        let pending = meta(&store.conn, SCRUB_KEY).unwrap();
        while store.index_has_deleted_text().unwrap() {
            store.compact(200).unwrap();
        }
        assert_eq!(meta(&store.conn, REWRITTEN_KEY).unwrap(), pending);
        // Another connection can do this once a step has read the count.
        store.delete(&[ClipId(300)]).unwrap();
        store.compact_step(pending, 200).unwrap();
        clean_up_without_a_rebuild(&mut store);
    }

    #[test]
    fn a_failed_step_leaves_the_wait_for_locks_on() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        for allowed in [0, 1] {
            let mut store = Store::open(&path).unwrap().store;
            count_deleted(&store.conn, 1).unwrap();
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
}
