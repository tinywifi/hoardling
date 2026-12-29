use crate::before_update;
use crate::conn::Conn;
use crate::expire::{Picked, UNPROTECTED};
use crate::limit::retry;
use crate::lock::{self, DbKey, Found, LockError};
use crate::search::{HEAD_BYTES, one_i, read_head, searched_texts};
use crate::seen::one_space;
use crate::transfer;
use crate::undo::undo_span;
use crate::{Capture, ClipId, Format, GroupId, HotkeyTarget, Kind, Origin, Pin, QueryError};
use rusqlite::config::DbConfig;
use rusqlite::{
    Connection, ErrorCode, MAIN_DB, OpenFlags, OptionalExtension, ToSql, Transaction,
    TransactionBehavior, ffi, params,
};
use std::cell::Cell;
use std::ffi::OsStr;
use std::fmt;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

// How much of a clip's text can be found, by the index and by the scans in
// search.rs alike. The formats_long index in the schema repeats the number.
pub(crate) const INDEXED_TEXT_BYTES: usize = 256 * 1024;
const INDEXED_FORMATS: [&str; 2] = ["text/plain", "text/uri-list"];
// For `delete_content`: all that `Capture::hash` leaves out, but for the mark that keeps a clip
// off other devices.
const BESIDE_CONTENT: &str = "formats WHERE original = 0
    AND name <> (SELECT CASE kind WHEN 0 THEN 'text/plain' WHEN 1 THEN 'image/png'
        WHEN 2 THEN 'text/uri-list' ELSE formats.name END FROM clips WHERE id = formats.clip_id)
    AND name <> 'win:CanUploadToCloudClipboard' COLLATE NOCASE AND clip_id";
const DEFAULT_MAX_CLIP_BYTES: u64 = 64 * 1024 * 1024;
pub(crate) const WAL_LIMIT_BYTES: i64 = 4 * 1024 * 1024;
// Set while deleted text can be in the search index, to the number of clips that
// were deleted since the last clean-up of the index was done.
const SCRUB_KEY: &str = "scrub";
// Set while something that was replaced or deleted can be on free pages or in the
// log. Counts up, so that a clean-up sees what has come since it began.
const REPLACED_KEY: &str = "replaced";
// How many texts were taken out of the search index since the last merge of all
// of it began, mostly of clips that moved. Their marks slow every search down.
const MARKS_KEY: &str = "marks";
// Where a search index that is made again is on its way back. It is out of use
// while it is being emptied. While it is being filled it is used, and this is
// the lowest `seq` that is back in it, or INDEX_FILLED once all are.
const REINDEX_KEY: &str = "reindex";
// Found damaged, or hardly any of the clips in it are left.
const INDEX_DAMAGED: i64 = i64::MAX;
// Damaged again before the clean-up was done. One rebuild has to do, or the
// clean-up might never end, so it is emptied and then out of use for good.
const INDEX_DAMAGED_AGAIN: i64 = i64::MAX - 1;
const INDEX_GIVEN_UP: i64 = i64::MAX - 2;
// No clip has this `seq`. A rescued one can have any other below zero.
const INDEX_FILLED: i64 = i64::MIN;
// The value of SCRUB_KEY for which the whole index was last rewritten.
const REWRITTEN_KEY: &str = "rewritten";
// Set when the index was filled again without clips that could not be read.
const GAPS_KEY: &str = "gaps";
// Set for good when damage keeps `compact` from doing all of its work, or a clip
// from being saved, changed or removed.
const DAMAGED_KEY: &str = "damaged";
// The file name of the history that `Rescue` still has to copy from.
const RECOVERED_KEY: &str = "recovered";
// The ids of the clips that `note_private` got, with blanks between them.
pub(crate) const PRIVATE_KEY: &str = "private";
const FREE_PAGES_PER_DELETE: u32 = 256;
const LARGE_CLIP_BYTES: i64 = 1024 * 1024;
// How long a step that goes clip by clip holds the write lock before it stops.
pub(crate) const STEP_TIME: Duration = Duration::from_millis(5);
// Whichever commit takes the log past its limit copies it into the database, and
// waits for the drive. `copy_log` does that on another connection, so for `add`
// the limit only keeps the log from growing without end: 16 MB. It is lower
// during a step in the background.
const LOG_PAGES: u32 = 4096;
const LOG_PAGES_IN_STEPS: u32 = 256;
const LOCK_POLL: Duration = Duration::from_millis(2);
const LOCK_WAIT: Duration = Duration::from_secs(2);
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
// Text that is read for one step of filling the index again. A step makes one
// segment, and the larger they are, and the more are merged at once, the less often
// a clip is written again. With smaller numbers it took twice as long.
const REFILL_BYTES: usize = 128 * 1024;
const REFILL_MERGE_PAGES: i32 = 64;
// FTS5 would merge 16 of them within one commit.
const REFILL_FEWEST_TO_MERGE: i32 = 12;
// With this many marks, and at least one for so many clips, all of the index is
// merged when the app is idle.
const MARKS_TO_MERGE: i64 = 500;
const CLIPS_PER_MARK: i64 = 20;
const MERGE_PAGES_PER_ADD: i32 = 32;
// `compact` does most of it then, so an `add` need not take as long.
const MERGE_PAGES_PER_ADD_IN_CLEAN_UP: i32 = 16;
// In an FTS5 data table the rowids from here on hold the marks of deleted rows.
// This is part of its file format: segment ids from 1 << 16 up, shifted by 37.
const FIRST_TOMBSTONE_ROWID: i64 = 1 << 53;

// One entry per schema version. Databases made with version 1 are in use, so an
// entry is never edited; changes go in a new one.
//
// Since version 3 the rowid of a clip in clip_text is its `seq`, so that the index
// gives its hits in the order of the list. Whatever changes a `seq` has to call
// `unindex` for the old one and `index_clip` afterwards, in the same transaction.
pub(crate) const MIGRATIONS: &[&str] = &[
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
    ALTER TABLE clips ADD COLUMN received_from TEXT;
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
    // The clips stay as they are. The numbers are INDEX_DAMAGED, with which
    // `compact` makes the index again in small steps, and INDEX_GIVEN_UP.
    "CREATE INDEX clips_used ON clips(used_at, seq) WHERE deleted_at IS NULL;
    CREATE TABLE apps (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL
    ) WITHOUT ROWID;
    INSERT INTO meta (key, value)
        SELECT 'reindex', 9223372036854775807 WHERE EXISTS (SELECT 1 FROM clips)
        ON CONFLICT (key) DO UPDATE SET value = excluded.value
        WHERE value < 9223372036854775805;
    INSERT INTO meta (key, value)
        SELECT 'scrub', 1 WHERE EXISTS (SELECT 1 FROM clips)
        ON CONFLICT (key) DO UPDATE SET value = value + 1;",
];

const PLAIN_START: &[u8] = b"SQLite format 3\0";
// The milliseconds since 1970 have so many digits since the year 2001. In a name an
// earlier time gets zeros in front.
const TIME_DIGITS: usize = 13;
// The files of one history, in the order in which they are renamed.
pub(crate) const ENDINGS: [&str; 5] = ["", "-wal", "-shm", ".key", "-journal"];
// What the name of a readable copy has behind that of the history it went along with.
pub(crate) const READABLE: &str = ".readable";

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
    /// No history that was set aside has a name like that. Nothing was deleted.
    NotSetAside,
    /// There is a key file or an encrypted history, and none was opened. The key
    /// comes from `unlock` or `unlock_with_login` in [`lock`](crate::lock), and
    /// then [`Store::open_with`] is next. If `login_blob` says that the key file is
    /// missing or damaged, do not ask for a password: there may never have been one.
    NeedsPassword {
        /// `KeyOnly` if the history is gone, or its beginning is. A backup can be
        /// put in its place then, or `open_with` starts a new one.
        found: Found,
        /// With `KeyOnly`, where the damaged history is now, if there was one, or
        /// the last copy from before an update.
        recovered_from: Option<PathBuf>,
        /// A readable copy of the history. It goes once the history was opened with
        /// its key, because until then it can be the last one that anybody can
        /// read. The person has to be told, above all before they give up this
        /// history.
        plain_copy: Option<PathBuf>,
    },
    /// Anybody can read this history, although there is a key file beside it: it is
    /// a backup that was put back, or a change was cut short. It was not opened, so
    /// that nothing is recorded in it before the person has decided. Next is
    /// [`encrypt`](crate::lock::encrypt) and then [`Store::open_with`], or
    /// [`stay_readable`](crate::lock::stay_readable) and then [`Store::open`].
    NotEncrypted {
        /// The damaged history that was set aside last, if there is one. When a history
        /// has lost its beginning, an old readable copy takes its place, and the newer
        /// clips are only in the damaged one. The person has to be told now, because
        /// nothing names it after this decision.
        recovered_from: Option<PathBuf>,
    },
    /// What went wrong with the key or the encryption, or while a history was
    /// opened. Only `Damaged` and `KeyDoesNotFit` say something about the history
    /// itself, so only then offer to start a new one. Nothing was changed, with one
    /// exception: on Windows, `Busy` can come after a lost or damaged history has
    /// moved, because another program holds its log. The next try goes on from
    /// there.
    Lock(LockError),
    /// The backup, or the other history to read from, is encrypted, and no password
    /// was given.
    OtherNeedsPassword,
    /// The history is encrypted and the backup is not.
    BackupNotEncrypted,
    /// The file holds something that Hoardling does not put into a history.
    NotOurs,
    /// The history that was meant to be closed is still open, or the one to read
    /// from is the open one itself.
    StillOpen,
    /// The newest clips of a history are still in a log beside its file.
    NotClosed,
    /// The caller of [`restore_while`](crate::restore_while) has said no.
    Cancelled,
    /// A backup would hold deleted clips, see [`Store::holds_deleted_text`].
    HoldsDeletedText,
    /// An update has to change the layout of the file, and the copy that is made
    /// before that failed, for example on a full disk. Nothing was changed, so an
    /// older Hoardling still opens the history, and this one tries again.
    NotCopied(std::io::Error),
}

impl Error {
    /// Whether a later try can work, because another program had the file locked or open for
    /// itself. A disk that fails looks the same for a while.
    pub fn may_pass(&self) -> bool {
        use ErrorCode::{CannotOpen, DatabaseBusy, ReadOnly, SystemIoFailure};
        match self {
            // `open` looks at the file itself before SQLite does. While a restore or a
            // change of the encryption is running, it does nothing.
            Error::Io(_) => true,
            Error::Lock(LockError::Io(_) | LockError::Busy | LockError::InUse) => true,
            Error::Db(e) | Error::Lock(LockError::Db(e)) => matches!(
                e.sqlite_error_code(),
                Some(CannotOpen | DatabaseBusy | ReadOnly | SystemIoFailure)
            ),
            _ => false,
        }
    }

    /// Whether another program is writing to the file. Unlike the rest of `may_pass` that never
    /// lasts for long.
    pub fn is_locked(&self) -> bool {
        match self {
            Error::Db(e) => is_locked(e),
            // The history had to be opened again.
            Error::Lock(e) => matches!(e, LockError::Busy),
            _ => false,
        }
    }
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
            Error::NotPlain => {
                f.write_str("the history was changed by something else, and was left alone")
            }
            Error::NotSetAside => write!(f, "that is not a history that was set aside"),
            Error::NeedsPassword { .. } => write!(f, "the history needs its password"),
            Error::NotEncrypted { .. } => write!(f, "the history is not encrypted any more"),
            Error::Lock(e) => write!(f, "{e}"),
            Error::OtherNeedsPassword => write!(f, "that history needs its password"),
            Error::BackupNotEncrypted => {
                write!(f, "the history is encrypted and the backup is not")
            }
            Error::NotOurs => write!(f, "the file holds something that is not from Hoardling"),
            Error::StillOpen => write!(f, "that history is still open"),
            Error::NotClosed => write!(f, "the newest clips are still in a log beside that file"),
            Error::Cancelled => write!(f, "it was cancelled"),
            Error::HoldsDeletedText => {
                write!(
                    f,
                    "deleted clips have not been cleared out of the history yet"
                )
            }
            Error::NotCopied(e) => write!(
                f,
                "the history was not updated, because the copy that is made before that failed: {e}"
            ),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Db(e) => Some(e),
            Error::Io(e) | Error::NotCopied(e) => Some(e),
            Error::Query(e) => Some(e),
            Error::Lock(e) => Some(e),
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

impl From<LockError> for Error {
    fn from(e: LockError) -> Self {
        Error::Lock(e)
    }
}

/// A full disk is `StorageFull`, whoever has noticed it.
impl From<Error> for std::io::Error {
    fn from(e: Error) -> Self {
        match e {
            Error::Io(e) | Error::Lock(LockError::Io(e)) => e,
            Error::Db(e) if e.sqlite_error_code() == Some(ErrorCode::DiskFull) => {
                Self::new(ErrorKind::StorageFull, e)
            }
            Error::Lock(e @ LockError::DriveFull) => Self::new(ErrorKind::StorageFull, e),
            e => Self::other(e),
        }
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
    /// Placeholders in the text are filled in when pasting.
    pub template: bool,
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
    /// Which computer sent the clip, as given to `add_received`. None if it was
    /// copied on this one.
    pub received_from: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Added {
    New(ClipId),
    Moved(ClipId),
    /// The clip was deleted and is there again.
    Restored(ClipId),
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
    /// All is done that can be done, but this file will never be in order again.
    /// See [`Store::is_damaged`].
    Damaged,
}

pub struct Opened {
    pub store: Store,
    pub recovered_from: Option<PathBuf>,
    /// A readable copy of an encrypted history that could not be deleted, or that was
    /// set aside with a history, see [`plain_copy`](crate::lock::plain_copy). The
    /// person has to be told. The next opening tries again to delete the first kind.
    pub plain_copy: Option<PathBuf>,
    /// There was no history, or only a damaged one, so this one is new and empty.
    pub created: bool,
    /// The copy from before an update that has just changed the layout of the
    /// history. [`Rescue`](crate::Rescue) and [`Store::delete_set_aside`] take it.
    /// It goes after 7 days or after the next such update, once [`Store::check`] has
    /// found no damage, and at once with [`Store::forget_deleted`], but not while a
    /// history that was set aside later lies beside it or a `Rescue` from it is not
    /// done. Warn the person if a `Rescue` from it ends with an `unreadable` that is
    /// not 0, because the copy goes all the same.
    pub saved_before_update: Option<PathBuf>,
}

/// What became of [`Store::encrypt`] or [`Store::decrypt`].
#[must_use]
pub struct Changed {
    /// Why the change was not made. The history is as it was then.
    pub refused: Option<LockError>,
    /// Why the history is not open again, whether the change was made or not. Keep
    /// the store then: its key can be the only one left. [`Store::open_again`] tries
    /// it once more. Nothing can be saved until that works.
    pub closed: Option<Error>,
    /// See [`Opened::plain_copy`].
    pub plain_copy: Option<PathBuf>,
}

pub struct Store {
    pub(crate) conn: Conn,
    pub(crate) max_clip_bytes: u64,
    max_total_bytes: Option<u64>,
    pub(crate) search_budget: Duration,
    // The last delete that `end_undo` gave up.
    pub(crate) undo_ended: i64,
    pub(crate) picked: Option<Picked>,
    pub(crate) cleared: bool,
}

pub(crate) const ROW_COLUMNS: &str = "c.id, c.seq, c.kind, c.preview, c.source_app, c.used_at, c.size, c.keep, c.group_id, c.pin, c.title, c.hotkey, c.template";
pub(crate) const ROW_WIDTH: usize = 13;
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
        template: r.get(12)?,
    })
}

pub(crate) fn format_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<Format> {
    Ok(Format {
        name: r.get(0)?,
        data: r.get(1)?,
    })
}

pub(crate) fn kind_from(n: i64) -> Kind {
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
    /// missing or empty and a log is still there, that is renamed to
    /// `<name>.left-<ms>` with its ending and never used. A file that does not
    /// start like a plain SQLite file is not touched, and neither is anything beside
    /// it. Without a key file, and if it does not look encrypted either, that is
    /// [`Error::NotPlain`], and [`Store::set_aside`] is there for a person who wants
    /// to start with an empty history.
    ///
    /// `recovered_from` is a history that was set aside and may still hold clips
    /// that are not in this one: a damaged one, or any that a
    /// [`Rescue`](crate::Rescue) has begun to copy. If the history itself was gone,
    /// it is the last copy from before an update. It is the same at every start
    /// until a `Rescue` from it has come to its end, its files are deleted, or
    /// [`Store::forget_recovered`] was called. So go on with the `Rescue` then.
    ///
    /// Only the last one is named. It knows itself of an older one that was not
    /// copied to the end, and that one is named after it. If the last one cannot
    /// be read or its files are gone, there can be older `<name>.damaged-<ms>` and
    /// `<name>.kept-<ms>` files with clips in them that nobody names.
    ///
    /// A [`restore`](crate::restore) or a change of the encryption that was interrupted
    /// is finished or undone first. While one is running, here or in another program,
    /// this waits for two seconds and is [`LockError::InUse`] then, and nothing was
    /// done. [`clean_up`](crate::lock::clean_up) says the same at once. So a start has
    /// to try again after a moment, for as long as those can take.
    ///
    /// While a store is open, this process must never read or copy the file by
    /// any other way than the store, not even to back it up. On macOS and Linux
    /// that drops the locks on it when it closes the file. Another program can
    /// then delete the log, and with it the clips that are only in there.
    ///
    /// An encrypted history, or a key file whose history is gone, gives
    /// [`Error::NeedsPassword`], and a readable one with a key file beside it
    /// [`Error::NotEncrypted`]. All that SQLite or the drive have to say comes as
    /// [`Error::Lock`], here and from the other calls that open a history.
    pub fn open(path: &Path) -> Result<Opened, Error> {
        Self::open_readable(path).map_err(by_kind)
    }

    fn open_readable(path: &Path) -> Result<Opened, Error> {
        let (found, _alone) = clean_up(path)?;
        if found != Found::Plain {
            return Err(Error::NeedsPassword {
                found,
                recovered_from: last_left(path)?.filter(|_| found == Found::KeyOnly),
                plain_copy: lock::plain_copy(path),
            });
        }
        if with_ending(path, ".key").try_exists()? {
            return Err(Error::NotEncrypted {
                recovered_from: last_damaged(path)?,
            });
        }
        if !is_plain(path)? {
            return Err(Error::NotPlain);
        }
        keep_leftovers(path)?;
        let store = match Self::open_file(path, None, true, last_left(path)?) {
            Err(Error::Db(e)) if is_damage(&e) => {
                // It may have been replaced since the first look.
                if !is_plain(path)? {
                    return Err(Error::NotPlain);
                }
                let kept = set_aside(path, "damaged")?;
                Self::open_file(path, None, true, Some(kept))?
            }
            opened => opened?,
        };
        store.opened(path)
    }

    fn opened(self, path: &Path) -> Result<Opened, Error> {
        let created = self.conn.created.get();
        // The copies whose time is over go in `check`, because nobody knows here
        // whether the history has damage. They stay longer if no check comes to its
        // end, for somebody who copies all the time.
        let _ = self.conn.run(|conn| {
            before_update::delete_leftovers(conn);
            Ok(())
        });
        if let Some(key) = self.conn.key() {
            lock::delete_copies(path, key);
            // A new history says nothing about the damage in the one that was lost, for
            // which the readable copy can be all that is left.
            if !created {
                // What cannot be deleted is for `plain_copy` to tell.
                let _ = self.conn.run(lock::delete_readable_copies);
            }
        }
        Ok(Opened {
            recovered_from: self.recovered_from()?,
            plain_copy: self.conn.key().and_then(|_| lock::plain_copy(path)),
            created,
            saved_before_update: self.conn.saved_before_update.take(),
            store: self,
        })
    }

    /// Opens an encrypted history after [`Error::NeedsPassword`]. If only its key
    /// file is left, this starts a new history that is encrypted with the same key.
    /// So it does if the history is so damaged that it cannot be opened, and
    /// `recovered_from` is then where the old one is now, with a copy of its key
    /// file. Damage that comes to light later never sets it aside.
    ///
    /// [`LockError::KeyDoesNotFit`] means that the key file belongs to another
    /// history, or that the beginning of this one is damaged, and nobody can tell
    /// which. Nothing was changed then. The person can bring back the right key
    /// file or choose [`Store::start_anew`].
    ///
    /// Looks again at what is there, so it can be called after a backup was put
    /// back. If anybody can read that one, this is [`Error::NotEncrypted`] as well.
    pub fn open_with(path: &Path, key: &DbKey) -> Result<Opened, Error> {
        Self::open_locked(path, key, false).map_err(by_kind)
    }

    /// Sets a history aside whose key does not fit, and starts a new one that is
    /// encrypted with this key. Only for when the person has chosen that after
    /// [`LockError::KeyDoesNotFit`]. If the history can be opened after all, this
    /// is the same as [`Store::open_with`], and nothing is set aside. A readable copy
    /// goes along as with [`Store::set_aside`], and `plain_copy` names it.
    ///
    /// Without a key, because the key file is missing or damaged or the password
    /// is forgotten, [`Store::set_aside`] and then [`Store::open`] start a new
    /// history. That one is readable, and the person has to be told.
    pub fn start_anew(path: &Path, key: &DbKey) -> Result<Opened, Error> {
        Self::open_locked(path, key, true).map_err(by_kind)
    }

    fn open_locked(path: &Path, key: &DbKey, give_up: bool) -> Result<Opened, Error> {
        let (found, alone) = clean_up(path)?;
        if found == Found::Plain && has_content(path) {
            // Somebody has turned the encryption off, or put a backup back.
            drop(alone);
            return Self::open_readable(path);
        }
        // Without its key file the history could not be opened after the next
        // start, so nothing may be saved in it, and nothing moved either.
        let again = || lock::unlock_with_login(path, key.bytes());
        let why = if found == Found::Encrypted {
            match Self::open_file(path, Some(again()?), false, None) {
                // The key fits then, or the first page could not have been read.
                Err(Error::Lock(LockError::Damaged)) => "damaged",
                Err(Error::Db(e)) if e.sqlite_error_code() == Some(ErrorCode::DatabaseCorrupt) => {
                    "damaged"
                }
                Err(Error::Lock(LockError::KeyDoesNotFit)) if give_up => "kept",
                store => return store?.opened(path),
            }
        } else {
            "damaged"
        };
        let key = again()?;
        let aside = match make_room(path, why)? {
            None => last_left(path)?,
            kept => kept,
        };
        Self::open_file(path, Some(key), true, aside)?.opened(path)
    }

    /// Turns the encryption on: closes the history, encrypts it and opens it again.
    /// Takes about 15 seconds for 200 MB and needs free space for a second file.
    /// If this fails, the history is open again as it was.
    pub fn encrypt(&mut self, password: &str) -> Changed {
        self.change_encryption(|path, _| lock::encrypt(path, password).map(Some))
    }

    /// Turns the encryption off, in the same way. The key file can be missing. Read
    /// `login_blob` before, and give it to `forget` only if this was not refused.
    pub fn decrypt(&mut self) -> Changed {
        self.change_encryption(|path, key| match key {
            Some(key) => lock::decrypt(path, key).map(|()| None),
            None => Err(std::io::Error::from(ErrorKind::InvalidInput).into()),
        })
    }

    fn change_encryption(
        &mut self,
        change: impl FnOnce(&Path, Option<&DbKey>) -> Result<Option<DbKey>, LockError>,
    ) -> Changed {
        let Some(path) = self.conn.path().map(Path::to_owned) else {
            return Changed {
                refused: Some(std::io::Error::from(ErrorKind::InvalidInput).into()),
                closed: None,
                plain_copy: None,
            };
        };
        self.conn.close();
        let refused = match change(&path, self.conn.key()) {
            Ok(key) => {
                self.conn.set_key(key);
                None
            }
            Err(e) => Some(e),
        };
        Changed {
            refused,
            closed: self.open_again().err(),
            plain_copy: self.conn.key().and_then(|_| lock::plain_copy(&path)),
        }
    }

    /// For after [`Changed::closed`]. Does nothing if the history is open. If
    /// another Hoardling has changed the encryption in the meantime, this gives
    /// [`Error::NeedsPassword`] or [`Error::NotEncrypted`]. Drop the store then,
    /// and go on as after [`Store::open`].
    pub fn open_again(&mut self) -> Result<(), Error> {
        let Some(path) = self.conn.path().filter(|_| !self.conn.is_open()) else {
            return Ok(());
        };
        // Not with `open`: a history that was open a moment ago is not set aside.
        let (found, _alone) = clean_up(path)?;
        let needs_password = || Error::NeedsPassword {
            found,
            recovered_from: None,
            plain_copy: lock::plain_copy(path),
        };
        // Another Hoardling can have changed the encryption since. That is no damage.
        match (found, self.conn.key()) {
            (Found::Encrypted, None) => return Err(needs_password()),
            (Found::Plain, Some(_))
                if has_content(path) && is_plain(path).map_err(LockError::from)? =>
            {
                return Err(Error::NotEncrypted {
                    recovered_from: last_damaged(path).map_err(LockError::from)?,
                });
            }
            _ => {}
        }
        let opened = self.conn.open_again().map_err(by_kind);
        let Some(key) = self.conn.key() else {
            return opened;
        };
        if opened.is_ok() {
            lock::delete_copies(path, key);
        } else if matches!(opened, Err(Error::Lock(LockError::KeyDoesNotFit)))
            && matches!(
                lock::unlock_with_login(path, key.bytes()),
                Err(LockError::WrongKey)
            )
        {
            // It was turned off and on again, and has another password now.
            return Err(needs_password());
        }
        opened
    }

    /// The key, if the history is encrypted: for `change_password`, and for
    /// `guard`, which gives it to the login.
    pub fn key(&self) -> Option<&DbKey> {
        self.conn.key()
    }

    /// These should be gone and could not be deleted. For a [`Rescue`](crate::Rescue) that copies
    /// from this history later, see `Rescue::holds_private`.
    pub fn note_private(&self, clips: &[ClipId]) -> Result<(), Error> {
        let clips: Vec<String> = clips.iter().map(|id| id.0.to_string()).collect();
        self.write(|tx| {
            tx.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = value || ' ' || excluded.value",
                [PRIVATE_KEY, &clips.join(" ")],
            )?;
            Ok(())
        })
    }

    /// What [`Store::open`] would say in `recovered_from` now.
    pub fn recovered_from(&self) -> Result<Option<PathBuf>, Error> {
        // Damage to the notes is for `is_damaged` to say.
        let noted = past(|_| true, self.conn.run(|conn| Ok(recovered(conn)?)))?.flatten();
        let kept = noted.zip(self.conn.path());
        let kept = kept.map(|(name, history)| history.with_file_name(name));
        Ok(kept.filter(|kept| kept.exists()))
    }

    /// Ends what [`Store::open`] says in `recovered_from`, for when the person
    /// does not want the rest of that history, or [`Rescue`](crate::Rescue)
    /// cannot open it. If it was itself waiting for the rest of an older one, the
    /// next start names that one, unless this one cannot be read.
    ///
    /// The files of a history that was set aside stay. A copy from before an update
    /// goes from then on like any other, see [`Opened::saved_before_update`]. So ask
    /// [`Store::copies_before_update`] first, and tell the person that a copy exists.
    pub fn forget_recovered(&self) -> Result<(), Error> {
        let next = || {
            let name = self.conn.run(|conn| Ok(recovered(conn)?)).ok()??;
            let kept = self.conn.path()?.with_file_name(name);
            let is_encrypted = lock::is_encrypted(&kept).ok()?;
            let key = self.key().filter(|_| is_encrypted).map(DbKey::copy);
            let old = Conn::to_read(&kept, key).ok()?;
            old.run(|old| Ok(recovered(old)?)).ok()?
        };
        let next = next();
        self.write(|tx| Ok(set_recovered(tx, next.as_deref().map(Path::new))?))
    }

    /// Renames the history at `path`, together with its log and its key file, so
    /// that the next [`Store::open`] starts an empty one. Returns the new name.
    /// It also works when the history itself is gone and only those two are left.
    /// No store may be open on it. Only for when the person asked for it.
    /// [`Rescue`](crate::Rescue) then copies its clips into the new one. Open that
    /// at once if the person wants it, because [`Store::open`] knows of it only
    /// from there on.
    ///
    /// Not for after an opening that gave `InUse`, `Busy` or an error of the drive:
    /// those say nothing about the history. If a change was cut short, this puts it
    /// in order first, as every opening does, and can fail in the same way.
    ///
    /// A readable copy that a change has left goes along. It has the new name with
    /// `.readable` behind it, and can be all that anybody can still read. It may
    /// never have been finished, and [`Rescue`](crate::Rescue) gets the clips out of
    /// such a one. If there are two, the older one has a name like that of its own.
    pub fn set_aside(path: &Path) -> Result<PathBuf, Error> {
        let is_left = |ending| with_ending(path, ending).exists();
        // After a crash the history can have only its other name, and the backup of a restore
        // that was cut short would take the place that this makes free.
        let _alone = if [".old", ".new", transfer::READY].into_iter().any(is_left) {
            Some(clean_up(path)?)
        } else {
            None
        };
        Self::set_aside_alone(path)
    }

    /// [`Store::set_aside`] for a person who goes on with the same password. The key file stays in its
    /// place, and a copy of it goes along. So a start after a crash in here, or before
    /// [`Store::open_with`] has begun the new history, finds the key and asks for the password. Without
    /// it, it would begin a history that anybody can read.
    pub fn set_aside_but_key(path: &Path) -> Result<PathBuf, Error> {
        let (_, _alone) = clean_up(path)?;
        make_room(path, "kept")?.ok_or_else(|| std::io::Error::from(ErrorKind::NotFound).into())
    }

    // If a change can have left something, only while `lock::alone` holds and after
    // `lock::clean_up_alone`.
    pub(crate) fn set_aside_alone(path: &Path) -> Result<PathBuf, Error> {
        let copy = lock::readable_copy(path)?;
        let kept = free_name(path, "kept");
        let along = with_ending(&kept, READABLE);
        lock::step(16);
        // Before the history: after a crash in between, that is still in its place. The other way
        // round the copy would take the place, and be opened without a word.
        if let Some(copy) = &copy {
            rename(copy, &along)?;
        }
        lock::step(17);
        let moved = move_aside(path, &kept);
        if moved.is_err()
            && let Some(copy) = copy
        {
            let _ = rename(&along, &copy);
        }
        moved?;
        Ok(kept)
    }

    /// Deletes the files of a history that was set aside, for a person who has no
    /// more use for it: they hold every clip, also those that were deleted there.
    /// `kept` is what [`Store::set_aside`] returned, or `recovered_from`, or a path
    /// from [`Store::copies_before_update`]. Refused with [`Error::NotSetAside`]
    /// are any other name, and a link, because the history itself would stay. The
    /// name is all that tells: without its key file, nobody can see that an
    /// encrypted history is one. No [`Rescue`](crate::Rescue) may be open on it.
    ///
    /// The readable copy that has gone along goes too, after the history. It is
    /// called `kept` with `.readable` behind it, and it can be the last one that
    /// anybody can read. So look for it first, and name it in the question. If
    /// `kept` is its own name, only the copy goes.
    ///
    /// As long as this one is there, no earlier copy from before an update goes. From
    /// then on it goes like any other, see [`Opened::saved_before_update`]. So ask
    /// [`Store::copies_before_update`] first, and tell the person that a copy exists.
    ///
    /// After an error some of the files can be gone, and this can be called again.
    pub fn delete_set_aside(kept: &Path) -> Result<(), Error> {
        let copy_of = readable_copy_of(kept);
        let name = aside_name(copy_of.as_deref().unwrap_or(kept));
        // Beside `left` there never was a history.
        if name.is_none_or(|(_, why, _)| why == "left") || !is_file_or_gone(kept)? {
            return Err(Error::NotSetAside);
        }
        let along = copy_of.is_none().then(|| with_ending(kept, READABLE));
        for history in [Some(kept), along.as_deref()].into_iter().flatten() {
            for ending in ["-journal", "-shm", "-wal", "", ".key-new", ".key"] {
                #[cfg(unix)]
                if ending.is_empty() {
                    free_space(history);
                }
                remove(&with_ending(history, ending))?;
            }
        }
        Ok(())
    }

    pub fn in_memory() -> Result<Store, Error> {
        let flags = OpenFlags::empty();
        Ok(Self::on(Conn::open(None, None, flags, None, set_up)?))
    }

    // Only starts a history if it may `create` one, and then `aside` is the
    // damaged one that it takes the place of.
    pub(crate) fn open_file(
        path: &Path,
        key: Option<DbKey>,
        create: bool,
        aside: Option<PathBuf>,
    ) -> Result<Store, Error> {
        let mut flags = OpenFlags::default();
        flags.set(OpenFlags::SQLITE_OPEN_CREATE, create);
        Ok(Self::on(Conn::open(Some(path), key, flags, aside, set_up)?))
    }

    fn on(conn: Conn) -> Store {
        Store {
            conn,
            max_clip_bytes: DEFAULT_MAX_CLIP_BYTES,
            max_total_bytes: None,
            search_budget: crate::search::DEFAULT_SEARCH_BUDGET,
            undo_ended: i64::MIN,
            picked: None,
            cleared: false,
        }
    }

    pub fn set_max_clip_bytes(&mut self, n: u64) {
        self.max_clip_bytes = n;
    }

    /// The same as in the [`Limits`](crate::Limits) for `expire`. Two copies do not
    /// become a clip that is too large for it.
    pub fn set_max_total_bytes(&mut self, n: Option<u64>) {
        self.max_total_bytes = n;
    }

    /// A clip that is already stored moves to the top, and one that was deleted
    /// comes back. What it holds and what is known about its origin are replaced by
    /// those of the new copy. An original beside a cleaned text stays, unless the clip
    /// was deleted or would be too large with it.
    pub fn add(&mut self, c: &Capture) -> Result<Added, Error> {
        self.put(c, &c.hash(), &[], None)
    }

    /// Like `add`, which waits up to two seconds while another program writes. This one fails at
    /// once. It takes the hash of `c`, so that another try with a large clip does not make it again.
    pub fn try_add(&mut self, c: &Capture, hash: &[u8; 32]) -> Result<Added, Error> {
        self.at_once(|store| store.put(c, hash, &[], None))
    }

    /// Runs `work` without waiting for another program that writes, like `try_add`.
    pub fn at_once<T>(
        &mut self,
        work: impl FnOnce(&mut Store) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.conn
            .run(|conn| Ok(conn.busy_timeout(Duration::ZERO)?))?;
        let done = work(self);
        let restored = self.conn.set_in_step(false);
        done.and_then(|done| restored.map(|()| done))
    }

    /// Stores a clip that another computer sent, with the name or key of that one
    /// in `from`. One that is already stored only moves to the top. Everything else
    /// about it stays, above all the app it was copied from, because a rule may forbid
    /// to send what that app copies. Of one that was deleted nothing comes back.
    pub fn add_received(&mut self, c: &Capture, from: &str) -> Result<Added, Error> {
        self.put(c, &c.hash(), &[], Some(from))
    }

    /// Stores a text that a tool made. A clip with this text keeps all it has and
    /// only moves to the top. Of one that was deleted nothing comes back. If another
    /// computer sent it, it counts as made here from now on.
    pub fn add_made(&mut self, c: &Capture) -> Result<Added, Error> {
        let hash = c.hash();
        let known = self.has_hash(&hash)?;
        // With a sender a known clip is left as it is, and the sender is not stored.
        self.put(c, &hash, &[], known.then_some(""))
    }

    /// Stores [`Capture::cleaned`] as the content of the clip and keeps the formats
    /// as copied beside it. Those are neither shown, searched nor pasted.
    ///
    /// A clip that already has the cleaned text keeps what it holds, with its HTML
    /// and RTF, and only the formats beside it are replaced. As with `add` that does not
    /// count for one that was deleted or would be too large.
    ///
    /// Does the same as `add` if the capture is not text, or if the text did not
    /// change or nothing is left of it.
    pub fn add_cleaned(&mut self, copied: &Capture, cleaned: &str) -> Result<Added, Error> {
        let is_text = copied.kind() == Kind::Text;
        let changed = copied.text().is_some_and(|text| text != cleaned);
        if !is_text || !changed || cleaned.trim().is_empty() {
            return self.add(copied);
        }
        let shown = copied.cleaned(cleaned);
        self.put(&shown, &shown.hash(), &copied.formats, None)
    }

    /// For clips that were there before a copy with the same text, when that copy turns
    /// out to be private. The clips stay, also deleted ones, but without what only that
    /// copy brought: the window title, the page address and, if its text was cleaned
    /// (`true`), the formats as copied beside that. One that was not cleaned has replaced
    /// all formats of the clip, so only those stay that make it the same clip.
    pub fn forget_copy(&mut self, clips: &[(ClipId, bool)]) -> Result<(), Error> {
        self.write(|tx| {
            for &(id, was_cleaned) in clips {
                if was_cleaned {
                    delete_content(tx, "formats WHERE original = 1 AND clip_id", id.0)?;
                    count_replaced(tx)?;
                } else {
                    delete_content(tx, BESIDE_CONTENT, id.0)?;
                    // A text beside an image or files is in the search index.
                    index_clip(tx, id.0).optional()?;
                    count_deleted(tx, 1)?;
                }
                tx.prepare_cached(
                    "UPDATE clips SET window_title = NULL, page_address = NULL WHERE id = ?1",
                )?
                .execute([id.0])?;
                correct_size(tx, id.0)?;
            }
            Ok(())
        })
    }

    fn put(
        &mut self,
        c: &Capture,
        hash: &[u8; 32],
        original: &[Format],
        from: Option<&str>,
    ) -> Result<Added, Error> {
        if total_size(&c.formats) + total_size(original) > self.max_clip_bytes {
            return Ok(Added::TooLarge);
        }
        let most = self.max_total_bytes;
        let added = self.write(|tx| Ok(add_in(tx, c, original, from, hash, most)?))?;
        self.merge_a_little();
        Ok(added)
    }

    // Runs `work` in a transaction. If it fails in a way that the search index
    // can be the cause of, it runs once more without the index. The mark that
    // the index is damaged is part of that second transaction, so damage in any
    // other table is never blamed on the index.
    //
    // Damage that is met while the index is out of use lies in what the clips
    // need, and is noted for `is_damaged`.
    pub(crate) fn write<T>(
        &self,
        work: impl Fn(&Connection) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let may_use_index = Cell::new(true);
        let run = |without_index: bool| {
            self.change(|tx| {
                if without_index {
                    mark_index_damaged(tx)?;
                }
                // Asked with the lock held, so nobody can change it before `work`.
                may_use_index.set(index_works(tx)?);
                work(tx)
            })
        };
        let done = match run(false) {
            Err(Error::Db(e)) if may_be_the_index(&e) && self.index_works()? => run(true),
            done => done,
        };
        if let Err(Error::Db(e)) = &done
            && !may_use_index.get()
            && is_damage(e)
        {
            // The caller gets the error that came first.
            let _ = self.note_damage();
        }
        done
    }

    // Runs `work` in a transaction. That takes the write lock at once, so what
    // is checked first still holds when the change is made.
    pub(crate) fn change<T>(
        &self,
        work: impl FnOnce(&Connection) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.conn.run(|conn| {
            let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            let done = work(&tx)?;
            tx.commit()?;
            Ok(done)
        })
    }

    fn meta(&self, key: &str) -> Result<Option<i64>, Error> {
        self.conn.run(|conn| Ok(meta(conn, key)?))
    }

    fn index_works(&self) -> Result<bool, Error> {
        self.conn.run(|conn| Ok(index_works(conn)?))
    }

    pub(crate) fn note_damage(&self) -> Result<(), Error> {
        if !self.is_damaged()? {
            self.conn.run(|conn| Ok(set_meta(conn, DAMAGED_KEY, 1)?))?;
        }
        Ok(())
    }

    // FTS5's automatic merging is off in the schema. It would do up to 64 pages
    // for every level of the index inside the commit of one clip, which can take
    // a second. What cannot be turned off is that it merges a whole level once
    // there are 16 segments on it, so this has to come before that, also while a
    // clean-up is pending that nobody carries on with. The clip is saved by now,
    // so an error here is not the caller's: damage is noted, and anything else
    // is met again by the next merge.
    pub(crate) fn merge_a_little(&self) {
        let _ = self.merge_for_add();
    }

    fn merge_for_add(&self) -> Result<(), Error> {
        if !self.index_is_whole()? {
            return Ok(());
        }
        let pages = match self.meta(SCRUB_KEY)? {
            None => MERGE_PAGES_PER_ADD,
            Some(deleted) if self.hardly_any_clip_is_left(deleted)? => return Ok(()),
            Some(_) => MERGE_PAGES_PER_ADD_IN_CLEAN_UP,
        };
        if let Err(e) = self.merge(pages) {
            self.note_index_damage(e)?;
        }
        Ok(())
    }

    // Only for errors of statements that read nothing but the index. Takes the
    // index out of use until `compact` has rebuilt it. Any error that damage
    // does not explain is given back.
    pub(crate) fn note_index_damage(&self, e: Error) -> Result<(), Error> {
        let known = matches!(&e, Error::Db(e) if may_be_the_index(e));
        if !known || !self.index_works()? {
            return Err(e);
        }
        self.change(|tx| Ok(mark_index_damaged(tx)?))
    }

    pub fn recent(&self, limit: u32, before_seq: Option<i64>) -> Result<Vec<Row>, Error> {
        self.conn.run(|conn| {
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT {ROW_COLUMNS} FROM clips c WHERE c.deleted_at IS NULL AND c.seq < ?2
                 ORDER BY c.seq DESC LIMIT ?1"
            ))?;
            let rows = stmt.query_map(params![limit, before_seq.unwrap_or(i64::MAX)], row_from)?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    pub fn row(&self, id: ClipId) -> Result<Option<Row>, Error> {
        self.conn.run(|conn| {
            Ok(conn
                .prepare_cached(&format!(
                    "SELECT {ROW_COLUMNS} FROM clips c WHERE c.id = ?1 AND c.deleted_at IS NULL"
                ))?
                .query_row([id.0], row_from)
                .optional()?)
        })
    }

    /// Also while the clip is deleted and an undo could bring it back.
    pub fn holds(&self, id: ClipId) -> Result<bool, Error> {
        self.conn.run(|conn| {
            let mut find = conn.prepare_cached("SELECT 1 FROM clips WHERE id = ?1")?;
            Ok(find.exists([id.0])?)
        })
    }

    /// Whether there is a clip with this [`Capture::hash`] that is not deleted.
    pub fn has_hash(&self, hash: &[u8; 32]) -> Result<bool, Error> {
        self.conn.run(|conn| {
            let mut find =
                conn.prepare_cached("SELECT 1 FROM clips WHERE hash = ?1 AND deleted_at IS NULL")?;
            Ok(find.exists([&hash[..]])?)
        })
    }

    /// If a clip has a hash that begins with these bytes. Also while the clip is deleted, but only as
    /// long as an undo can bring it back.
    pub fn holds_hash(&self, start: &[u8]) -> Result<bool, Error> {
        let mut last = start.to_vec();
        last.resize(32.max(start.len()), 0xff);
        let undo = undo_span(now_ms(), self.undo_ended);
        self.conn.run(|conn| {
            let mut find = conn.prepare_cached(
                "SELECT 1 FROM clips WHERE hash BETWEEN ?1 AND ?2
                 AND (deleted_at IS NULL OR deleted_at BETWEEN ?3 AND ?4)",
            )?;
            Ok(find.exists(params![start, last, undo.start(), undo.end()])?)
        })
    }

    pub fn details(&self, id: ClipId) -> Result<Option<Details>, Error> {
        self.conn.run(|conn| {
            Ok(conn
                .prepare_cached(
                    "SELECT created_at, window_title, page_address, expires_at, wipe_after_paste,
                        template, EXISTS (SELECT 1 FROM formats WHERE clip_id = clips.id AND original = 1),
                        received_from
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
                        received_from: r.get(7)?,
                    })
                })
                .optional()?)
        })
    }

    /// The clip with up to `each_side` newer and older ones, newest first like
    /// `recent`. Empty when the clip is gone.
    pub fn around(&self, id: ClipId, each_side: u32) -> Result<Vec<Row>, Error> {
        let Some(row) = self.row(id)? else {
            return Ok(Vec::new());
        };
        let mut rows: Vec<Row> = self.conn.run(|conn| {
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT {ROW_COLUMNS} FROM clips c WHERE c.deleted_at IS NULL AND c.seq > ?2
                 ORDER BY c.seq LIMIT ?1"
            ))?;
            let newer = stmt.query_map(params![each_side, row.seq], row_from)?;
            Ok(newer.collect::<Result<_, _>>()?)
        })?;
        rows.reverse();
        let older = self.recent(each_side, Some(row.seq))?;
        rows.push(row);
        rows.extend(older);
        Ok(rows)
    }

    pub fn formats(&self, id: ClipId) -> Result<Vec<Format>, Error> {
        self.conn.run(|conn| Ok(format_set(conn, id, false)?))
    }

    /// The lists of files in all other clips, also in those that an undo can bring back, and in the buffers.
    pub fn other_file_lists(&self, id: ClipId) -> Result<Vec<Vec<u8>>, Error> {
        self.conn.run(|conn| {
            let mut lists = conn.prepare(
                "SELECT data FROM formats WHERE name = 'text/uri-list' AND clip_id != ?1
                 UNION ALL SELECT data FROM buffers WHERE name = 'text/uri-list'",
            )?;
            let lists = lists.query_map([id.0], |r| r.get(0))?;
            Ok(lists.collect::<Result<_, _>>()?)
        })
    }

    /// The formats as copied, if the text was cleaned. Empty if not.
    pub fn original(&self, id: ClipId) -> Result<Vec<Format>, Error> {
        self.conn.run(|conn| Ok(format_set(conn, id, true)?))
    }

    pub fn touch(&mut self, id: ClipId, at: i64) -> Result<(), Error> {
        let moved = self.write(|tx| {
            let old: Option<i64> = tx
                .prepare_cached("SELECT seq FROM clips WHERE id = ?1 AND deleted_at IS NULL")?
                .query_row([id.0], |r| r.get(0))
                .optional()?;
            let Some(old) = old else { return Ok(false) };
            let next = next_seq(tx)?;
            if old + 1 == next {
                // On top already it keeps its place, so the index need not change.
                tx.prepare_cached("UPDATE clips SET used_at = ?2 WHERE id = ?1")?
                    .execute(params![id.0, at])?;
                return Ok(false);
            }
            unindex(tx, old)?;
            tx.prepare_cached("UPDATE clips SET seq = ?2, used_at = ?3 WHERE id = ?1")?
                .execute(params![id.0, next, at])?;
            index_clip(tx, id.0)?;
            Ok(true)
        })?;
        if moved {
            self.merge_a_little();
        }
        Ok(())
    }

    /// Removes clips for good and returns how many of them there were. `delete`
    /// leaves room for an undo. It is an error only when none of them was removed.
    ///
    /// Call this with small groups when there is much to remove, with a pause of
    /// 5 ms between them. All of a group go in one transaction, and every other
    /// connection waits that long: 2,000 clips took 0.2 to 0.4 s in a history of
    /// 100,000. An `add` gives up after 2 s. [`Store::compact`] does the rest.
    pub fn delete_now(&mut self, ids: &[ClipId]) -> Result<usize, Error> {
        if ids.is_empty() {
            return Ok(0);
        }
        let removed = self.write(|tx| Ok(delete_in(tx, ids)?))?;
        if removed > 0 {
            // The clips are gone by now, and `compact` tries this again.
            let _ = self.release_pages(FREE_PAGES_PER_DELETE);
        }
        Ok(removed)
    }

    /// Takes a clip out for good that `add_received` has stored as a new one from `from`, but only
    /// if it is still as it came: with the content of this hash and without a title, and nothing
    /// protects it from the limits. One that is deleted and waits for an undo goes too. Returns
    /// whether the clip is gone by now.
    pub fn take_back(&mut self, id: ClipId, hash: &[u8; 32], from: &str) -> Result<bool, Error> {
        let is_gone = self.write(|tx| {
            let as_it_came: Option<bool> = tx
                .prepare_cached(&format!(
                    "SELECT hash = ?2 AND received_from IS ?3
                         AND (deleted_at IS NOT NULL OR ({UNPROTECTED} AND title IS NULL))
                     FROM clips WHERE id = ?1"
                ))?
                .query_row(params![id.0, hash, from], |r| r.get(0))
                .optional()?;
            if as_it_came == Some(true) {
                delete_in(tx, &[id])?;
            }
            Ok(as_it_came != Some(false))
        })?;
        let _ = self.release_pages(FREE_PAGES_PER_DELETE);
        Ok(is_gone)
    }

    /// Like `delete_now`, but fails at once while another program writes, as `try_add` does.
    pub fn try_delete_now(&mut self, ids: &[ClipId]) -> Result<usize, Error> {
        self.at_once(|store| store.delete_now(ids))
    }

    /// Like `delete`, but fails at once while another program writes, as `try_add` does.
    pub fn try_delete(&mut self, ids: &[ClipId]) -> Result<usize, Error> {
        self.at_once(|store| store.delete(ids))
    }

    /// Does one short step of the clean-up that `delete_now`, `purge_deleted`,
    /// `expire` and a change of a stored clip leave for idle time. Call it again
    /// until it is [`CleanUp::Done`] or [`CleanUp::Damaged`].
    ///
    /// Right after `delete_now` the clip is gone from every query. Three copies
    /// can remain on disk until this is done: on free pages of the file, in the
    /// write-ahead log, and as trigrams in the search index. What is pending is
    /// noted in the file, so the clean-up carries on when this is next called,
    /// also after a restart.
    ///
    /// A search index that was found damaged is made again here as well. If that
    /// fails, or has to be done twice in one clean-up, every search reads the
    /// clips themselves from there on, and `cut_short` tells when it could not
    /// read them all. The old index then stays in the file, with the whole text
    /// of clips that were deleted before or are deleted later.
    ///
    /// When to call it, each time until it is done:
    /// - After every start, once the window can be used, even if nothing is
    ///   deleted in that session.
    /// - After `delete_now`, and after the last step of `purge_deleted`.
    /// - After `expire` at once if a clip had a time of its own, because those are
    ///   often secrets. For the usual limits at most once an hour, because
    ///   removing one clip rewrites the whole search index. Do not call `expire`
    ///   until it is finished.
    /// - When idle after `add` returned `Moved` or `Restored`. That is quick: a copy of a text
    ///   that is already stored leaves nothing to do in the search index.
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
    ///
    /// Only one store should do this for a history at a time. Two of them can take
    /// a healthy search index for damaged, and it is then made again.
    pub fn compact(&mut self, pages: u32) -> Result<CleanUp, Error> {
        let pages = pages.min(FREE_PAGES_PER_DELETE);
        let step = self.background_step(|store| {
            if let Some(pending) = store.meta(SCRUB_KEY)? {
                return store.scrub_step(pending);
            }
            let replaced = store.meta(REPLACED_KEY)?;
            if replaced.is_some() || (store.free_pages()? > 0 && !store.is_damaged()?) {
                return store.compact_step(replaced, pages);
            }
            if !store.index_has_many_marks()? {
                return store.all_done();
            }
            // As if a clip was deleted, which merges all of the index.
            store.conn.run(|conn| Ok(count_deleted(conn, 1)?))?;
            Ok(CleanUp::More)
        })?;
        Ok(step.unwrap_or(CleanUp::Locked))
    }

    // Runs one step of work that nobody waits for, so it does not wait for a
    // lock either: None means that another connection holds it.
    pub(crate) fn background_step<T>(
        &mut self,
        step: impl FnOnce(&mut Store) -> Result<T, Error>,
    ) -> Result<Option<T>, Error> {
        let done = self.conn.set_in_step(true).and_then(|()| step(self));
        let restored = self.conn.set_in_step(false);
        match done {
            Err(Error::Db(e)) if is_locked(&e) => Ok(None),
            // The history had to be opened again.
            Err(Error::Lock(LockError::Busy)) => Ok(None),
            done => {
                if matches!(&done, Err(Error::Db(e)) if is_damage(e)) {
                    let _ = self.note_damage();
                }
                restored.and(done.map(Some))
            }
        }
    }

    /// Copies the log, in which SQLite writes every change first, into the history.
    /// The drive can take half a second for 12 MB of it, and everything else that
    /// this store is asked for waits so long. So open the history a second time in
    /// a thread of its own and call this there: another store can read and write
    /// meanwhile, and only its `compact` can say `Locked`. Do it about one second
    /// after the last change, and before `compact`, which is then faster. An `add`
    /// only copies the log itself once it has 16 MB.
    ///
    /// That second store has to be closed before [`Store::encrypt`],
    /// [`Store::decrypt`], [`Store::set_aside`] and [`Store::start_anew`], or the
    /// first two say `Busy`. Open it again afterwards, with the
    /// [`key`](Store::key) that the first store has then.
    ///
    /// Nothing is lost if this is never called, also not in a crash. But a power
    /// cut can take what is only in the log, because no change waits for the drive.
    pub fn copy_log(&self) -> Result<(), Error> {
        self.checkpoint("PASSIVE")?;
        Ok(())
    }

    // Returns false if another connection was in the way.
    fn checkpoint(&self, mode: &str) -> Result<bool, Error> {
        let sql = format!("PRAGMA wal_checkpoint({mode})");
        self.conn
            .run(|conn| Ok(conn.query_row(&sql, [], |r| Ok(r.get::<_, i64>(0)? == 0))?))
    }

    fn all_done(&self) -> Result<CleanUp, Error> {
        Ok(if self.index_has_many_marks()? {
            CleanUp::More
        } else if self.is_damaged()? {
            CleanUp::Damaged
        } else {
            CleanUp::Done
        })
    }

    // Gives free pages back and empties the log.
    fn compact_step(&mut self, replaced: Option<i64>, pages: u32) -> Result<CleanUp, Error> {
        if self.free_pages()? > 0 && self.release_pages(pages)? {
            return if replaced.is_none() && self.free_pages()? == 0 {
                self.all_done()
            } else {
                Ok(CleanUp::More)
            };
        }
        let Some(replaced) = replaced else {
            return self.all_done();
        };
        if !self.empty_log()? {
            return Ok(CleanUp::Locked);
        }
        let over = self.change(|tx| {
            // Something was deleted or replaced since the start of this step.
            if meta(tx, REPLACED_KEY)? != Some(replaced) || meta(tx, SCRUB_KEY)?.is_some() {
                return Ok(false);
            }
            tx.execute(
                "DELETE FROM meta WHERE key = ?1 OR (key = ?2 AND value = ?3)",
                params![REPLACED_KEY, REINDEX_KEY, INDEX_FILLED],
            )?;
            Ok(true)
        })?;
        if over {
            self.all_done()
        } else {
            Ok(CleanUp::More)
        }
    }

    /// Whether damage in the file keeps deleted text in it, leaves it without an
    /// index for its searches, or has kept a clip from being saved, changed or
    /// removed. That stays so, and [`Store::compact`] cannot mend it. Offer the
    /// person [`Store::set_aside`] and a new history then, with the clips that
    /// [`Rescue`](crate::Rescue) can still read.
    ///
    /// This only reads a note that was made when the damage was met, so ask at
    /// every start and after an error of `add`. Damage that nothing has come upon
    /// yet is not known.
    pub fn is_damaged(&self) -> Result<bool, Error> {
        let noted = self.meta(DAMAGED_KEY);
        // Damage in the notes themselves counts as well.
        Ok(past(is_damage, noted)?.is_none_or(|n| n.is_some()))
    }

    /// Whether the file still holds text of clips or groups that were deleted: they
    /// wait for an undo or for [`Store::purge_deleted`], or [`Store::compact`] has not
    /// taken them out of the search index yet. [`Store::backup`] is refused until this
    /// says no. That is so once `compact` was [`CleanUp::Done`] or
    /// [`CleanUp::Damaged`], if nothing was deleted since. After an update that has
    /// changed the search index it says yes too, until `compact` has made that again.
    /// In a history that [`Store::is_damaged`] it says no although pieces of deleted
    /// text can still be in the search index that was given up.
    pub fn holds_deleted_text(&self) -> Result<bool, Error> {
        self.conn.run(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM clips WHERE deleted_at IS NOT NULL)
                    OR EXISTS (SELECT 1 FROM clip_groups WHERE deleted_at IS NOT NULL)
                    OR EXISTS (SELECT 1 FROM meta WHERE key = ?1)",
                [SCRUB_KEY],
                |r| r.get(0),
            )?)
        })
    }

    pub(crate) fn index_has_gaps(&self) -> Result<bool, Error> {
        Ok(self.meta(GAPS_KEY)?.is_some())
    }

    pub(crate) fn index_is_whole(&self) -> Result<bool, Error> {
        let state = self.meta(REINDEX_KEY)?;
        Ok(state.is_none_or(|state| state == INDEX_FILLED))
    }

    fn index_has_many_marks(&self) -> Result<bool, Error> {
        let marks = self.meta(MARKS_KEY)?.unwrap_or(0);
        Ok(marks >= MARKS_TO_MERGE
            && self.index_is_whole()?
            && !self.has_rows("clips", marks.saturating_mul(CLIPS_PER_MARK))?)
    }

    // Drives deleted text out of the search index.
    fn scrub_step(&self, pending: i64) -> Result<CleanUp, Error> {
        if let Err(e) = self.index_step(pending) {
            self.note_index_damage(e)?;
        }
        Ok(CleanUp::More)
    }

    // Errors come from the index and never from the tables of the clips.
    fn index_step(&self, pending: i64) -> Result<(), Error> {
        let state = self.meta(REINDEX_KEY)?;
        match state.unwrap_or(INDEX_FILLED) {
            INDEX_GIVEN_UP => self.end_scrub(pending),
            state @ (INDEX_DAMAGED | INDEX_DAMAGED_AGAIN) => self.empty_index(state),
            INDEX_FILLED if !self.index_has_deleted_text()? => {
                // A new index is in many segments, which slow down each search.
                if state.is_some() && self.merge(REFILL_MERGE_PAGES)? {
                    return Ok(());
                }
                self.end_scrub(pending)
            }
            // Only once in a clean-up, or it might never end.
            INDEX_FILLED if state.is_none() && self.hardly_any_clip_is_left(pending)? => self
                .conn
                .run(|conn| Ok(set_meta(conn, REINDEX_KEY, INDEX_DAMAGED)?)),
            INDEX_FILLED => self.merge_index(pending),
            from => self.refill_index(from),
        }
    }

    // The index is clean, so what is left lies on free pages and in the log.
    fn end_scrub(&self, pending: i64) -> Result<(), Error> {
        let unused = self.conn.run(|conn| {
            Ok(conn.execute(
                "DELETE FROM apps WHERE id NOT IN
                     (SELECT source_app FROM clips WHERE source_app IS NOT NULL)",
                [],
            )?)
        });
        past(is_damage, unused)?;
        self.change(|tx| {
            // A delete since the start of this step has changed the count.
            if meta(tx, SCRUB_KEY)? != Some(pending) {
                return Ok(());
            }
            if index_works(tx)? {
                if meta(tx, REWRITTEN_KEY)?.is_some() {
                    set_fewest_to_merge(tx, FEWEST_TO_MERGE)?;
                }
                if !self.index_has_deleted_text()? {
                    tx.execute("DELETE FROM meta WHERE key = ?1", [MARKS_KEY])?;
                }
            }
            tx.execute(
                "DELETE FROM meta WHERE key IN (?1, ?2)",
                [SCRUB_KEY, REWRITTEN_KEY],
            )?;
            Ok(count_replaced(tx)?)
        })
    }

    fn hardly_any_clip_is_left(&self, deleted: i64) -> Result<bool, Error> {
        // Clips that wait for an undo are in the index too.
        let enough = past(
            is_damage,
            self.has_rows("clips", deleted / DELETED_PER_CLIP),
        )?;
        // Taking a small index apart is no faster than merging it.
        Ok(enough == Some(false) && self.has_rows("clip_text_idx", EMPTIED_PER_STEP.into())?)
    }

    // Whether there are at least so many. Does not count further than it has to.
    fn has_rows(&self, table: &str, rows: i64) -> Result<bool, Error> {
        let sql = format!("SELECT count(*) FROM (SELECT 1 FROM {table} LIMIT ?1)");
        self.conn.run(|conn| {
            let count: i64 = conn.prepare_cached(&sql)?.query_row([rows], |r| r.get(0))?;
            Ok(count >= rows)
        })
    }

    // Empties a damaged index a little in each step, and then resets it. The
    // tables are written directly, since FTS5 may refuse to work with them.
    fn empty_index(&self, state: i64) -> Result<(), Error> {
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
                let removed = self.conn.run(|conn| Ok(conn.execute(&sql, [])?));
                match past(is_damage, removed)? {
                    Some(0) => break,
                    Some(_) => return Ok(()),
                    None => {}
                }
            }
        }
        if state == INDEX_DAMAGED && past(may_be_the_index, self.reset_index())?.is_some() {
            return Ok(());
        }
        self.change(|tx| {
            set_meta(tx, REINDEX_KEY, INDEX_GIVEN_UP)?;
            Ok(set_meta(tx, DAMAGED_KEY, 1)?)
        })
    }

    fn reset_index(&self) -> Result<(), Error> {
        self.change(|tx| {
            tx.execute(
                "INSERT INTO clip_text (clip_text) VALUES ('delete-all')",
                [],
            )?;
            set_fewest_to_merge(tx, REFILL_FEWEST_TO_MERGE)?;
            set_meta(tx, REINDEX_KEY, next_seq(tx)?)?;
            tx.execute(
                "DELETE FROM meta WHERE key IN (?1, ?2)",
                [GAPS_KEY, MARKS_KEY],
            )?;
            Ok(())
        })
    }

    // Fills an emptied index from the stored text, newest clips first, a little
    // in each step.
    fn refill_index(&self, from: i64) -> Result<(), Error> {
        // Each step adds a segment, so they are merged before there are many.
        if self.merge(REFILL_MERGE_PAGES)? {
            return Ok(());
        }
        // The clips are read before the transaction starts. Once a read has met
        // damage, SQLite refuses every write in the same transaction.
        let opened = self.conn.times_opened();
        let version = self.conn.run(|conn| Ok(data_version(conn)?))?;
        let started = Instant::now();
        let mut texts = Vec::new();
        let mut bytes = 0;
        let mut from = from;
        let mut left_out = false;
        while from > INDEX_FILLED && bytes < REFILL_BYTES && started.elapsed() < STEP_TIME {
            let next = self.conn.run(|conn| {
                // With `seq < from` the search starts on the page of `from`, and
                // fails for the last clip before a damaged page.
                Ok(conn
                    .prepare_cached(
                        "SELECT * FROM (SELECT id, seq FROM clips
                             WHERE deleted_at IS NULL AND seq <= ?1 ORDER BY seq DESC LIMIT 1)
                         UNION ALL SELECT * FROM (SELECT id, seq FROM clips
                             WHERE deleted_at IS NOT NULL AND seq <= ?1 ORDER BY seq DESC LIMIT 1)
                         ORDER BY seq DESC LIMIT 1",
                    )?
                    .query_row([from - 1], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()?)
            });
            let Some(next) = past(is_damage, next)? else {
                // Every place on a damaged page fails. No list shows those clips.
                from -= 1;
                left_out = true;
                continue;
            };
            let Some((id, seq)) = next else {
                from = INDEX_FILLED;
                break;
            };
            from = seq;
            // Damage can also look like a name that is no text.
            let text = self.conn.run(|conn| Ok(searched_text(conn, id)?));
            if let Some(text) = past(|_| true, text)? {
                bytes += text.len();
                texts.push((id, seq, text));
            } else {
                left_out = true;
            }
        }

        // The version says nothing after damage has cost the connection. What
        // could be read before can be read again then, and without any damage.
        let read_again = self.conn.times_opened() != opened;
        self.change(|tx| {
            if !read_again && data_version(tx)? != version {
                // Another connection has changed something. Read it again.
                return Ok(());
            }
            // Upwards, because FTS5 starts a segment for every rowid that is lower than
            // the one before.
            for (id, seq, text) in texts.iter().rev() {
                if read_again {
                    // It can be gone by now, or have moved.
                    index_clip(tx, *id).optional()?;
                } else {
                    index_text(tx, *seq, text)?;
                }
            }
            if left_out {
                set_meta(tx, GAPS_KEY, 1)?;
            }
            if from == INDEX_FILLED {
                set_fewest_to_merge(tx, FEWEST_TO_MERGE)?;
            }
            Ok(set_meta(tx, REINDEX_KEY, from)?)
        })
    }

    // Changes whenever another connection has written something. One of these says
    // nothing about a history that was opened again since the last.
    pub(crate) fn data_version(&self) -> Result<i64, Error> {
        self.conn.run(|conn| Ok(data_version(conn)?))
    }

    // A delete only marks the clip in the index. FTS5 keeps those marks beside
    // the segment that holds the text and drops both once the segment has been
    // merged into another.
    fn index_has_deleted_text(&self) -> Result<bool, Error> {
        self.conn.run(|conn| {
            Ok(conn
                .prepare_cached("SELECT EXISTS (SELECT 1 FROM clip_text_data WHERE id >= ?1)")?
                .query_row([FIRST_TOMBSTONE_ROWID], |r| r.get(0))?)
        })
    }

    fn merge_index(&self, pending: i64) -> Result<(), Error> {
        // A negative count starts a rewrite of the whole index. Only do that
        // when no merge is under way, or every `add` would start it again.
        if self.merge(MERGE_PAGES)? {
            return Ok(());
        }
        let only_marks_of_moves = self.change(|tx| {
            if meta(tx, SCRUB_KEY)? != Some(pending) {
                return Ok(false);
            }
            if meta(tx, REWRITTEN_KEY)? == Some(pending) {
                // Nothing was deleted since the last rewrite, and still there are
                // marks of deleted rows. Clips that moved since can have left them.
                if meta(tx, MARKS_KEY)?.is_some() {
                    return Ok(true);
                }
                // No rewrite will ever drop those.
                mark_index_damaged(tx)?;
                return Ok(false);
            }
            set_meta(tx, REWRITTEN_KEY, pending)?;
            tx.execute("DELETE FROM meta WHERE key = ?1", [MARKS_KEY])?;
            // FTS5 goes on with a merge only if it has at least this many segments,
            // and says that there is nothing to merge otherwise.
            set_fewest_to_merge(tx, 2)?;
            add_passing_segment(tx)?;
            // Not after the commit: ending between the two would look like a
            // rewrite that is over and has dropped nothing.
            merge(tx, -MERGE_PAGES)?;
            Ok(false)
        })?;
        if only_marks_of_moves {
            return self.end_scrub(pending);
        }
        Ok(())
    }

    // Returns whether there was anything to merge.
    fn merge(&self, pages: i32) -> Result<bool, Error> {
        self.conn.run(|conn| Ok(merge(conn, pages)?))
    }

    // Copying the log does not block writers when passive, so what is left for
    // the truncating run, which does, is short.
    pub(crate) fn empty_log(&self) -> Result<bool, Error> {
        self.checkpoint("PASSIVE")?;
        self.checkpoint("TRUNCATE")
    }

    // Returns false if SQLite would have to move a damaged page for it.
    fn release_pages(&self, pages: u32) -> Result<bool, Error> {
        if pages == 0 {
            return Ok(true);
        }
        // Damage undoes the whole statement, so go up to it in smaller ones.
        let mut pages = pages;
        while pages > 0 {
            if past(is_damage, self.vacuum(pages))?.is_some() {
                return Ok(true);
            }
            pages /= 2;
        }
        self.note_damage()?;
        Ok(false)
    }

    // Must not be called with zero, which would free everything at once.
    fn vacuum(&self, pages: u32) -> Result<(), Error> {
        self.conn.run(|conn| {
            // The pragma frees one page each time a row is read from it.
            let mut stmt = conn.prepare(&format!("PRAGMA incremental_vacuum({pages})"))?;
            let mut rows = stmt.query([])?;
            while rows.next()?.is_some() {}
            Ok(())
        })
    }

    fn free_pages(&self) -> Result<u32, Error> {
        let free = "PRAGMA freelist_count";
        let free: i64 = self
            .conn
            .run(|conn| Ok(conn.prepare_cached(free)?.query_row([], |r| r.get(0))?))?;
        Ok(free.max(0) as u32)
    }
}

// All that a connection needs before it is used, also one that is opened again
// after damage.
fn set_up(conn: &mut Connection, of: &Conn) -> Result<(), Error> {
    // SQLite opens a file only for reading when another program does not let it write, and
    // then nothing could be saved until the next start.
    if conn.is_readonly(MAIN_DB)? {
        return Err(
            rusqlite::Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_READONLY), None).into(),
        );
    }
    // First, because it is all that can be read of a layout with something
    // in it that this SQLite does not know. The rest would call it damage.
    schema_version(conn, MIGRATIONS)?;
    // Has to come before anything is written; it cannot be changed later.
    conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    // On macOS a plain fsync leaves the data in the cache of the drive, and
    // a power cut could then damage the file. Does nothing elsewhere.
    conn.pragma_update(None, "checkpoint_fullfsync", true)?;
    conn.pragma_update(None, "journal_size_limit", WAL_LIMIT_BYTES)?;
    // Zeroes the pages that become free as well. A page can be used again
    // before `compact` gives it back, and SQLite leaves what is behind the
    // end of the new value as it was. See `delete_content` for large clips.
    conn.pragma_update(None, "secure_delete", "ON")?;
    conn.pragma_update(None, "cache_size", -256)?;
    conn.pragma_update(None, "mmap_size", 0)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    // Without this SQLite looks at the bound values while planning, and
    // compiles a cached statement again each time a LIMIT is bound.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG, true)?;
    crate::search::add_functions(conn)?;
    of.stop_at.watch(conn)?;
    let (created, saved) = migrate(conn, MIGRATIONS, of.aside.as_deref())?;
    // It can also be a history that is opened again.
    if created {
        of.created.set(true);
    }
    if saved.is_some() {
        of.saved_before_update.replace(saved);
    }
    Ok(())
}

// A step of work that nobody waits for does not wait for a lock either, and
// copies the log into the database sooner.
pub(crate) fn tune(conn: &mut Connection, in_step: bool) -> rusqlite::Result<()> {
    let pages = if in_step {
        LOG_PAGES_IN_STEPS
    } else {
        LOG_PAGES
    };
    let tuned = conn.pragma_update(None, "wal_autocheckpoint", pages);
    // Whatever came of the first. Without the handler every later `add` would
    // fail at once on a locked file.
    if in_step {
        conn.busy_timeout(Duration::ZERO)?;
    } else {
        conn.busy_handler(Some(wait_for_lock))?;
    }
    tuned
}

// SQLite's own busy timeout sleeps up to 100 ms between tries, which can miss
// the pauses between the steps of `compact` many times in a row. The end goes by
// the clock, because on a busy Mac each of these sleeps can take ten times as long.
fn wait_for_lock(tries: i32) -> bool {
    thread_local! {
        static SINCE: Cell<Option<Instant>> = const { Cell::new(None) };
    }
    if tries == 0 {
        SINCE.set(Some(Instant::now()));
    }
    std::thread::sleep(LOCK_POLL);
    SINCE.get().is_some_and(|since| since.elapsed() < LOCK_WAIT)
}

// While a history is opened, the kind of an error decides what the person is
// offered.
fn by_kind(e: Error) -> Error {
    match e {
        Error::Db(e) => Error::Lock(e.into()),
        Error::Io(e) => Error::Lock(e.into()),
        e => e,
    }
}

// Two that start at the same moment wait for each other. Every opening begins
// here.
fn clean_up(path: &Path) -> Result<(Found, impl Sized), LockError> {
    let mut tries = 0;
    loop {
        match lock::clean_up_and_hold(path) {
            Err(LockError::InUse) if wait_for_lock(tries) => tries += 1,
            done => return done,
        }
    }
}

pub(crate) fn schema_version(conn: &Connection, migrations: &[&str]) -> Result<usize, Error> {
    let supported = migrations.len() as i64;
    let found: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if found > supported {
        return Err(Error::NewerSchema { found, supported });
    }
    Ok(found as usize)
}

// Returns whether the history is new, and the copy from before the change if it
// is not. The change is made as a whole or not at all, so no crash can leave a new
// history without the note about the damaged or lost one.
fn migrate(
    conn: &Connection,
    migrations: &[&str],
    aside: Option<&Path>,
) -> Result<(bool, Option<PathBuf>), Error> {
    if schema_version(conn, migrations)? == migrations.len() {
        return Ok((false, None));
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    // Another process may have done it while this one waited for the lock.
    let found = schema_version(&tx, migrations)?;
    if found == migrations.len() {
        return Ok((false, None));
    }
    let history = path_of(conn).filter(|_| found > 0);
    let mut copy = None;
    if found > 0 {
        let no_text = std::io::Error::from(ErrorKind::InvalidFilename);
        let copied = history
            .ok_or(no_text)
            .and_then(|history| before_update::copy(conn, history));
        copy = Some(copied.map_err(Error::NotCopied)?);
    }
    let change = || {
        for sql in &migrations[found..] {
            tx.execute_batch(sql)?;
        }
        tx.pragma_update(None, "user_version", migrations.len() as i64)?;
        if found == 0 && aside.is_some() {
            set_recovered(&tx, aside)?;
        }
        if let (Some(copy), Some(history)) = (&mut copy, history) {
            copy.keep(history).map_err(Error::NotCopied)?;
        }
        Ok(tx.commit()?)
    };
    if let Err(e) = change() {
        // Or each start would leave a copy.
        if let Some(copy) = copy
            && schema_version(conn, migrations).is_ok_and(|now| now == found)
        {
            let _ = before_update::remove(&copy.path);
        }
        return Err(e);
    }
    Ok((found == 0, copy.map(|copy| copy.path)))
}

// None for a history in memory, and for one whose path is no valid Unicode.
pub(crate) fn path_of(conn: &Connection) -> Option<&Path> {
    conn.path().filter(|path| !path.is_empty()).map(Path::new)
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

// Takes back that a clip was deleted, if it was. Without the mark "keep" the next expiry would
// remove what a group protected that is still deleted.
pub(crate) const BRING_BACK: &str = "deleted_at = NULL,
    keep = keep OR EXISTS
        (SELECT 1 FROM clip_groups g WHERE g.id = group_id AND g.deleted_at IS NOT NULL),
    group_id = (SELECT g.id FROM clip_groups g WHERE g.id = group_id AND g.deleted_at IS NULL)";

pub(crate) fn add_in(
    conn: &Connection,
    c: &Capture,
    original: &[Format],
    from: Option<&str>,
    hash: &[u8],
    max_total_bytes: Option<u64>,
) -> rusqlite::Result<Added> {
    let (kind, preview) = (c.kind(), c.preview());
    let existing: Option<(i64, i64, bool)> = conn
        .prepare_cached("SELECT id, seq, deleted_at IS NOT NULL FROM clips WHERE hash = ?1")?
        .query_row([hash], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    let added = match existing {
        None => Added::New,
        Some((.., false)) => Added::Moved,
        Some((.., true)) => Added::Restored,
    };
    let seq = next_seq(conn)?;
    if let Some((_, old, _)) = existing {
        unindex(conn, old)?;
    }
    let id = match existing {
        Some((id, _, false)) if from.is_some() => {
            conn.prepare_cached(&format!(
                "UPDATE clips SET seq = ?2, used_at = ?3, {BRING_BACK},
                    received_from = CASE WHEN ?4 THEN NULL ELSE received_from END
                 WHERE id = ?1"
            ))?
            .execute(params![id, seq, c.at, from == Some("")])?;
            index_clip(conn, id)?;
            return Ok(added(ClipId(id)));
        }
        Some((id, _, was_deleted)) => {
            // A cleaned copy has the text that is there already, so it can only add the
            // mark that keeps it off other devices.
            let (replaced, new) = match original {
                [] => (0, total_size(&c.formats)),
                _ => (1, total_size(original) + total_size(&c.formats[1..])),
            };
            let has_room = !was_deleted && fits_beside(conn, id, replaced, new, max_total_bytes)?;
            // Then the content is still that of the app before, which it has to name.
            let has_old_content = has_room && !original.is_empty();
            conn.prepare_cached(&format!(
                "UPDATE clips SET seq = ?2, used_at = ?3, {BRING_BACK}, preview = ?4,
                    source_app = CASE WHEN ?8 THEN source_app ELSE ?5 END,
                    window_title = ?6, page_address = ?7, received_from = NULLIF(?9, '')
                 WHERE id = ?1"
            ))?
            .execute(params![
                id,
                seq,
                c.at,
                preview,
                c.source_app,
                c.origin.window_title,
                c.origin.page_address,
                has_old_content,
                from
            ])?;
            // Only the image or the uri list of these goes into the hash, so the
            // text beside it can differ between copies.
            let beside = matches!(kind, Kind::Files | Kind::Image);
            let same_text = !beside || has_text_of(conn, id, c)?;
            if !has_room {
                delete_content(conn, "formats WHERE clip_id", id)?;
            } else {
                let goes = format!("formats WHERE original = {replaced} AND clip_id");
                delete_content(conn, &goes, id)?;
                for mark in c.formats.iter().filter(|f| f.keeps_here()) {
                    conn.prepare_cached(
                        "DELETE FROM formats
                         WHERE clip_id = ?1 AND original = 0 AND name = ?2 COLLATE NOCASE",
                    )?
                    .execute(params![id, mark.name])?;
                }
            }
            // The same file list again leaves nothing that is worth a clean-up.
            if !same_text {
                count_deleted(conn, 1)?;
            } else if kind != Kind::Files {
                count_replaced(conn)?;
            }
            id
        }
        None => {
            conn.prepare_cached(
                "INSERT INTO clips (seq, hash, kind, preview, source_app, created_at, used_at, size,
                    window_title, page_address, received_from)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7, ?8, ?9, ?10)",
            )?
            .execute(params![
                seq,
                hash,
                kind as u8,
                preview,
                c.source_app,
                c.at,
                (total_size(&c.formats) + total_size(original)) as i64,
                c.origin.window_title,
                c.origin.page_address,
                from
            ])?;
            conn.last_insert_rowid()
        }
    };
    // What has stayed of the clip wins.
    add_formats(conn, id, &c.formats, false)?;
    add_formats(conn, id, original, true)?;
    if existing.is_some() {
        correct_size(conn, id)?;
    }
    index_clip(conn, id)?;
    Ok(added(ClipId(id)))
}

// Whether `new` bytes have room beside what the clip keeps when its formats with this
// `original` go. Too large for the whole history, it would be the next to go.
fn fits_beside(
    conn: &Connection,
    id: i64,
    replaced: i64,
    new: u64,
    max_total_bytes: Option<u64>,
) -> rusqlite::Result<bool> {
    let Some(most) = max_total_bytes else {
        return Ok(true);
    };
    let (can_go, stays): (bool, i64) = conn
        .prepare_cached(&format!(
            "SELECT {UNPROTECTED}, (SELECT COALESCE(SUM(length(data)), 0)
                FROM formats WHERE clip_id = ?1 AND original <> ?2)
             FROM clips WHERE id = ?1"
        ))?
        .query_row([id, replaced], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(!can_go || new + stays as u64 <= most)
}

fn correct_size(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    conn.prepare_cached(
        "UPDATE clips SET size =
            (SELECT COALESCE(SUM(length(data)), 0) FROM formats WHERE clip_id = ?1)
         WHERE id = ?1",
    )?
    .execute([id])?;
    Ok(())
}

// Whether the clip has the same text in the search index as `c` would have.
fn has_text_of(conn: &Connection, id: i64, c: &Capture) -> rusqlite::Result<bool> {
    for name in INDEXED_FORMATS {
        let new = c.formats.iter().find(|f| f.name == name);
        let same: bool = conn
            .prepare_cached(
                "SELECT (SELECT data FROM formats
                         WHERE clip_id = ?1 AND original = 0 AND name = ?2) IS ?3",
            )?
            .query_row(params![id, name, new.map(|f| &f.data)], |r| r.get(0))?;
        if !same {
            return Ok(false);
        }
    }
    Ok(true)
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

// Deletes what a clip or a buffer holds; `of` is the table with its column for
// the id.
//
// Zeroing the pages of a large one takes as long as saving it, half a second for
// 60 MiB, and so does giving them back at once. They stay as they are until
// `compact` gives them back. If something else uses one of them before that, less
// than a page of the large clip can stay behind the end of what is there now. The
// same goes for a page of the table that becomes free with it, on which the text
// of small clips can be that were stored beside it.
pub(crate) fn delete_content(conn: &Connection, of: &str, id: i64) -> rusqlite::Result<usize> {
    let bytes: i64 = conn
        .prepare_cached(&format!(
            "SELECT COALESCE(SUM(length(data)), 0) FROM {of} = ?1"
        ))?
        .query_row([id], |r| r.get(0))?;
    let delete = || {
        conn.prepare_cached(&format!("DELETE FROM {of} = ?1"))?
            .execute([id])
    };
    if bytes <= LARGE_CLIP_BYTES {
        return delete();
    }
    conn.pragma_update(None, "secure_delete", "FAST")?;
    let deleted = delete();
    conn.pragma_update(None, "secure_delete", "ON")?;
    deleted
}

pub(crate) fn delete_in(conn: &Connection, ids: &[ClipId]) -> rusqlite::Result<usize> {
    let mut stmt = conn.prepare_cached("DELETE FROM clips WHERE id = ?1 RETURNING seq")?;
    let mut removed = 0;
    for id in ids {
        delete_content(conn, "formats WHERE clip_id", id.0)?;
        if let Some(seq) = stmt.query_row([id.0], |r| r.get(0)).optional()? {
            unindex(conn, seq)?;
            removed += 1;
        }
    }
    if removed > 0 {
        count_deleted(conn, removed)?;
    }
    Ok(removed)
}

// Rewriting an index of one segment puts it one level higher each time, and
// FTS5 calls an index of more than 2,000 levels corrupt. With a second segment
// at the bottom it starts again from level 64 at most. No clip has this `seq`, and
// the rewrite drops the row.
fn add_passing_segment(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO clip_text (rowid, text) VALUES (?1, 'aaa')",
        [i64::MIN],
    )?;
    conn.execute("DELETE FROM clip_text WHERE rowid = ?1", [i64::MIN])?;
    Ok(())
}

fn set_fewest_to_merge(conn: &Connection, segments: i32) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO clip_text (clip_text, rank) VALUES ('usermerge', ?1)",
        [segments],
    )?;
    Ok(())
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

// Tells `compact` that there is something to clean up. A change counts as one
// deleted clip: what was replaced is still in the log, and in the index if it
// was there.
pub(crate) fn count_deleted(conn: &Connection, clips: usize) -> rusqlite::Result<()> {
    count(conn, SCRUB_KEY, clips as i64)
}

// The same where nothing that was replaced is in the search index.
pub(crate) fn count_replaced(conn: &Connection) -> rusqlite::Result<()> {
    count(conn, REPLACED_KEY, 1)
}

fn count(conn: &Connection, key: &str, more: i64) -> rusqlite::Result<()> {
    conn.prepare_cached(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = value + excluded.value",
    )?
    .execute(params![key, more])?;
    Ok(())
}

fn meta(conn: &Connection, key: &str) -> rusqlite::Result<Option<i64>> {
    conn.prepare_cached("SELECT value FROM meta WHERE key = ?1")?
        .query_row([key], |r| r.get(0))
        .optional()
}

// Only a name that `set_aside` gives, and no folder in it: a backup from somebody
// else could otherwise lead to any file, on Windows also on another computer.
pub(crate) fn recovered(conn: &Connection) -> rusqlite::Result<Option<String>> {
    let name: Option<String> = conn
        .prepare_cached("SELECT value FROM meta WHERE key = ?1")?
        .query_row([RECOVERED_KEY], |r| r.get(0))
        .optional()?;
    Ok(name.filter(|name| {
        let path = Path::new(name);
        path.file_name() == Some(path.as_os_str()) && aside_name(path).is_some()
    }))
}

pub(crate) fn set_recovered(conn: &Connection, kept: Option<&Path>) -> rusqlite::Result<()> {
    // `set_aside` gives no name that is not text.
    let name = kept.and_then(|kept| kept.file_name()?.to_str());
    match name {
        Some(name) => set_meta(conn, RECOVERED_KEY, name),
        None => conn
            .execute("DELETE FROM meta WHERE key = ?1", [RECOVERED_KEY])
            .map(drop),
    }
}

pub(crate) fn set_meta(conn: &Connection, key: &str, value: impl ToSql) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        params![key, value],
    )?;
    Ok(())
}

pub(crate) fn index_clip(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    let seq = conn
        .prepare_cached("SELECT seq FROM clips WHERE id = ?1")?
        .query_row([id], |r| r.get(0))?;
    index_text(conn, seq, &searched_text(conn, id)?)
}

// Takes the text at a place in the list out of the search index. A clean-up is up
// to the caller, if the text is not to be found at another place.
pub(crate) fn unindex(conn: &Connection, seq: i64) -> rusqlite::Result<()> {
    // With a damaged index even preparing this can fail.
    if index_works(conn)?
        && conn
            .prepare_cached("DELETE FROM clip_text WHERE rowid = ?1")?
            .execute([seq])?
            > 0
    {
        count(conn, MARKS_KEY, 1)?;
    }
    Ok(())
}

// What searches find in a clip, read back from the tables, so that the index
// always holds what is stored. No search has the line break between two texts.
fn searched_text(conn: &Connection, id: i64) -> rusqlite::Result<String> {
    let title: Option<String> = conn
        .prepare_cached("SELECT title FROM clips WHERE id = ?1")?
        .query_row([id], |r| r.get(0))?;
    let mut texts = Vec::new();
    let mut add = |head: &[u8], is_files| {
        let seen = searched_texts(head, is_files).into_iter();
        texts.extend(seen.map(|(text, end)| one_space(&one_i(&text[..end]))));
    };
    add(title.unwrap_or_default().as_bytes(), false);
    let mut head = Vec::new();
    let mut blob = None;
    for name in INDEXED_FORMATS {
        let format: Option<i64> = conn
            .prepare_cached(
                "SELECT id FROM formats WHERE clip_id = ?1 AND original = 0 AND name = ?2",
            )?
            .query_row(params![id, name], |r| r.get(0))
            .optional()?;
        let Some(format) = format else {
            continue;
        };
        read_head(conn, &mut blob, format, HEAD_BYTES, &mut head)?;
        add(&head, name == "text/uri-list");
    }
    Ok(texts.join("\n"))
}

fn index_text(conn: &Connection, seq: i64, text: &str) -> rusqlite::Result<()> {
    unindex(conn, seq)?;
    if text.trim().is_empty() || !index_works(conn)? {
        return Ok(());
    }
    conn.prepare_cached("INSERT INTO clip_text (rowid, text) VALUES (?1, ?2)")?
        .execute(params![seq, text])?;
    Ok(())
}

// Changes whenever another connection has written something.
fn data_version(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("PRAGMA data_version", [], |r| r.get(0))
}

// Returns whether there was anything to merge.
fn merge(conn: &Connection, pages: i32) -> rusqlite::Result<bool> {
    let before = conn.total_changes();
    conn.prepare_cached("INSERT INTO clip_text (clip_text, rank) VALUES ('merge', ?1)")?
        .execute([pages])?;
    // FTS5 documents one change as "found nothing to merge".
    Ok(conn.total_changes() - before > 1)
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

// None stands for an error that the caller can go on after.
pub(crate) fn past<T>(
    known: fn(&rusqlite::Error) -> bool,
    done: Result<T, Error>,
) -> Result<Option<T>, Error> {
    match done {
        Err(Error::Db(e)) if known(&e) => Ok(None),
        done => done.map(Some),
    }
}

pub(crate) fn is_locked(e: &rusqlite::Error) -> bool {
    e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
}

pub(crate) fn is_damage(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    )
}

// Looks only at the start. To open the database would copy a log that lies
// beside the file into it.
pub(crate) fn is_plain(path: &Path) -> std::io::Result<bool> {
    let start = lock::start_of(path)?;
    Ok(start.is_empty() || start == PLAIN_START)
}

pub(crate) fn has_content(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|file| file.len() > 0)
}

// `is_plain` can still hold a history open that is about to be deleted, and it
// would take up its space until the program ends. A file with a second name is
// also the copy that somebody has made with it, so that one stays as it is.
#[cfg(unix)]
fn free_space(path: &Path) {
    use std::os::unix::fs::MetadataExt;
    if std::fs::symlink_metadata(path).is_ok_and(|file| file.is_file() && file.nlink() == 1)
        && let Ok(file) = std::fs::File::options().write(true).open(path)
    {
        let _ = file.set_len(0);
    }
}

pub(crate) fn set_aside(path: &Path, why: &str) -> std::io::Result<PathBuf> {
    let kept = free_name(path, why);
    move_aside(path, &kept)?;
    Ok(kept)
}

fn move_aside(path: &Path, kept: &Path) -> std::io::Result<()> {
    match move_history(path, kept, &ENDINGS)? {
        0 => Err(ErrorKind::NotFound.into()),
        _ => Ok(()),
    }
}

// `set_aside_with_key`, and a readable copy goes along.
fn make_room(path: &Path, why: &str) -> Result<Option<PathBuf>, Error> {
    let copy = lock::readable_copy(path)?;
    let kept = set_aside_with_key(path, why)?;
    if let Some(copy) = copy {
        // Only this copy can be left of the history.
        let name = kept.clone().unwrap_or_else(|| free_name(path, "kept"));
        take_along(&copy, &name)?;
    }
    Ok(kept)
}

// The opening that follows would delete the copy beside the new history. After a crash
// before this it becomes the history, and as the key file is still there, the next
// start asks: `NotEncrypted`.
fn take_along(copy: &Path, kept: &Path) -> std::io::Result<()> {
    lock::step(15);
    rename(copy, &with_ending(kept, READABLE))
}

// Takes the name that `set_aside` has given a history apart: that of the history,
// why it was set aside, and when. With `left` there are only files from beside it.
pub(crate) fn aside_name(kept: &Path) -> Option<(&str, &str, u128)> {
    let (rest, ms) = kept.file_name()?.to_str()?.rsplit_once('-')?;
    let (history, why) = rest.rsplit_once('.')?;
    let known = match why {
        // `free_name` goes on from the last time, so a number that is too long for one
        // must not count.
        "damaged" | "kept" | "left" => ms.len() <= TIME_DIGITS,
        // A person can have named a file of their own `before-update-20261226`.
        why => before_update::is_copy(why) && ms.len() == TIME_DIGITS,
    };
    let known = known && !history.is_empty() && ms.bytes().all(|b| b.is_ascii_digit());
    Some((history, why, ms.parse().ok().filter(|_| known)?))
}

// The name of the history that a readable copy has gone along with. None for any other
// file. A second copy has a name of its own, and then there is no such history.
pub(crate) fn readable_copy_of(path: &Path) -> Option<PathBuf> {
    let is_copy = path.extension() == Some(READABLE[1..].as_ref());
    is_copy.then(|| path.with_extension(""))
}

// If it is gone, those beside it may be left.
fn is_file_or_gone(path: &Path) -> std::io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(true),
        file => Ok(file?.is_file()),
    }
}

pub(crate) struct Aside {
    ms: u128,
    pub(crate) on_request: bool,
    pub(crate) path: PathBuf,
}

// Of the histories that were at `path`, the one that was set aside or copied last, if
// `counts` says yes to the reason.
pub(crate) fn last_aside(path: &Path, counts: fn(&str) -> bool) -> std::io::Result<Option<Aside>> {
    let (Some(folder), Some(history)) = (path.parent(), path.file_name().and_then(OsStr::to_str))
    else {
        return Ok(None);
    };
    let files = match std::fs::read_dir(folder) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        files => files?,
    };
    let mut asides = Vec::new();
    for file in files {
        let path = path.with_file_name(file?.file_name());
        if let Some((of, why, ms)) = aside_name(&path)
            && of == history
            && counts(why)
        {
            let on_request = why == "kept";
            asides.push(Aside {
                ms,
                on_request,
                path,
            });
        }
    }
    Ok(asides
        .into_iter()
        .max_by_key(|aside| (aside.ms, !aside.on_request)))
}

// Only this one can own what a crash has left at `path`. A copy has all its files.
fn last_set_aside(path: &Path) -> std::io::Result<Option<Aside>> {
    last_aside(path, |why| !before_update::is_copy(why))
}

// None as well if the last one was set aside on request.
fn last_damaged(path: &Path) -> std::io::Result<Option<PathBuf>> {
    let last = last_set_aside(path)?.filter(|last| !last.on_request);
    Ok(last.map(|last| last.path))
}

// What a new history has to name: for when the last start ended before it had made
// one, or when something else has removed the history and only a copy is left of it.
fn last_left(path: &Path) -> std::io::Result<Option<PathBuf>> {
    let last = last_aside(path, |_| true)?.filter(|last| !last.on_request);
    Ok(last.map(|last| last.path))
}

// What belongs to a history has to stay when the history itself is missing or
// empty, for example after a crash in the middle of `move_history`. SQLite would
// delete the log, and the key would be taken for one of the new history.
pub(crate) fn keep_leftovers(path: &Path) -> std::io::Result<()> {
    let there = |ending: &&str| with_ending(path, ending).exists();
    let mut left: Vec<&str> = ENDINGS[1..].iter().copied().filter(there).collect();
    if left.is_empty() {
        return Ok(());
    }
    let to = match std::fs::metadata(path) {
        Ok(file) if file.len() > 0 => return Ok(()),
        Ok(_) => {
            // Another process may be creating the history. It has a journal then.
            left.retain(|ending| *ending != "-journal");
            None
        }
        Err(e) if e.kind() == ErrorKind::NotFound => last_set_aside(path)?
            .filter(|last| left.iter().all(|ending| belongs_to(last, path, ending))),
        Err(e) => return Err(e),
    };
    let to = to.map_or_else(|| free_name(path, "left"), |last| last.path);
    move_history(path, &to, &left).map(drop)
}

// Whether a crash can have left this file behind while the history was renamed.
// One that was written later belongs to a history that something else removed,
// unless the clock was set back in between. It gets a name of its own then.
fn belongs_to(last: &Aside, path: &Path, ending: &str) -> bool {
    let written = std::fs::metadata(with_ending(path, ending)).and_then(|file| file.modified());
    let before = |at: SystemTime| {
        at.duration_since(UNIX_EPOCH)
            .is_ok_and(|at| at.as_millis() <= last.ms)
    };
    written.is_ok_and(before) && !with_ending(&last.path, ending).exists()
}

// Makes room for a backup or a new history with the same key. So the key file
// stays, and a copy goes with the old history. Returns where that is, if there was one.
//
// The history itself is the only file that is renamed, and it goes once all the
// others have their new name as well. So a crash at any point leaves it either
// where it was or complete in its new place.
pub(crate) fn set_aside_with_key(path: &Path, why: &str) -> std::io::Result<Option<PathBuf>> {
    let there = has_content(path);
    let mut beside = vec!["-wal", "-journal", ".key"];
    beside.retain(|ending| with_ending(path, ending).exists());
    // As in `keep_leftovers`.
    let last = last_set_aside(path)?
        .filter(|last| !there && beside.iter().all(|ending| belongs_to(last, path, ending)));
    if !there && last.is_none() && beside.iter().all(|ending| *ending == ".key") {
        return Ok(None);
    }
    let kept = match last {
        Some(last) => last.path,
        None => free_name(path, if there { why } else { "left" }),
    };
    let copied = beside.iter().try_for_each(|ending| {
        lock::step(12);
        copy(&with_ending(path, ending), &with_ending(&kept, ending))
    });
    lock::step(13);
    let moved = copied.and_then(|()| match there {
        true => rename(path, &kept),
        false => Ok(()),
    });
    if let Err(e) = moved {
        for ending in beside {
            let _ = std::fs::remove_file(with_ending(&kept, ending));
        }
        return Err(e);
    }
    // SQLite would replay what is still here into the new history.
    for ending in ["-wal", "-shm", "-journal"] {
        lock::step(14);
        remove(&with_ending(path, ending))?;
    }
    Ok(there.then_some(kept))
}

// A second name does, and needs no space. Not every drive has that.
pub(crate) fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    if std::fs::hard_link(from, to).is_err() {
        std::fs::copy(from, to)?;
        std::fs::OpenOptions::new()
            .write(true)
            .open(to)?
            .sync_all()?;
    }
    Ok(())
}

fn remove(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

// The times tell in which order histories were set aside and copied, so none is before
// one that lies there already. The clock can have been set back.
pub(crate) fn free_name(path: &Path, why: &str) -> PathBuf {
    let there = before_update::asides(path).unwrap_or_default();
    let last = there.iter().filter_map(|aside| aside.made).max();
    let mut ms = now_ms().max(last.map_or(0, |last| last as i64 + 1));
    loop {
        let name = with_ending(path, &format!(".{why}-{ms:0TIME_DIGITS$}"));
        let mut endings = ENDINGS.iter().chain(&[READABLE]);
        if endings.all(|e| !with_ending(&name, e).exists()) {
            return name;
        }
        ms += 1;
    }
}

// The files beside the history go with it. The new database would throw away or
// replay a log that belongs to the old one, and without its key file an encrypted
// history is lost. Returns how many files there were.
pub(crate) fn move_history(from: &Path, to: &Path, endings: &[&str]) -> std::io::Result<usize> {
    let mut moved = Vec::new();
    for ending in endings {
        let (old, new) = (with_ending(from, ending), with_ending(to, ending));
        match rename(&old, &new) {
            Ok(()) => {
                moved.push((old, new));
                lock::step(21);
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => {
                for (old, new) in moved {
                    let _ = rename(&new, &old);
                }
                return Err(e);
            }
        }
    }
    Ok(moved.len())
}

// On Windows a virus scanner, for one, can hold a file for a moment.
pub(crate) fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    retry(|| std::fs::rename(from, to).map(Some))
}

pub(crate) fn with_ending(path: &Path, ending: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(ending);
    name.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Checked;
    use crate::clip::plain_text;
    use rusqlite::functions::FunctionFlags;
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
    use std::process::{Command, Stdio};
    use std::rc::Rc;
    use std::sync::Arc;
    use std::{env, fs, thread};

    #[test]
    fn the_copy_gets_its_name_when_the_layout_is_changed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let conn = Connection::open(&path).unwrap();
        let folder = dir.path().to_owned();
        conn.create_scalar_function("look", 0, FunctionFlags::empty(), move |_| {
            let names = std::fs::read_dir(&folder).unwrap();
            let mut names: Vec<_> = names.map(|f| f.unwrap().file_name()).collect();
            names.sort();
            Ok(format!("{names:?}"))
        })
        .unwrap();
        let changes = [
            "CREATE TABLE meta (key, value); CREATE TABLE seen (files)",
            "INSERT INTO seen SELECT look()",
        ];
        migrate(&conn, &changes[..1], None).unwrap();
        let (_, copy) = migrate(&conn, &changes, None).unwrap();
        assert!(copy.unwrap().exists());
        let seen: String = conn
            .query_row("SELECT files FROM seen", [], |r| r.get(0))
            .unwrap();
        // The other is the journal, which this history has in place of a log.
        assert_eq!(seen.matches("before-").count(), 1, "{seen}");
        assert!(seen.contains("before-unfinished-update-"), "{seen}");
    }

    #[test]
    fn an_update_leaves_the_copy_of_a_history_that_was_damaged_in_an_earlier_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let conn = Connection::open(&path).unwrap();
        let changes = ["CREATE TABLE meta (key, value)", "CREATE TABLE more (x)"];
        migrate(&conn, &changes[..1], None).unwrap();
        let [only_good_one, of_this_one] = [5, 7].map(|made| {
            let copy = with_ending(&path, &format!(".before-unfinished-update-{made:013}"));
            std::fs::write(&copy, "").unwrap();
            copy
        });
        std::fs::write(with_ending(&path, ".damaged-6"), "").unwrap();
        migrate(&conn, &changes, None).unwrap();
        assert!(only_good_one.exists() && of_this_one.exists());
    }

    // As a virus scanner does.
    #[test]
    fn a_copy_of_which_a_file_was_taken_away_stops_the_update() {
        for taken in ["", "-wal", ".key"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("clips.db");
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "journal_mode", "WAL").unwrap();
            std::fs::write(with_ending(&path, ".key"), "").unwrap();
            let history = path.clone();
            conn.create_scalar_function("take_away", 0, FunctionFlags::empty(), move |_| {
                let copy = before_update::asides(&history).unwrap().remove(0);
                std::fs::remove_file(with_ending(&copy.path, taken)).unwrap();
                Ok(0)
            })
            .unwrap();
            let changes = [
                "CREATE TABLE seen (files)",
                "INSERT INTO seen SELECT take_away()",
            ];
            migrate(&conn, &changes[..1], None).unwrap();
            let changed = migrate(&conn, &changes, None);
            assert!(matches!(changed, Err(Error::NotCopied(_))), "{taken}");
            assert_eq!(schema_version(&conn, &changes).unwrap(), 1);
            assert!(before_update::asides(&path).unwrap().is_empty(), "{taken}");
        }
    }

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
    fn a_folder_that_cannot_be_read_is_not_an_empty_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        assert!(last_aside(&file.join("clips.db"), |_| true).is_err());
        let missing = last_aside(&dir.path().join("missing/clips.db"), |_| true);
        assert!(missing.unwrap().is_none());
    }

    #[cfg(windows)]
    #[test]
    fn a_history_that_somebody_holds_for_a_moment_is_still_moved() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        drop(Store::open(&path).unwrap());
        // Others can read it meanwhile, but not give it another name.
        let mut hold = std::fs::OpenOptions::new();
        let held = hold.read(true).share_mode(1).open(&path).unwrap();
        let letting_go = thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        let kept = Store::set_aside(&path).unwrap();
        letting_go.join().unwrap();
        assert!(kept.exists() && !path.exists());
    }

    #[test]
    fn copying_the_log_empties_the_cache_of_the_drive() {
        let mut store = Store::in_memory().unwrap();
        let on: i64 = store
            .conn
            .raw()
            .query_row("PRAGMA checkpoint_fullfsync", [], |r| r.get(0))
            .unwrap();
        assert_eq!(on, 1);
    }

    const PASSWORD: &str = "correct horse";
    const CLIPS: usize = 30;

    fn clip(text: &str) -> Capture {
        Capture {
            formats: vec![plain_text(text)],
            source_app: None,
            at: 1,
            origin: Origin::default(),
        }
    }

    fn previews(store: &Store) -> Vec<String> {
        let rows = store.recent(1000, None).unwrap();
        rows.into_iter().map(|row| row.preview).collect()
    }

    fn files_in(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        let files = fs::read_dir(dir).unwrap().map(|file| {
            let file = file.unwrap();
            let name = file.file_name().into_string().unwrap();
            (name, fs::read(file.path()).unwrap_or_default())
        });
        files.filter(|(name, _)| !name.ends_with(".lock")).collect()
    }

    // What a crash leaves of a history with a clip that is only in its log.
    fn after_a_crash(encrypted: bool) -> BTreeMap<String, Vec<u8>> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let mut store = Store::open(&path).unwrap().store;
        for i in 1..CLIPS {
            store.add(&clip(&format!("clip {i}"))).unwrap();
        }
        if encrypted {
            assert!(store.encrypt(PASSWORD).refused.is_none());
        }
        store.add(&clip("only in the log")).unwrap();
        let mut files = files_in(dir.path());
        files.remove("clips.db-shm");
        files
    }

    // What the killed program works on.
    fn work(what: &str, path: &Path) {
        match what {
            "encrypt" => {
                let mut store = Store::open(path).unwrap().store;
                let done = store.encrypt(PASSWORD);
                assert!(done.refused.is_none(), "{:?}", done.refused);
            }
            "decrypt" => {
                let key = lock::unlock(path, PASSWORD).unwrap();
                let mut store = Store::open_with(path, &key).unwrap().store;
                let done = store.decrypt();
                assert!(done.refused.is_none(), "{:?}", done.refused);
            }
            _ => {
                let key = lock::unlock(path, PASSWORD).unwrap();
                Store::start_anew(path, &key).unwrap();
            }
        }
    }

    #[test]
    fn the_program_that_is_killed() {
        let Ok(what) = env::var("HOARDLING_WORK") else {
            return;
        };
        let at: usize = env::var("HOARDLING_STEP").unwrap().parse().unwrap();
        let steps = Cell::new(0);
        lock::MEANWHILE.set(Box::new(move |step| {
            steps.set(steps.get() + 1);
            if steps.get() == at {
                println!("\nat step {step}");
                loop {
                    thread::park();
                }
            }
        }));
        work(&what, Path::new(&env::var("HOARDLING_PATH").unwrap()));
    }

    // Kills it at its step number `at`. Returns which one of the code that was, or none if the
    // work was done before.
    fn killed(what: &str, path: &Path, at: usize) -> Option<String> {
        let mut program = Command::new(env::current_exe().unwrap())
            .args(["--exact", "store::tests::the_program_that_is_killed"])
            .arg("--nocapture")
            .env("HOARDLING_WORK", what)
            .env("HOARDLING_STEP", at.to_string())
            .env("HOARDLING_PATH", path)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let lines = BufReader::new(program.stdout.take().unwrap()).lines();
        let step = lines
            .map_while(Result::ok)
            .find_map(|line| Some(line.strip_prefix("at step ")?.to_owned()));
        if step.is_some() {
            program.kill().unwrap();
        }
        assert_eq!(
            program.wait().unwrap().success(),
            step.is_none(),
            "{what} {at}"
        );
        step
    }

    fn lay_out(files: &BTreeMap<String, Vec<u8>>, dir: &Path) -> PathBuf {
        for (name, bytes) in files {
            fs::write(dir.join(name), bytes).unwrap();
        }
        dir.join("clips.db")
    }

    fn open_any(path: &Path) -> Store {
        match Store::open(path) {
            Err(Error::NeedsPassword { .. }) => {
                let key = lock::unlock(path, PASSWORD).unwrap();
                let opened = Store::open_with(path, &key).unwrap();
                assert_eq!(opened.plain_copy, None);
                opened.store
            }
            Err(Error::NotEncrypted { .. }) => {
                lock::stay_readable(path).unwrap();
                Store::open(path).unwrap().store
            }
            opened => opened.unwrap().store,
        }
    }

    #[test]
    fn a_change_that_is_killed_loses_no_clip() {
        for (what, on) in [("encrypt", true), ("decrypt", false)] {
            let files = after_a_crash(!on);
            let mut seen = Vec::new();
            for at in 1.. {
                let dir = tempfile::tempdir().unwrap();
                let path = lay_out(&files, dir.path());
                let step = killed(what, &path, at);
                let store = open_any(&path);
                let clips = previews(&store);
                assert_eq!(clips.len(), CLIPS, "{what} {step:?}");
                assert_eq!(clips[0], "only in the log", "{what} {step:?}");
                let encrypted = store.key().is_some();
                drop(store);
                let left: Vec<String> = files_in(dir.path()).into_keys().collect();
                // A key file that was not used yet has another name now.
                let (history, key) = left.split_first().unwrap();
                assert_eq!(history, "clips.db");
                let known = match key {
                    [] => !encrypted,
                    [key] => key == "clips.db.key" || !encrypted && key.contains(".key.old-"),
                    _ => false,
                };
                assert!(known, "{step:?}: {left:?}");
                let Some(step) = step else {
                    assert_eq!(encrypted, on);
                    break;
                };
                seen.push(step);
                // The change can be made after all.
                if encrypted != on {
                    work(what, &path);
                    let store = open_any(&path);
                    assert_eq!(store.key().is_some(), on);
                    assert_eq!(previews(&store), clips);
                }
            }
            for step in ["1", "2", "3", "4", "5"] {
                assert!(seen.iter().any(|s| s == step), "{what}: {seen:?}");
            }
        }
    }

    // Until the new history is there, and afterwards, the old one is whole in one place.
    #[test]
    fn a_new_history_that_is_killed_while_it_starts_loses_no_clip() {
        let files = after_a_crash(true);
        let mut damaged = files.clone();
        damaged.get_mut("clips.db").unwrap()[..4096].fill(0xa5);
        let log = damaged.get_mut("clips.db-wal").unwrap();
        // The first page is in the log too, and counts more than the one in the history.
        log.clear();
        log.extend(b"not a log, but it has to stay as well");
        let mut gone = files.clone();
        gone.remove("clips.db");
        for (what, files) in [("damaged", damaged), ("gone", gone)] {
            let mut seen = Vec::new();
            for at in 1.. {
                let dir = tempfile::tempdir().unwrap();
                let path = lay_out(&files, dir.path());
                let step = killed("anew", &path, at);
                let whole = |now: &BTreeMap<String, Vec<u8>>| {
                    let places = now.keys().filter_map(|name| name.strip_suffix(".key"));
                    places.into_iter().any(|place| {
                        files.iter().all(|(name, bytes)| {
                            let ending = name.strip_prefix("clips.db").unwrap();
                            now.get(&format!("{place}{ending}")) == Some(bytes)
                        })
                    })
                };
                let now = files_in(dir.path());
                assert!(whole(&now), "{what} {step:?}: {:?}", now.keys());
                assert!(now["clips.db.key"] == files["clips.db.key"]);

                // The next start, where the person has to choose again if it was too early.
                let key = lock::unlock(&path, PASSWORD).unwrap();
                let mut store = Store::start_anew(&path, &key).unwrap().store;
                assert!(previews(&store).is_empty());
                store.add(&clip("fresh")).unwrap();
                drop(store);
                assert_eq!(previews(&open_any(&path)), ["fresh"]);
                let now = files_in(dir.path());
                assert!(whole(&now), "{what} {step:?}: {:?}", now.keys());
                let Some(step) = step else {
                    break;
                };
                seen.push(step);
            }
            for step in ["11", "12", "13", "14"] {
                assert!(seen.iter().any(|s| s == step), "{what}: {seen:?}");
            }
        }
    }

    // On Windows it can be open in another program.
    #[test]
    fn the_old_history_that_cannot_be_deleted_is_told_after_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let old = with_ending(&path, ".old");
        let stays = old.clone();
        lock::MEANWHILE.set(Box::new(move |at| {
            // A folder cannot be deleted like a file.
            if at == 5 {
                fs::remove_file(&stays).unwrap();
                fs::create_dir(&stays).unwrap();
            }
        }));
        let mut store = Store::open(&path).unwrap().store;
        let done = store.encrypt(PASSWORD);
        assert!(done.refused.is_none(), "{:?}", done.refused);
        assert_eq!(done.plain_copy, Some(old.clone()));
        fs::remove_dir(&old).unwrap();
        // Nothing that is left after this one can be read by others.
        let done = store.decrypt();
        lock::MEANWHILE.set(Box::new(|_| {}));
        assert!(done.refused.is_none(), "{:?}", done.refused);
        assert_eq!(done.plain_copy, None);
    }

    // The key can be the only one left, because the key file is lost by then.
    #[test]
    fn a_history_that_stays_closed_after_a_change_can_be_opened_with_the_same_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let mut store = Store::open(&path).unwrap().store;
        store.set_max_clip_bytes(5000);
        store.add(&clip("kept")).unwrap();
        for encrypts in [true, false, true] {
            let other = Rc::new(RefCell::new(None));
            let (file, holder) = (path.clone(), other.clone());
            lock::MEANWHILE.set(Box::new(move |at| {
                // The change is made, and another program is faster.
                if at == 11 && holder.borrow().is_none() {
                    let conn = Connection::open(&file).unwrap();
                    if encrypts {
                        let key = lock::unlock(&file, PASSWORD).unwrap();
                        key.apply(&conn).unwrap();
                        fs::remove_file(with_ending(&file, ".key")).unwrap();
                    }
                    conn.execute_batch("BEGIN EXCLUSIVE").unwrap();
                    holder.replace(Some(conn));
                }
            }));
            let done = if encrypts {
                store.encrypt(PASSWORD)
            } else {
                store.decrypt()
            };
            lock::MEANWHILE.set(Box::new(|_| {}));
            assert!(done.refused.is_none(), "{:?}", done.refused);
            let busy = |e: Option<Error>| matches!(e, Some(Error::Lock(LockError::Busy)));
            assert!(busy(done.closed), "{encrypts}");
            assert!(busy(store.open_again().err()), "{encrypts}");
            assert!(store.add(&clip("nowhere")).is_err());

            drop(other.take());
            // A drive without hard links can lose the name of the history in a change.
            fs::rename(&path, with_ending(&path, ".old")).unwrap();
            assert!(store.add(&clip("nowhere")).is_err());
            store.open_again().unwrap();
            store.open_again().unwrap();
            assert_eq!(store.key().is_some(), encrypts);
            assert_eq!(lock::is_encrypted(&path).unwrap(), encrypts);
            assert_eq!(previews(&store), ["kept"]);
            let long = store.add(&clip(&"x".repeat(5001))).unwrap();
            assert_eq!(long, Added::TooLarge);
        }
    }

    fn key_file_of_another_history() -> Vec<u8> {
        after_a_crash(true).remove("clips.db.key").unwrap()
    }

    // On Windows a virus scanner can hold the unfinished copy.
    #[test]
    fn a_key_file_that_got_its_name_back_is_not_deleted_at_the_next_start() {
        let other = key_file_of_another_history();
        let mut files = after_a_crash(false);
        files.insert("clips.db.key".into(), other.clone());
        let dir = tempfile::tempdir().unwrap();
        let path = lay_out(&files, dir.path());
        let new = with_ending(&path, ".new");
        let held = new.clone();
        lock::MEANWHILE.set(Box::new(move |step| {
            if step == 1 {
                // A folder cannot be deleted like a file.
                fs::create_dir(&held).unwrap();
            }
        }));
        let refused = lock::encrypt(&path, PASSWORD).err();
        lock::MEANWHILE.set(Box::new(|_| {}));
        assert!(refused.is_some());
        assert!(files_in(dir.path())["clips.db.key"] == other);

        let opened = Store::open(&path).err();
        let kept = files_in(dir.path()).into_values().any(|file| file == other);
        assert!(kept, "the only key of another history is gone");
        assert!(
            matches!(opened, Some(Error::NotEncrypted { .. })),
            "{opened:?}"
        );
    }

    // What a crash at each step of a change would leave.
    fn at_each_step(path: &Path, change: impl FnOnce()) -> Vec<(u8, BTreeMap<String, Vec<u8>>)> {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let (steps, dir) = (seen.clone(), path.parent().unwrap().to_owned());
        lock::MEANWHILE.set(Box::new(move |step| {
            let mut files = files_in(&dir);
            files.remove("clips.db-shm");
            steps.borrow_mut().push((step, files));
        }));
        change();
        lock::MEANWHILE.set(Box::new(|_| {}));
        seen.take()
    }

    // The page "This history is not encrypted" was there, and the person chose "Encrypt it".
    #[test]
    fn a_readable_history_beside_a_key_file_is_not_opened_unasked_after_a_crash_in_encrypt() {
        let other = key_file_of_another_history();
        let mut files = after_a_crash(false);
        files.insert("clips.db.key".into(), other.clone());
        let dir = tempfile::tempdir().unwrap();
        let path = lay_out(&files, dir.path());
        let steps = at_each_step(&path, || drop(lock::encrypt(&path, PASSWORD).unwrap()));
        let mut unasked = Vec::new();
        for (step, files) in steps {
            let dir = tempfile::tempdir().unwrap();
            let path = lay_out(&files, dir.path());
            if Store::open(&path).is_ok() {
                unasked.push(step);
            }
            let kept = files_in(dir.path()).into_values().any(|file| file == other);
            assert!(kept, "step {step}: the other key file is gone");
        }
        assert_eq!(
            unasked, [0; 0],
            "opened without a word after a crash at these steps"
        );
    }

    // The page for a lost key file says: turn the encryption off now.
    #[test]
    fn a_readable_copy_with_all_clips_is_not_deleted_while_nothing_else_opens() {
        let dir = tempfile::tempdir().unwrap();
        let path = lay_out(&after_a_crash(true), dir.path());
        let mut store = open_any(&path);
        fs::remove_file(with_ending(&path, ".key")).unwrap();
        let steps = at_each_step(&path, || assert!(store.decrypt().refused.is_none()));
        let mut lost = Vec::new();
        for (step, files) in steps {
            // Before these the copy was not written yet, and the key was only in memory.
            if ![2, 3, 4].contains(&step) {
                continue;
            }
            let dir = tempfile::tempdir().unwrap();
            let path = lay_out(&files, dir.path());
            let clips = {
                match Store::open(&path) {
                    Err(Error::NeedsPassword { plain_copy, .. }) => {
                        assert!(plain_copy.is_some());
                        assert!(lock::unlock(&path, PASSWORD).is_err());
                        // "Start a new history", as section 3 of the report says.
                        let _ = lock::clean_up(&path).unwrap();
                        let kept = Store::set_aside(&path).unwrap();
                        let mut store = Store::open(&path).unwrap().store;
                        assert!(previews(&store).is_empty());
                        let copy = with_ending(&kept, ".readable");
                        // At step 2 it was not finished, and only a rescue opens such a one.
                        let mut rescue = crate::Rescue::open(&copy, &store).unwrap();
                        while rescue.step(&mut store).unwrap() {}
                        previews(&store).len()
                    }
                    opened => previews(&opened.unwrap().store).len(),
                }
            };
            if clips != CLIPS {
                lost.push((
                    step,
                    clips,
                    files_in(dir.path()).into_keys().collect::<Vec<_>>(),
                ));
            }
        }
        assert!(lost.is_empty(), "{lost:?}");
    }

    // In a power cut, pages that were not flushed can be lost.
    #[test]
    fn a_copy_that_was_neither_checked_nor_flushed_does_not_count_as_finished() {
        let dir = tempfile::tempdir().unwrap();
        let path = lay_out(&after_a_crash(true), dir.path());
        let mut store = open_any(&path);
        fs::remove_file(with_ending(&path, ".key")).unwrap();
        let steps = at_each_step(&path, || assert!(store.decrypt().refused.is_none()));
        for (at, finished) in [(2, false), (3, true)] {
            let (_, files) = steps.iter().find(|(step, _)| *step == at).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let path = lay_out(files, dir.path());
            assert_eq!(lock::complete_copy(&path).is_some(), finished, "step {at}");
            assert_eq!(
                lock::use_readable_copy(&path).is_ok(),
                finished,
                "step {at}"
            );
        }
    }

    // Whoever reads a damaged page has to open the history again. SQLite begins at the end of a table.
    #[test]
    fn a_check_that_is_to_stop_does_not_go_to_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let path = lay_out(&after_a_crash(true), dir.path());
        let mut store = open_any(&path);
        // SQLite looks after every 1000 pages.
        let many = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000)
            INSERT INTO formats (clip_id, name, data) SELECT 1, i, zeroblob(3000) FROM n";
        store.conn.raw().execute_batch(many).unwrap();
        let first = "SELECT pageno FROM dbstat WHERE name = 'formats' AND pagetype = 'leaf'
            ORDER BY path LIMIT 1";
        let first: i64 = store.conn.raw().query_row(first, [], |r| r.get(0)).unwrap();
        drop(store);
        let mut file = fs::File::options().write(true).open(&path).unwrap();
        file.seek(SeekFrom::Start((first as u64 - 1) * 4096))
            .unwrap();
        file.write_all(&[0xa5; 4096]).unwrap();
        drop(file);
        let store = open_any(&path);
        let opened = store.conn.times_opened();
        assert_eq!(
            store.check(&Arc::new(true.into())).unwrap(),
            Checked::Interrupted
        );
        assert_eq!(store.conn.times_opened(), opened);
        store.check(&Arc::default()).unwrap();
        assert!(store.conn.times_opened() > opened);
    }

    // The history that goes has a clip that is only in its log.
    #[test]
    fn a_crash_in_a_restore_loses_neither_history() {
        let readable = a_finished_copy();
        for (present, past) in [(false, false), (false, true), (true, true)] {
            let place = tempfile::tempdir().unwrap();
            let backup = place.path().join("backup.db");
            let mut store = Store::open(&backup).unwrap().store;
            store.add(&clip("in the backup")).unwrap();
            if past {
                assert!(store.encrypt("another").refused.is_none());
            }
            drop(store);
            let dir = tempfile::tempdir().unwrap();
            let before = after_a_crash(present);
            let path = lay_out(&before, dir.path());
            let mut keys = Vec::new();
            if past {
                keys.push(lock::unlock(&backup, "another").unwrap());
            }
            if present {
                keys.push(lock::unlock(&path, PASSWORD).unwrap());
                fs::write(with_ending(&path, ".new"), &readable).unwrap();
            }
            let unlock = keys.first().map(crate::Unlock::Key);
            let steps = at_each_step(&path, || {
                let _ = crate::restore(&backup, unlock, &path).unwrap();
            });
            let mut seen: Vec<u8> = steps.iter().map(|(step, _)| *step).collect();
            seen.dedup();
            assert_eq!(seen, [19, 18, 16, 17, 21, 20], "{present} {past}");

            let open = |path: &Path| match Store::open(path) {
                Err(Error::NeedsPassword { .. }) => {
                    let fits = |key: &DbKey| lock::unlock_with_login(path, key.bytes()).ok();
                    let key = keys.iter().find_map(fits).unwrap();
                    Store::open_with(path, &key).unwrap().store
                }
                opened => opened.unwrap().store,
            };
            for (at, (step, files)) in steps.iter().enumerate() {
                let what = format!("{present} {past} {at} {step}");
                let dir = tempfile::tempdir().unwrap();
                let path = lay_out(files, dir.path());
                // The times tell which history a log belongs to.
                for (name, bytes) in files {
                    if before.values().any(|old| old == bytes) {
                        let file = fs::File::options().write(true).open(dir.path().join(name));
                        file.unwrap().set_modified(UNIX_EPOCH).unwrap();
                    }
                }
                let mut clips = previews(&open(&path));
                let left = files_in(dir.path());
                assert!(!left.keys().any(|name| name.contains("restore")), "{what}");
                if clips == ["in the backup"] {
                    let is_kept = |name: &&String| {
                        aside_name(Path::new(name)).is_some_and(|(_, why, _)| why == "kept")
                    };
                    let kept = left
                        .keys()
                        .find(is_kept)
                        .unwrap_or_else(|| panic!("{what}"));
                    clips = previews(&open(&dir.path().join(kept)));
                    let copy = left.values().any(|file| *file == readable);
                    assert_eq!(copy, present, "{what}");
                }
                assert_eq!(clips.len(), CLIPS, "{what}");
                assert_eq!(clips[0], "only in the log", "{what}");
            }
        }
    }

    // The key file is lost and the history gone, and nobody but this copy has the clips.
    #[test]
    fn a_crash_in_a_restore_does_not_cost_an_unfinished_copy() {
        let mut readable = a_finished_copy();
        // The version comes last.
        readable[60..64].fill(0);
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("backup.db");
        let mut store = Store::open(&backup).unwrap().store;
        store.add(&clip("in the backup")).unwrap();
        assert!(store.encrypt(PASSWORD).refused.is_none());
        let key = store.key().unwrap().copy();
        drop(store);
        let path = dir.path().join("clips.db");
        fs::write(with_ending(&path, ".new"), &readable).unwrap();
        let steps = at_each_step(&path, || {
            crate::restore(&backup, Some(crate::Unlock::Key(&key)), &path).unwrap();
        });
        assert!(steps.iter().any(|(step, _)| *step == 18));
        for (step, files) in steps {
            let dir = tempfile::tempdir().unwrap();
            let path = lay_out(&files, dir.path());
            // Twice, because the copy goes once the key has opened the history.
            for _ in 0..2 {
                let said = Store::open(&path).err();
                if matches!(said, Some(Error::NeedsPassword { .. })) {
                    drop(Store::open_with(&path, &key).unwrap());
                }
            }
            let left = files_in(dir.path());
            assert!(
                left.values().any(|file| *file == readable),
                "step {step}: {:?}",
                left.keys()
            );
        }
    }

    // As `decrypt` leaves it.
    fn a_finished_copy() -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        let path = lay_out(&after_a_crash(false), dir.path());
        drop(open_any(&path));
        fs::read(&path).unwrap()
    }

    // The key file is lost, so the copy is all that anybody can still read.
    #[test]
    fn the_readable_copy_is_named_after_a_crash_while_it_is_set_aside() {
        let readable = a_finished_copy();
        let dir = tempfile::tempdir().unwrap();
        let path = lay_out(&after_a_crash(true), dir.path());
        drop(open_any(&path));
        fs::remove_file(with_ending(&path, ".key")).unwrap();
        fs::write(with_ending(&path, ".new"), &readable).unwrap();
        let steps = at_each_step(&path, || drop(Store::set_aside(&path).unwrap()));
        let assert_named = |path: &Path, what: &str| match Store::open(path).err() {
            Some(Error::NeedsPassword {
                plain_copy: Some(copy),
                ..
            }) => assert!(fs::read(copy).unwrap() == readable, "{what}"),
            said => panic!("{what}: {said:?}"),
        };
        assert!(steps.iter().any(|(step, _)| *step == 17));
        // After the last one a new history can start.
        for (step, files) in steps.into_iter().filter(|(step, _)| *step != 21) {
            let dir = tempfile::tempdir().unwrap();
            assert_named(&lay_out(&files, dir.path()), &format!("step {step}"));
        }
        // The key file goes last, and this one is damaged.
        fs::write(with_ending(&path, ".key"), "rubbish").unwrap();
        assert_named(&path, "only the key file is left");
    }

    #[test]
    fn a_crash_while_a_history_is_set_aside_with_its_readable_copy_loses_neither() {
        let readable = a_finished_copy();
        for ending in [".new", ".old"] {
            for anew in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let path = lay_out(&after_a_crash(true), dir.path());
                drop(open_any(&path));
                fs::write(with_ending(&path, ending), &readable).unwrap();
                fs::write(with_ending(&path, ".key"), key_file_of_another_history()).unwrap();
                let key = lock::unlock(&path, PASSWORD).unwrap();
                let steps = at_each_step(&path, || match anew {
                    false => drop(Store::set_aside(&path).unwrap()),
                    true => drop(Store::start_anew(&path, &key).unwrap()),
                });
                let between = if anew { 15 } else { 17 };
                assert!(steps.iter().any(|(step, _)| *step == between));
                for (step, files) in steps {
                    let dir = tempfile::tempdir().unwrap();
                    let path = lay_out(&files, dir.path());
                    let said = Store::open(&path).err();
                    if anew {
                        assert!(said.is_some(), "{ending} {step}");
                    } else if step != 21 {
                        // It is still in its place, and nothing readable has taken that.
                        assert!(
                            matches!(said, Some(Error::NeedsPassword { .. })),
                            "{ending} {step}"
                        );
                        assert!(lock::is_encrypted(&path).unwrap(), "{ending} {step}");
                    }
                    let left: Vec<_> = files_in(dir.path()).into_values().collect();
                    assert!(left.contains(&readable), "{ending} {anew} {step}");
                    let is_encrypted = |file: &Vec<u8>| {
                        file.len() >= 4096 && file[..16] != *PLAIN_START && file[..16] != [0; 16]
                    };
                    assert!(left.iter().any(is_encrypted), "{ending} {anew} {step}");
                }
            }
        }
    }

    #[test]
    fn a_crash_while_a_history_is_set_aside_but_its_key_lets_nobody_begin_a_readable_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = lay_out(&after_a_crash(true), dir.path());
        drop(open_any(&path));
        let steps = at_each_step(&path, || drop(Store::set_aside_but_key(&path).unwrap()));
        let is_gone = |files: &BTreeMap<_, _>| !files.contains_key("clips.db");
        assert!(steps.iter().any(|(_, files)| is_gone(files)));
        for (step, files) in steps {
            let dir = tempfile::tempdir().unwrap();
            let path = lay_out(&files, dir.path());
            let said = Store::open(&path).err();
            let asks = matches!(said, Some(Error::NeedsPassword { .. }));
            assert!(asks, "{step}: {said:?}");
            let mut there = files_in(dir.path()).into_keys();
            let old = match is_gone(&files) {
                true => there.find(|name| aside_name(Path::new(name)).is_some()),
                false => Some("clips.db".into()),
            };
            let old = open_any(&dir.path().join(old.unwrap()));
            assert_eq!(previews(&old).len(), CLIPS, "{step}");
        }
    }

    #[test]
    fn a_history_that_cannot_be_set_aside_with_its_readable_copy_stays_as_it_is() {
        for fails_at in [16, 17] {
            let dir = tempfile::tempdir().unwrap();
            let path = lay_out(&after_a_crash(true), dir.path());
            drop(open_any(&path));
            fs::remove_file(with_ending(&path, ".key")).unwrap();
            let copy = with_ending(&path, ".new");
            Connection::open(&copy)
                .unwrap()
                .execute_batch("CREATE TABLE t (x); PRAGMA user_version = 1")
                .unwrap();
            let before = files_in(dir.path());
            let (folder, new) = (dir.path().to_owned(), copy.clone());
            lock::MEANWHILE.set(Box::new(move |step| {
                if step == 16 && fails_at == 16 {
                    // Then there is nothing to rename.
                    fs::remove_file(&new).unwrap();
                }
                if step == 17 && fails_at == 17 {
                    // The history cannot get the name of a folder.
                    let mut files = fs::read_dir(&folder).unwrap().map(|f| f.unwrap().path());
                    let along = files.find(|f| f.extension().is_some_and(|e| e == "readable"));
                    fs::create_dir_all(along.unwrap().with_extension("").join("x")).unwrap();
                }
            }));
            let said = Store::set_aside(&path);
            lock::MEANWHILE.set(Box::new(|_| {}));
            assert!(said.is_err());
            let after = files_in(dir.path());
            assert!(after.get("clips.db") == before.get("clips.db"));
            assert_eq!(copy.exists(), fails_at == 17);
            let readable = after.keys().any(|name| name.ends_with(".readable"));
            assert!(!readable, "{:?}", after.keys());
        }
    }

    // The first try to turn the encryption off has failed at its last step.
    #[test]
    fn a_readable_copy_is_there_after_a_crash_in_a_second_try_or_while_it_takes_the_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = lay_out(&after_a_crash(true), dir.path());
        let mut store = open_any(&path);
        let key_file = fs::read(with_ending(&path, ".key")).unwrap();
        fs::remove_file(with_ending(&path, ".key")).unwrap();
        let in_the_way = with_ending(&path, ".old");
        fs::create_dir_all(in_the_way.join("x")).unwrap();
        assert!(store.decrypt().refused.is_some());
        fs::remove_dir_all(in_the_way).unwrap();
        drop(store);
        let files = files_in(dir.path());
        assert!(files.contains_key("clips.db.new"));

        let go_on = |files: &BTreeMap<String, Vec<u8>>, step: u8| {
            let dir = tempfile::tempdir().unwrap();
            let path = lay_out(files, dir.path());
            lock::use_readable_copy(&path).unwrap();
            let store = Store::open(&path).unwrap().store;
            assert_eq!(previews(&store).len(), CLIPS, "step {step}");
        };
        let used = at_each_step(&path, || lock::use_readable_copy(&path).unwrap());
        assert!(used.iter().any(|(step, _)| *step == 7));

        let dir = tempfile::tempdir().unwrap();
        let mut files = files;
        files.insert("clips.db.key".into(), key_file);
        let copy = files.remove("clips.db.new").unwrap();
        let path = lay_out(&files, dir.path());
        let mut store = open_any(&path);
        fs::remove_file(with_ending(&path, ".key")).unwrap();
        fs::write(with_ending(&path, ".new"), copy).unwrap();
        let again = at_each_step(&path, || assert!(store.decrypt().refused.is_none()));
        assert!(again.iter().any(|(step, _)| *step == 1));
        for (step, files) in used.into_iter().chain(again) {
            go_on(&files, step);
        }
    }

    // On a drive without hard links the history has another name for a moment, and a crash can come
    // just then. The report forbids this call before a `clean_up` that succeeded.
    #[test]
    fn setting_aside_before_a_clean_up_does_not_part_a_history_from_its_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = lay_out(&after_a_crash(true), dir.path());
        drop(open_any(&path));
        fs::rename(&path, with_ending(&path, ".old")).unwrap();
        let _ = Store::set_aside(&path).unwrap();
        let said = Store::open(&path).err();
        let opens = fs::read_dir(dir.path()).unwrap().any(|file| {
            let file = file.unwrap().path();
            let is_encrypted = lock::is_encrypted(&file).unwrap_or(false);
            is_encrypted
                && file.extension().is_none_or(|e| e != "key" && e != "lock")
                && lock::unlock(&file, PASSWORD).is_ok()
        });
        assert!(opens, "{said:?} {:?}", files_in(dir.path()).keys());
    }

    #[test]
    fn a_panic_within_a_piece_of_work_leaves_a_store_that_goes_on() {
        for encrypted in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut store = open_any(&lay_out(&after_a_crash(encrypted), dir.path()));
            let work = std::panic::AssertUnwindSafe(|| {
                store.change(|tx| -> Result<(), Error> {
                    tx.execute("DELETE FROM clips", [])?;
                    std::panic::resume_unwind(Box::new(()));
                })
            });
            assert!(std::panic::catch_unwind(work).is_err());
            assert_eq!(previews(&store).len(), CLIPS);
            store.add(&clip("after it")).unwrap();
            assert_eq!(previews(&store).len(), CLIPS + 1);
        }
    }

    // An encrypted history that was started a moment ago, and in which clip 1 cannot be read.
    fn with_a_damaged_page(dir: &Path) -> Store {
        let path = dir.join("clips.db");
        let mut store = Store::open(&path).unwrap().store;
        assert!(store.encrypt(PASSWORD).refused.is_none());
        let key = store.key().unwrap().copy();
        drop(store);
        fs::remove_file(&path).unwrap();
        let mut store = Store::open_with(&path, &key).unwrap().store;
        for i in 1..CLIPS {
            store
                .add(&clip(&format!("clip {i} {}", "x".repeat(2000))))
                .unwrap();
        }
        let sql = "SELECT pageno FROM dbstat WHERE name = 'formats' AND pagetype = 'leaf'
                   ORDER BY path";
        let page = store.conn.raw().query_row(sql, [], |r| r.get::<_, i64>(0));
        let page = page.unwrap() as u64;
        assert!(store.empty_log().unwrap());
        store.conn.raw().release_memory().unwrap();
        let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.seek(SeekFrom::Start((page - 1) * 4096)).unwrap();
        file.write_all(&[0xa5; 4096]).unwrap();
        store
    }

    // The store still has the key, and must not be told that anybody can read this.
    #[test]
    fn a_history_whose_key_file_is_lost_while_it_is_closed_is_never_called_readable() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = with_a_damaged_page(dir.path());
        let path = dir.path().join("clips.db");
        store.conn.close();
        fs::remove_file(with_ending(&path, ".key")).unwrap();
        // Without its second page nothing but the key tells that it is encrypted.
        let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.seek(SeekFrom::Start(4096)).unwrap();
        file.write_all(&[0; 4096]).unwrap();
        drop(file);
        store.open_again().unwrap();
        assert_eq!(previews(&store).len(), CLIPS - 1);
    }

    // Within a step nobody waits for a lock, and the log is copied sooner.
    #[test]
    fn a_connection_that_is_replaced_in_a_step_goes_on_like_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = with_a_damaged_page(dir.path());
        let settings = |store: &mut Store| {
            [
                "busy_timeout",
                "wal_autocheckpoint",
                "cache_size",
                "foreign_keys",
            ]
            .map(|name| {
                let sql = format!("PRAGMA {name}");
                let value = store.conn.raw().query_row(&sql, [], |r| r.get::<_, i64>(0));
                value.unwrap()
            })
        };
        for in_step in [false, true, false] {
            store.conn.set_in_step(in_step).unwrap();
            let (before, opened) = (settings(&mut store), store.conn.times_opened());
            assert!(store.formats(ClipId(1)).is_err());
            assert_eq!(store.conn.times_opened(), opened + 1);
            assert_eq!(settings(&mut store), before, "in a step: {in_step}");
        }
    }

    // How often others have changed the history is counted anew by each connection, so after a
    // damaged page the two numbers can be the same by chance.
    #[test]
    fn a_text_that_changes_while_the_index_is_filled_is_not_put_back() {
        // A step ends after 5 ms, so on a busy machine the first clip can have one of its own.
        for changes_before in 0..4 {
            let mut tries = (0..20).map(|_| change_while_filled(changes_before));
            assert!(tries.any(|in_one_step| in_one_step), "{changes_before}");
        }

        fn change_while_filled(changes_before: i64) -> bool {
            let dir = tempfile::tempdir().unwrap();
            let mut store = with_a_damaged_page(dir.path());
            let path = dir.path().join("clips.db");
            let mut other = Store::open_with(&path, store.conn.key().unwrap())
                .unwrap()
                .store;
            // The first step reads clip 6 and then meets the damage.
            let order = "UPDATE clips SET seq = 100 WHERE id = 1;
                         UPDATE clips SET seq = 101 WHERE id = 6";
            store.conn.raw().execute_batch(order).unwrap();
            store.reset_index().unwrap();
            for i in 0..changes_before {
                other.touch(ClipId(6), 100 + i).unwrap();
                store.meta(REINDEX_KEY).unwrap();
            }
            // When this one opens the history again after clip 1.
            let other = Cell::new(Some(other));
            lock::MEANWHILE.set(Box::new(move |_| {
                if let Some(mut other) = other.take() {
                    // The ones before lie beside the damage.
                    for id in 5..CLIPS as i64 {
                        other
                            .set_text(ClipId(id), &format!("another {id}"))
                            .unwrap();
                    }
                }
            }));
            let mut in_one_step = None;
            while let Some(from) = store.meta(REINDEX_KEY).unwrap() {
                if from == INDEX_FILLED {
                    break;
                }
                let opened = store.conn.times_opened();
                store.refill_index(from).unwrap();
                in_one_step.get_or_insert(store.conn.times_opened() > opened);
            }
            lock::MEANWHILE.set(Box::new(|_| {}));
            let found = |text: &str| {
                let sql = "SELECT count(*) FROM clip_text WHERE clip_text MATCH ?1";
                let count = |conn: &Connection| Ok(conn.query_row(sql, [text], |r| r.get(0))?);
                store.conn.run(count).unwrap()
            };
            let hits: [i64; 2] = [found("xxx"), found("another")];
            assert_eq!(hits, [3, CLIPS as i64 - 5], "{changes_before}");
            in_one_step.unwrap()
        }
    }

    // Windows does not let anybody take the file away while it is open.
    #[cfg(unix)]
    #[test]
    fn a_history_that_is_gone_after_damage_does_not_come_back_empty() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = with_a_damaged_page(dir.path());
        let (path, away) = (dir.path().join("clips.db"), dir.path().join("away"));
        fs::rename(&path, &away).unwrap();
        assert!(store.formats(ClipId(1)).is_err());
        for _ in 0..2 {
            let refused = store.add(&clip("nowhere"));
            assert!(matches!(refused, Err(Error::Db(_))), "{refused:?}");
            assert!(!path.exists());
        }
        fs::rename(&away, &path).unwrap();

        // A step in the background does not wait for another program, and tries it again later.
        let other = Connection::open(&path).unwrap();
        store.conn.key().unwrap().apply(&other).unwrap();
        other
            .execute_batch("PRAGMA locking_mode = EXCLUSIVE; BEGIN IMMEDIATE; COMMIT")
            .unwrap();
        let started = Instant::now();
        assert_eq!(store.compact(1).unwrap(), CleanUp::Locked);
        assert!(started.elapsed() < Duration::from_secs(1));
        other.close().unwrap();
        store.add(&clip("somewhere")).unwrap();
        assert_eq!(previews(&store).len(), CLIPS);
    }

    #[test]
    fn small_clips_are_overwritten_after_a_large_one_could_not_be_deleted() {
        let mut store = Store::in_memory().unwrap();
        let mut large = numbered(1);
        large.formats[0].data = vec![b' '; LARGE_CLIP_BYTES as usize + 1];
        store.add(&large).unwrap();
        store
            .conn
            .raw()
            .execute_batch(
                "CREATE TRIGGER damaged BEFORE DELETE ON formats
                 BEGIN SELECT RAISE(ABORT, 'no'); END",
            )
            .unwrap();
        assert!(store.delete_now(&[ClipId(1)]).is_err());
        let on: i64 = store
            .conn
            .raw()
            .query_row("PRAGMA secure_delete", [], |r| r.get(0))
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
        for sql in MIGRATIONS {
            first.execute_batch(sql).unwrap();
        }
        let version = MIGRATIONS.len() as i64;
        first.pragma_update(None, "user_version", version).unwrap();
        let second = thread::spawn(move || {
            let mut conn = Connection::open(&path).unwrap();
            conn.busy_handler(Some(wait_for_lock)).unwrap();
            migrate(&conn, MIGRATIONS, None)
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
            origin: Origin::default(),
        }
    }

    // Clip 1 was deleted and cleaned up, so the index is one large segment.
    fn store_with_one_segment(path: &Path) -> Store {
        let mut store = Store::open(path).unwrap().store;
        for i in 1..=600 {
            store.add(&numbered(i)).unwrap();
        }
        store.delete_now(&[ClipId(1)]).unwrap();
        clean_up_without_a_rebuild(&mut store);
        store
    }

    fn clean_up_without_a_rebuild(store: &mut Store) {
        for _ in 0..5000 {
            let done = store.compact(200).unwrap() == CleanUp::Done;
            let state = meta(store.conn.raw(), REINDEX_KEY).unwrap();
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
        store.conn.raw().commit_hook(Some(hook)).unwrap();
        clean_up_without_a_rebuild(&mut store);
        store.conn.raw().commit_hook(None::<fn() -> bool>).unwrap();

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
        store.delete_now(&[ClipId(2)]).unwrap();
        crash_at_every_commit(&path, store);
    }

    #[test]
    fn a_crash_after_a_rebuild_does_not_cost_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let mut store = store_with_one_segment(&path);
        set_meta(store.conn.raw(), REINDEX_KEY, INDEX_DAMAGED).unwrap();
        store.delete_now(&[ClipId(2)]).unwrap();
        while meta(store.conn.raw(), REINDEX_KEY).unwrap() != Some(INDEX_FILLED) {
            store.compact(200).unwrap();
        }
        // Until the index is one segment. Then one more clip goes.
        store.delete_now(&[ClipId(500)]).unwrap();
        while store.index_has_deleted_text().unwrap() {
            store.compact(200).unwrap();
        }
        store.delete_now(&[ClipId(400)]).unwrap();
        crash_at_every_commit(&path, store);
    }

    #[test]
    fn a_delete_after_the_count_was_read_does_not_cost_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = store_with_one_segment(&dir.path().join("clips.db"));
        store.delete_now(&[ClipId(2)]).unwrap();
        let pending = meta(store.conn.raw(), SCRUB_KEY).unwrap();
        while store.index_has_deleted_text().unwrap() {
            store.compact(200).unwrap();
        }
        assert_eq!(meta(store.conn.raw(), REWRITTEN_KEY).unwrap(), pending);
        // Another connection can do this once a step has read the count.
        store.delete_now(&[ClipId(300)]).unwrap();
        store.scrub_step(pending.unwrap()).unwrap();
        clean_up_without_a_rebuild(&mut store);
    }

    #[test]
    fn a_build_that_knows_only_the_first_layout_refuses_a_newer_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        drop(Store::open(&path).unwrap());
        let conn = Connection::open(&path).unwrap();
        let err = migrate(&conn, &MIGRATIONS[..1], None).unwrap_err();
        assert!(
            matches!(err, Error::NewerSchema { found, supported: 1 } if found > 1),
            "{err}"
        );
    }

    #[test]
    fn a_wait_for_a_lock_ends_by_the_clock_and_not_by_the_number_of_tries() {
        assert!(wait_for_lock(0));
        thread::sleep(LOCK_WAIT);
        assert!(!wait_for_lock(1));
        assert!(wait_for_lock(0), "the next wait begins anew");
    }

    #[test]
    fn a_failed_step_leaves_the_wait_for_locks_on() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        for allowed in [0, 1] {
            let mut store = Store::open(&path).unwrap().store;
            count_deleted(store.conn.raw(), 1).unwrap();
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
            store.conn.raw().authorizer(Some(fail_later)).unwrap();
            assert!(store.compact(10).is_err());
            store
                .conn
                .raw()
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
    fn an_index_that_another_connection_found_damaged_is_no_damaged_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let mut store = Store::open(&path).unwrap().store;
        let fail = |store: &Store| {
            let corrupt = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT);
            let failed = store.write(|_| -> Result<(), Error> {
                Err(rusqlite::Error::SqliteFailure(corrupt, None).into())
            });
            assert!(failed.is_err());
        };
        // Runs once the lock is free, before `write` looks at the index again.
        let other = Connection::open(&path).unwrap();
        let mark = move || mark_index_damaged(&other).unwrap();
        store.conn.raw().rollback_hook(Some(mark)).unwrap();
        fail(&store);
        assert!(!store.index_is_whole().unwrap());
        assert!(!store.is_damaged().unwrap());

        // Now the index is out of use from the start.
        store.conn.raw().rollback_hook(None::<fn()>).unwrap();
        fail(&store);
        assert!(store.is_damaged().unwrap());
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
            let failed = store.write(|tx| Ok(tx.execute(&sql, [])?));
            assert!(matches!(failed, Err(Error::Db(e))
                if e.sqlite_error_code() == Some(ErrorCode::ConstraintViolation)));
            assert!(store.index_is_whole().unwrap(), "{sql}");
            assert!(!store.is_damaged().unwrap(), "{sql}");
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
        assert!(!store.is_damaged().unwrap());
    }
}
