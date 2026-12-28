//! Encrypting the history file. The database has a random key, and `<history>.key` beside it
//! holds that key wrapped with the password, and with the login or with what sees the person
//! (Touch ID, Windows Hello) if the user wants that too.
//!
//! Turning encryption on or off writes a second file and swaps it in. The store has to be closed
//! for that, and `clean_up` has to run before every opening, because it finishes or undoes a
//! change that was interrupted.
use crate::before_update;
use crate::store::{
    Error, READABLE, copy as copy_file, free_name, has_content, set_aside, set_aside_with_key,
};
use argon2::{Algorithm, Argon2, Block, Params, Version};
use chacha20poly1305::aead::{AeadInOut, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use rusqlite::{Connection, ErrorCode, OpenFlags, ffi};
use std::ffi::CStr;
use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use unicode_normalization::UnicodeNormalization;
use zeroize::{Zeroize, Zeroizing};

const PLAIN_HEADER: [u8; 16] = *b"SQLite format 3\0";
const KEY_FILE_HEADER: &str = "hoardling-key 1";
// The file has a few hundred bytes. Anything much larger was not written here.
const KEY_FILE_MAX_BYTES: u64 = 64 * 1024;
const LOGIN_MAX_BYTES: usize = 16 * 1024;
// In the file a byte takes two, so both lines at their longest still leave room for the rest.
const PRESENCE_MAX_BYTES: usize = 8 * 1024;

// Argon2id with the memory in KiB, the passes and the lanes.
const MEMORY: u32 = 64 * 1024;
const PASSES: u32 = 3;
const LANES: u32 = 1;
// A key file from elsewhere must not make the program reserve gigabytes or run for minutes.
const MEMORY_MAX: u32 = 256 * 1024;
const PASSES_MAX: u32 = 16;
const LANES_MAX: u32 = 4;

#[derive(Debug)]
pub enum LockError {
    Db(rusqlite::Error),
    Io(io::Error),
    WrongPassword,
    /// The key from the login, or from `presence`, belongs to another history, or to an earlier
    /// encryption of this one.
    WrongKey,
    /// The key belongs to the key file, but not to the history, for example after one of them came
    /// back from a backup. Damage at the beginning of the history looks the same, so only the user
    /// can decide what happens to the file.
    KeyDoesNotFit,
    KeyFileMissing,
    KeyFileDamaged,
    /// The new file is not a full copy of the history, or there is none. The history was left as it
    /// is.
    CopyFailed,
    /// Another Hoardling, or another thread, is changing the encryption or the key file, restores a
    /// backup or cleans up. Nothing was done here. It is worth another try after a moment.
    InUse,
    /// A program has the history open.
    Busy,
    /// A second file does not fit on the drive.
    DriveFull,
    /// A part of the history cannot be read, or its search index is broken.
    Damaged,
    /// The name of the history leads to a file in another place.
    OnlyALink,
}

impl fmt::Display for LockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LockError::Db(e) => write!(f, "database error: {e}"),
            LockError::Io(e) => write!(f, "file error: {e}"),
            LockError::WrongPassword => write!(f, "the password is wrong"),
            LockError::WrongKey => write!(f, "the kept key does not fit this history"),
            LockError::KeyDoesNotFit => write!(
                f,
                "the key does not fit the history, or the beginning of the history is damaged"
            ),
            LockError::KeyFileMissing => write!(f, "the key file of the history is missing"),
            LockError::KeyFileDamaged => write!(f, "the key file of the history is damaged"),
            LockError::CopyFailed => write!(f, "the history could not be copied completely"),
            LockError::InUse => write!(f, "another Hoardling is working on the history"),
            LockError::Busy => write!(f, "another program has the history open"),
            LockError::DriveFull => write!(f, "the drive is full"),
            LockError::Damaged => write!(f, "the history is damaged"),
            LockError::OnlyALink => write!(f, "the history is only a link"),
        }
    }
}

impl std::error::Error for LockError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            LockError::Db(e) => Some(e),
            LockError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for LockError {
    fn from(e: rusqlite::Error) -> Self {
        // While SQLCipher copies, an error keeps its message and loses its code.
        let says = |words: &str| e.to_string().contains(words);
        // SQLite could not make the small file beside the log.
        let no_shm = |e: &ffi::Error| e.extended_code.get() == ffi::SQLITE_IOERR_SHMSIZE;
        match e.sqlite_error_code() {
            _ if e.sqlite_error().is_some_and(no_shm) => LockError::DriveFull,
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => LockError::Busy,
            Some(ErrorCode::DiskFull) => LockError::DriveFull,
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => LockError::Damaged,
            _ if says("disk is full") => LockError::DriveFull,
            _ if says("malformed") => LockError::Damaged,
            _ => LockError::Db(e),
        }
    }
}

impl From<io::Error> for LockError {
    fn from(e: io::Error) -> Self {
        use io::ErrorKind::{FileTooLarge, QuotaExceeded, StorageFull};
        match e.kind() {
            StorageFull | QuotaExceeded | FileTooLarge => LockError::DriveFull,
            // Another program holds the file or a part of it. Rust has no kind for these two.
            _ if cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)) => LockError::Busy,
            _ => LockError::Io(e),
        }
    }
}

/// Whether the last error on the drive came from a quota or a limit on the size of a file. SQLite
/// says "disk I/O error" for both, and only the system knows more.
pub(crate) fn is_out_of_room(conn: &Connection) -> bool {
    let code = unsafe { ffi::sqlite3_system_errno(conn.handle()) };
    matches!(
        io::Error::from_raw_os_error(code).into(),
        LockError::DriveFull
    )
}

/// The key of a database. It cannot be printed. It stays in one place in memory, which is wiped
/// at the end. What `check` hashes is not wiped.
pub struct DbKey(Box<[u8; 32]>);

impl Drop for DbKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl DbKey {
    fn random() -> io::Result<DbKey> {
        let mut key = DbKey(Box::new([0; 32]));
        random(&mut *key.0)?;
        Ok(key)
    }

    fn from_bytes(bytes: &[u8]) -> Option<DbKey> {
        let mut key = DbKey(Box::new([0; 32]));
        if bytes.len() != key.0.len() {
            return None;
        }
        key.0.copy_from_slice(bytes);
        Some(key)
    }

    // Not `Clone`, so that no copy is made without a reason.
    pub(crate) fn copy(&self) -> DbKey {
        DbKey(self.0.clone())
    }

    /// Only for the two `guard` in hoardling-sys, which hand it to the login or to `presence`.
    pub fn bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Has to be the first thing that happens on the connection. Also reads the first page,
    /// because a key that does not fit would otherwise look like damage later on.
    pub fn apply(&self, conn: &Connection) -> Result<(), LockError> {
        let start = read_file(conn, 0, 16)?;
        let in_log = match conn.path() {
            Some(db) if start == [0; 16] => start_in_log(Path::new(db)),
            _ => None,
        };
        self.apply_to(conn, c"main", in_log)?;
        match conn.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(())) {
            Err(e) if e.sqlite_error_code() == Some(ErrorCode::NotADatabase) => {
                Err(LockError::KeyDoesNotFit)
            }
            read => Ok(read?),
        }
    }

    // Not `PRAGMA key`, because its text would be part of an error message.
    //
    // The first page begins with the salt. SQLCipher takes that from the file and never from the
    // log, so it has to be told if only the log has it.
    fn apply_to(
        &self,
        conn: &Connection,
        database: &CStr,
        salt: Option<[u8; 16]>,
    ) -> Result<(), LockError> {
        // Written this way, SQLCipher takes the first 64 digits as the key and not as a password.
        let mut literal = Zeroizing::new(Vec::with_capacity(99));
        literal.extend(b"x'");
        for byte in self.0.iter().chain(salt.iter().flatten()) {
            literal.extend([HEX[usize::from(byte >> 4)], HEX[usize::from(byte & 15)]]);
        }
        literal.push(b'\'');
        let code = unsafe {
            ffi::sqlite3_key_v2(
                conn.handle(),
                database.as_ptr(),
                literal.as_ptr().cast(),
                literal.len() as i32,
            )
        };
        if code != ffi::SQLITE_OK {
            return Err(sqlite_error(code));
        }
        // SQLCipher 5 will write another format unless it is told otherwise.
        let name = database.to_string_lossy();
        Ok(conn.execute_batch(&format!("PRAGMA {name}.cipher_compatibility = 4"))?)
    }

    // Tells whether a key belongs to a key file, without telling anything about the key.
    fn check(&self) -> String {
        let mut mark = blake3::Hasher::new_derive_key("Hoardling 2025 history key check");
        mark.update(&self.0[..]);
        hex(mark.finalize().as_bytes())
    }
}

fn sqlite_error(code: i32) -> LockError {
    rusqlite::Error::SqliteFailure(ffi::Error::new(code), None).into()
}

/// What there is to open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Found {
    /// A readable history, or neither a history nor a key. No key is needed, also not for a new
    /// history. It is also a file that nobody can read and that has no key file, which
    /// `Store::open` does not touch: `NotPlain`.
    Plain,
    Encrypted,
    /// A key file, but the history is gone or its beginning is damaged. A backup can be put in its
    /// place, or a new one has to be started with the key from this file. Without it, clips would
    /// be saved readable from now on, and nobody would have asked for that.
    KeyOnly,
}

/// Reads this from the first bytes of the file, never from a setting. A file that is missing or
/// starts with zeros, as after a power cut, does not count as encrypted, unless its log still has
/// the first page.
pub fn is_encrypted(db: &Path) -> io::Result<bool> {
    Ok(header(db)?.is_some_and(|h| h != PLAIN_HEADER && h != [0; 16]))
}

fn is_plain(db: &Path) -> io::Result<bool> {
    Ok(header(db)? == Some(PLAIN_HEADER))
}

// A readable history with a damaged beginning passes for an encrypted one as well. If there is no
// key file, the second page tells: in a readable history it is a list of small numbers and mostly
// zeros, and in an encrypted one each byte is there about 16 times, far from the limit here.
fn looks_encrypted(db: &Path) -> io::Result<bool> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(db, flags).map_err(io::Error::other)?;
    let page = read_file(&conn, 4096, 4096)?;
    let mut times = [0; 256];
    for byte in &page {
        times[usize::from(*byte)] += 1;
    }
    Ok(page.len() == 4096 && times.iter().all(|times| *times <= 64))
}

fn header(db: &Path) -> io::Result<Option<[u8; 16]>> {
    Ok(start_of(db)?.try_into().ok())
}

/// Up to 16 bytes from the start of a file, and none if it is missing.
///
/// SQLite reads them and not this program, because on Linux and macOS a program loses all its locks
/// on a file as soon as it closes that file anywhere. SQLite closes its own handle only when no
/// store in this program has a lock on the file.
pub(crate) fn start_of(db: &Path) -> io::Result<Vec<u8>> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let start = match Connection::open_with_flags(db, flags) {
        Ok(conn) => read_file(&conn, 0, 16)?,
        Err(e) => {
            return match fs::metadata(db) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
                Err(e) => Err(e),
                Ok(_) => Err(io::Error::other(e)),
            };
        }
    };
    // A power cut can come while the first page is copied from the log. SQLite then copies it again.
    if start == [0; 16]
        && let Some(start) = start_in_log(db)
    {
        return Ok(start.to_vec());
    }
    Ok(start)
}

fn start_in_log(db: &Path) -> Option<[u8; 16]> {
    first_page_in(&fs::read(beside(db, "-wal")).ok()?)
}

// The start of the first page as SQLite would read it from this log. The format is described at
// sqlite.org/fileformat2.html#the_write_ahead_log. It has other numbers for a program on another
// kind of processor and for other sizes of a page, and Hoardling writes neither.
fn first_page_in(log: &[u8]) -> Option<[u8; 16]> {
    let (header, frames) = log.split_first_chunk::<32>()?;
    if header[..4] != [0x37, 0x7f, 6, 0x82] || header[8..12] != 4096u32.to_be_bytes() {
        return None;
    }
    let sum = |mut sum: [u32; 2], bytes: &[u8]| {
        for [a, b, c, d, e, f, g, h] in bytes.as_chunks().0 {
            let [one, two] = [[*a, *b, *c, *d], [*e, *f, *g, *h]].map(u32::from_le_bytes);
            sum[0] = sum[0].wrapping_add(one).wrapping_add(sum[1]);
            sum[1] = sum[1].wrapping_add(two).wrapping_add(sum[0]);
        }
        sum
    };
    let is = |sum: [u32; 2], at: &[u8]| sum.map(u32::to_be_bytes).as_flattened() == at;
    let mut so_far = sum([0; 2], &header[..24]);
    if !is(so_far, &header[24..]) {
        return None;
    }
    let (mut written, mut committed) = (None, None);
    for frame in frames.as_chunks::<{ 24 + 4096 }>().0 {
        so_far = sum(sum(so_far, &frame[..8]), &frame[24..]);
        // What comes from here on is older than the header, or was never finished.
        if frame[8..16] != header[16..24] || !is(so_far, &frame[16..24]) {
            break;
        }
        if frame[..4] == [0, 0, 0, 1] {
            written = frame[24..40].try_into().ok();
        }
        if frame[4..8] != [0; 4] {
            committed = written;
        }
    }
    committed
}

/// Whether anybody has the history open, in this program or in another. It needs no key, because it
/// only asks for the lock without which SQLite never deletes a log: whoever uses the log shares it
/// for as long as the history is open. Reads nothing, so it is no harm to a log beside an empty file.
pub(crate) fn is_open(db: &Path) -> bool {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let Ok(conn) = Connection::open_with_flags(db, flags) else {
        return false;
    };
    // The file belongs to the connection, which is open longer than this function runs.
    let locked = unsafe {
        match file_of(&conn) {
            Some((
                file,
                ffi::sqlite3_io_methods {
                    xLock: Some(lock),
                    xUnlock: Some(unlock),
                    ..
                },
            )) => {
                let locked = match lock(file, ffi::SQLITE_LOCK_SHARED) {
                    ffi::SQLITE_OK => lock(file, ffi::SQLITE_LOCK_EXCLUSIVE),
                    failed => failed,
                };
                unlock(file, ffi::SQLITE_LOCK_NONE);
                locked
            }
            _ => ffi::SQLITE_MISUSE,
        }
    };
    locked & 0xff == ffi::SQLITE_BUSY
}

// The file of a connection, which must not be used longer than that, and what can be done with it.
unsafe fn file_of(conn: &Connection) -> Option<(*mut ffi::sqlite3_file, &ffi::sqlite3_io_methods)> {
    let mut file: *mut ffi::sqlite3_file = std::ptr::null_mut();
    unsafe {
        let asked = ffi::sqlite3_file_control(
            conn.handle(),
            c"main".as_ptr(),
            ffi::SQLITE_FCNTL_FILE_POINTER,
            (&raw mut file).cast(),
        );
        let methods = file.as_ref()?.pMethods.as_ref()?;
        (asked == ffi::SQLITE_OK).then_some((file, methods))
    }
}

// Less than `len` if the file ends before.
fn read_file(conn: &Connection, from: i64, len: usize) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0u8; len];
    let mut size = 0;
    // The file belongs to the connection, which is open longer than this function runs.
    let code = unsafe {
        match file_of(conn) {
            Some((
                file,
                ffi::sqlite3_io_methods {
                    xFileSize: Some(size_of),
                    xRead: Some(read),
                    ..
                },
            )) => match size_of(file, &mut size) {
                ffi::SQLITE_OK => read(file, bytes.as_mut_ptr().cast(), len as i32, from),
                failed => failed,
            },
            _ => ffi::SQLITE_MISUSE,
        }
    };
    match code {
        ffi::SQLITE_OK | ffi::SQLITE_IOERR_SHORT_READ => {
            bytes.truncate((size - from).max(0) as usize);
            Ok(bytes)
        }
        _ => Err(io::Error::other(ffi::Error::new(code))),
    }
}

/// Takes about half a second and 64 MB, on purpose.
pub fn unlock(db: &Path, password: &str) -> Result<DbKey, LockError> {
    let file = KeyFile::read(db)?;
    unwrap(
        file.find("password").ok_or(LockError::KeyFileDamaged)?,
        password,
    )
}

/// `key` is what `unguard` in hoardling-sys made of `login_blob` or `presence_blob`.
pub fn unlock_with_login(db: &Path, key: &[u8]) -> Result<DbKey, LockError> {
    let key = DbKey::from_bytes(key).ok_or(LockError::WrongKey)?;
    KeyFile::read(db)?.confirm(&key)?;
    Ok(key)
}

/// What `guard::guard` in hoardling-sys returned, if the history can be unlocked with the login.
pub fn login_blob(db: &Path) -> Result<Option<Vec<u8>>, LockError> {
    blob(db, "login")
}

pub fn set_login_blob(db: &Path, blob: Option<&[u8]>) -> Result<(), LockError> {
    set_blob(db, "login", blob, LOGIN_MAX_BYTES)
}

/// What `presence::guard` in hoardling-sys returned, if the history can be unlocked with Touch ID
/// or Windows Hello.
pub fn presence_blob(db: &Path) -> Result<Option<Vec<u8>>, LockError> {
    blob(db, "presence")
}

pub fn set_presence_blob(db: &Path, blob: Option<&[u8]>) -> Result<(), LockError> {
    set_blob(db, "presence", blob, PRESENCE_MAX_BYTES)
}

fn blob(db: &Path, name: &str) -> Result<Option<Vec<u8>>, LockError> {
    let file = KeyFile::read(db)?;
    file.find(name)
        .map(|blob| unhex(blob).ok_or(LockError::KeyFileDamaged))
        .transpose()
}

/// Whether the password in the key file is undamaged, also if only the login was used to unlock.
/// `change_password` repairs it.
pub fn check_key_file(db: &Path) -> Result<(), LockError> {
    let is_whole = KeyFile::read(db)?.is_whole();
    is_whole.then_some(()).ok_or(LockError::KeyFileDamaged)
}

fn set_blob(db: &Path, name: &str, blob: Option<&[u8]>, max: usize) -> Result<(), LockError> {
    if blob.is_some_and(|b| b.is_empty() || b.len() > max) {
        return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
    }
    let _alone = alone(db)?;
    let mut file = KeyFile::read(db)?;
    file.set(name, blob.map(hex));
    file.write_all(db, name)
}

/// Takes the lines of the login and of the reader out of this key file only, after it came from elsewhere.
/// What lies beside the history keeps its own, which can be the last way into it.
pub fn drop_ways(db: &Path, login: bool, presence: bool) -> Result<(), LockError> {
    let _alone = alone(db)?;
    let mut file = KeyFile::read(db)?;
    for (name, goes) in [("login", login), ("presence", presence)] {
        if goes {
            file.set(name, None);
        }
    }
    file.write(db)
}

/// Rewrites the key file, and those of the copies from before an update. The key itself stays, so
/// whoever has an old copy of the key file from elsewhere, for example from a backup, and the old
/// password can still open the history.
///
/// After an error, the new password can already be the valid one, because the file is flushed once
/// more after it took its place. `unlock` tells which one it is. If that says the new one, all the
/// others have it, too.
pub fn change_password(db: &Path, key: &DbKey, password: &str) -> Result<(), LockError> {
    let _alone = alone(db)?;
    let mut file = KeyFile::read(db)?;
    file.confirm(key)?;
    file.set("password", Some(wrap(key, password)?));
    file.write_all(db, "password")
}

/// Needs a closed history and free space for a second one. If it fails, the old history is still
/// there, the password was not set, and a key file that was here before has its place again.
///
/// The plain file is overwritten and deleted at the end, and so is a readable copy from before an
/// update. `plain_copy` tells if that worked.
pub fn encrypt(db: &Path, password: &str) -> Result<DbKey, LockError> {
    let _alone = alone(db)?;
    finish_or_undo(db)?;
    // Encrypting twice would replace the only key file that opens the history.
    if !is_plain(db)? {
        return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
    }
    // The change would replace the link, and leave the readable history where it leads to.
    if !is_ordinary(db) {
        return Err(LockError::OnlyALink);
    }
    let key = DbKey::random()?;
    let mut file = KeyFile(vec![KEY_FILE_HEADER.into()]);
    file.set("check", Some(key.check()));
    file.set("password", Some(wrap(&key, password)?));
    // The one that is here already can be the only one of a history that was moved away. It is
    // replaced in one step, so that a crash never leaves the history without a key file: the next
    // start would open it and not say that it is still readable.
    let old_key = copy_key_file(db)?;
    step(8);
    let done = file.write(db).and_then(|()| switch(db, None, Some(&key)));
    if done.is_err() && is_plain(db).unwrap_or(false) {
        // Nobody needs the new one.
        let present = beside(db, ".key");
        let _ = match old_key {
            // Renaming does nothing if both are still names of one file.
            Some(old) => fs::rename(&old, present).and_then(|()| remove(&old)),
            None => remove(&present),
        };
    }
    done.map(|()| key)
}

// The key file stays where it is as well. Returns the name of the copy, if there is a key file.
fn copy_key_file(db: &Path) -> io::Result<Option<PathBuf>> {
    let present = beside(db, ".key");
    if !present.try_exists()? {
        return Ok(None);
    }
    let copied = name_for_old_key(db);
    if let Err(e) = copy_file(&present, &copied) {
        let _ = remove(&copied);
        return Err(e);
    }
    settle_folder(&copied);
    Ok(Some(copied))
}

fn name_for_old_key(db: &Path) -> PathBuf {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    beside(db, &format!(".key.old-{ms}"))
}

/// Gives the key file beside a readable history another name, for a person who has been told that
/// the history is not encrypted and wants to leave it so. It can belong to one that was moved away.
pub fn stay_readable(db: &Path) -> Result<(), LockError> {
    let _alone = alone(db)?;
    if !is_plain(db)? {
        return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
    }
    let present = beside(db, ".key");
    if present.try_exists()? {
        fs::rename(present, name_for_old_key(db))?;
    }
    Ok(())
}

/// Needs a closed history and free space for a second one, but not the key file. If it fails, the
/// old history is still there.
pub fn decrypt(db: &Path, key: &DbKey) -> Result<(), LockError> {
    let _alone = alone(db)?;
    finish_or_undo(db)?;
    // It would be deleted with the encryption, and can be the only one of another history.
    let other = match KeyFile::read(db).and_then(|file| file.confirm(key)) {
        Err(LockError::WrongKey) => copy_key_file(db)?,
        _ => None,
    };
    let done = switch(db, Some(key), None);
    if done.is_err()
        && let Some(copy) = other
    {
        let _ = remove(&copy);
    }
    done
}

/// Goes on with the readable copy that a change has left, for a person whose key file is lost. The
/// encrypted history is set aside as with `Store::set_aside`, with what is there of a key file, and
/// the copy becomes the history. Nothing is deleted. `Store::open` opens it then.
///
/// No store may be open on it. One that is still open has the key, and `Store::decrypt` is better
/// there, because the copy lacks what came after it.
///
/// `CopyFailed` means that there is no copy, or that it was never finished, and `Damaged` that no
/// finished one can be read completely. Nothing was changed then. After any other error the history
/// can have its new name already, and the next opening or another call finishes this.
pub fn use_readable_copy(db: &Path) -> Result<(), LockError> {
    let _alone = alone(db)?;
    finish_or_undo(db)?;
    // It can have the place already, after a crash.
    if is_plain(db)? {
        return Ok(());
    }
    let mut why = LockError::CopyFailed;
    for copy in [".new", ".old"].map(|suffix| beside(db, suffix)) {
        if !is_complete(&copy)? {
            continue;
        }
        match open(&copy, None).and_then(|copy| Ok(is_sound(&copy)?)) {
            // Nothing is renamed before one is found that can be used.
            Ok(true) => {
                keep_copies(db, Some(&copy))?;
                set_aside(db, "kept")?;
                step(7);
                return Ok(fs::rename(copy, db)?);
            }
            Ok(false) | Err(LockError::Damaged) => why = LockError::Damaged,
            Err(e) => return Err(e),
        }
    }
    Err(why)
}

/// The copy that `use_readable_copy` tries first. Whether all of it can be read is only checked there,
/// because that takes seconds. If not, it takes the one from an earlier try, if there is one.
/// `plain_copy` also names one that was never finished, because that has readable clips too. Renames
/// nothing, and an error counts as none.
///
/// Only to be asked while the history is not open. `.old` can be a second name of it, and SQLite must
/// never have one file open under two names.
pub fn complete_copy(db: &Path) -> Option<PathBuf> {
    [".new", ".old"]
        .map(|suffix| beside(db, suffix))
        .into_iter()
        .find(|copy| is_complete(copy).unwrap_or(false))
}

/// A readable copy beside the encrypted history. A change that was cut short leaves one, and it stays
/// until the history was opened with its key, because until then it can be the last one that anybody
/// can read. After that it only stays if it cannot be deleted, for example because another program
/// has it open. The same goes for a copy from before an update. To be asked after `encrypt`, after a
/// `decrypt` that failed, and after every `clean_up` that does not say `Plain`.
///
/// It can also be a readable history that was set aside, or a copy that went along with one, which is
/// called `*.readable`. Those go only with `Store::delete_set_aside`.
///
/// Does not open the history itself any other way than SQLite does, so that may be open.
pub fn plain_copy(db: &Path) -> Option<PathBuf> {
    // Otherwise nothing here is encrypted, and nobody has to be told.
    let encrypted = is_there(&beside(db, ".key")) || is_encrypted(db).unwrap_or(true);
    // This leaves out a log that was found without its history, `*.left-*-wal`. It can be readable.
    let mut asides = before_update::asides(db).unwrap_or_default();
    asides.retain(|_| encrypted);
    // Of two, `.new` can be unfinished.
    [".old", ".new"]
        .map(|suffix| beside(db, suffix))
        .into_iter()
        .chain(asides.into_iter().map(|aside| aside.path))
        .find(|copy| is_plain(copy).unwrap_or(true))
}

fn switch(db: &Path, from: Option<&DbKey>, to: Option<&DbKey>) -> Result<(), LockError> {
    let conn = copy(db, from, to);
    let was_opened = conn.is_ok();
    let done = conn.and_then(|conn| swap(db, conn));
    if done.is_ok() {
        step(5);
    }
    // The first error is the one that says what went wrong. Once the new history is in place,
    // nothing may count as a failure.
    let _ = finish_or_undo(db);
    let key = if done.is_ok() { to } else { from };
    if let Some(key) = key.filter(|_| was_opened) {
        delete_copies(db, key);
    }
    if done.is_ok() && to.is_some() {
        let _ = open(db, to).map(|conn| delete_readable_copies(&conn));
    }
    done
}

/// Finishes or undoes what an interrupted change or an interrupted [`restore`](crate::restore)
/// left, and tells what there is to open. Has to run before every opening, or a history that lost
/// its name on a drive without hard links would be taken for a new one. After an error, the history
/// must not be opened. If there is something to finish or undo, this program must not have it open.
///
/// With [`Found::KeyOnly`] the place of the history is free: what is left of it, its log, and the
/// copy of an encryption that was cut short have another name by then, together with a copy of the
/// key file. SQLite would otherwise write that log into a backup that somebody puts there.
pub fn clean_up(db: &Path) -> Result<Found, LockError> {
    Ok(clean_up_and_hold(db)?.0)
}

/// `clean_up`, and other Hoardlings are kept away until the second value is dropped. So nothing
/// changes between this and the opening.
pub(crate) fn clean_up_and_hold(db: &Path) -> Result<(Found, impl Sized), LockError> {
    let alone = alone(db)?;
    Ok((clean_up_alone(db)?, alone))
}

// Only while `alone` holds.
pub(crate) fn clean_up_alone(db: &Path) -> Result<Found, LockError> {
    // First, because an `.old` can be the history. A backup must not take its place.
    finish_or_undo(db)?;
    crate::transfer::finish(db)?;
    let has_key = || beside(db, ".key").try_exists();
    let found = if is_encrypted(db)? && (has_key()? || looks_encrypted(db)?) {
        Found::Encrypted
    } else if !is_plain(db)? && has_key()? {
        set_aside_with_key(db, "damaged")?;
        // An encryption that was cut short has left it, and it can be all that is left.
        let new = beside(db, ".new");
        if is_ordinary(&new) && is_encrypted(&new)? {
            let kept = free_name(db, "damaged");
            copy_file(&beside(db, ".key"), &beside(&kept, ".key"))?;
            fs::rename(new, kept)?;
        }
        Found::KeyOnly
    } else {
        Found::Plain
    };
    Ok(found)
}

// Keeps other Hoardlings away until the returned value is dropped. The file itself stays for
// ever, because after deleting it two of them could each lock a file of their own.
//
// Some network drives offer no locks, and the file can belong to another user. There it goes on
// without a lock, and two Hoardlings at the same moment can undo each other's work.
pub(crate) fn alone(db: &Path) -> Result<Option<impl Sized>, LockError> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false);
    let file = match private(&mut options).open(beside(db, ".lock")) {
        // There is no folder yet, so there is nothing to work on.
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        // One start as another user, for example with sudo, leaves a file that only that one can open.
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
            ) =>
        {
            return Ok(None);
        }
        file => file?,
    };
    match hold_lock(file) {
        Ok(lock) => Ok(Some(lock)),
        Err(TryLockError::WouldBlock) => Err(LockError::InUse),
        Err(TryLockError::Error(_)) => Ok(None),
    }
}

/// `File::try_lock`, with the lock ending when the returned value is dropped.
pub fn hold_lock(file: File) -> Result<impl Deref<Target = File>, TryLockError> {
    file.try_lock()?;
    Ok(Lock(file))
}

struct Lock(File);

impl Deref for Lock {
    type Target = File;

    fn deref(&self) -> &File {
        &self.0
    }
}

// Unlocks by name: a program that another thread is starting holds a copy of the handle for a
// moment, and closing ours alone would leave the lock taken.
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn finish_or_undo(db: &Path) -> Result<(), LockError> {
    use_copy(db)?;
    // What cannot be deleted now is tried again the next time.
    let _ = delete_leftovers(db);
    Ok(())
}

// The first half of `finish_or_undo` gives a history its place back. Deletes nothing.
//
// | At the place of the history | Beside it                       | What happens                   |
// | --------------------------- | ------------------------------- | ------------------------------ |
// | a history                   | anything                        | nothing                        |
// | nothing, or no history      | `.old`, which is a history      | it takes the place: the swap   |
// |                             |                                 | was cut short, or it is all    |
// |                             |                                 | that is left                   |
// | nothing, or no history      | `.new`, readable and complete   | it takes the place: it is all  |
// |                             |                                 | that is left                   |
// | nothing, or no history      | anything else                   | nothing                        |
//
// What was at the place, and a log, are set aside before.
fn use_copy(db: &Path) -> Result<(), LockError> {
    if is_history(db)? {
        return Ok(());
    }
    let (old, new) = (beside(db, ".old"), beside(db, ".new"));
    let copy = if is_ordinary(&old) && is_history(&old)? {
        old
    } else if is_complete(&new)? {
        new
    } else {
        return Ok(());
    };
    // SQLite has finished with a journal that begins with zeros. On a drive without hard links it is
    // here after every crash just before the swap.
    let journal = beside(db, "-journal");
    if header(&journal)? == Some([0; 16]) {
        remove(&journal)?;
    }
    // The log is not that of the copy, and what is left of the history can be newer.
    if has_content(db) || beside(db, "-wal").exists() || beside(db, "-journal").exists() {
        set_aside_with_key(db, "damaged")?;
    }
    Ok(fs::rename(copy, db)?)
}

// The second half deletes what a change has left, but nothing that can be the last copy.
//
// | At the place of the history | Beside it                       | What happens                   |
// | --------------------------- | ------------------------------- | ------------------------------ |
// | nothing, or no history      | anything                        | nothing                        |
// | a history                   | a link, or no history           | deleted                        |
// | a history                   | `.old`, a second name of it     | deleted: the swap never came   |
// | an encrypted one            | any other `.old` or `.new`      | nothing: `delete_copies` does  |
// |                             |                                 | it once the key has opened the |
// |                             |                                 | history                        |
// | a readable one              | `.old`, encrypted, and no `.new`| deleted, and `.key` with it:   |
// |                             |                                 | the encryption was turned off  |
// | a readable one              | `.new`, encrypted               | deleted: the swap never came   |
// | a readable one              | any other `.old` or `.new`      | set aside, see `keep_copies`:  |
// |                             |                                 | the history was put here later |
//
// `.key` stays in every other case, because it can be the only one of a history that was moved away.
fn delete_leftovers(db: &Path) -> Result<(), LockError> {
    let _ = remove(&beside(db, ".key-new"));
    let (old, new) = (beside(db, ".old"), beside(db, ".new"));
    if !is_there(&old) && !is_there(&new) || !is_history(db)? {
        return Ok(());
    }
    for copy in [&old, &new] {
        if !is_ordinary(copy) || !is_history(copy)? || is_second_name(copy, db)? {
            let _ = remove(copy);
        }
    }
    if is_encrypted(db)? {
        return Ok(());
    }
    if is_encrypted(&old)? && !is_ordinary(&new) {
        settle(db)?;
        remove(&beside(db, ".key"))?;
        remove(&old)?;
        settle_folder(db);
    }
    keep_copies(db, None)?;
    Ok(remove(&new)?)
}

/// Deletes the copies of an encrypted history. Only for after this key has opened it: until then one
/// of them can be the only one that anybody can read. For the same reason nothing happens if the key
/// file is lost or belongs to another history, because then nobody can open this one the next time.
pub(crate) fn delete_copies(db: &Path, key: &DbKey) {
    let copies = [".old", ".new"].map(|suffix| beside(db, suffix));
    let opens = |file: KeyFile| file.is_whole() && file.confirm(key).is_ok();
    if !copies.iter().any(|copy| is_there(copy))
        || !is_encrypted(db).unwrap_or(false)
        || !KeyFile::read(db).is_ok_and(opens)
    {
        return;
    }
    // The history can have its name since a moment ago.
    settle_folder(db);
    for copy in copies {
        let _ = discard(&copy, true);
    }
    settle_folder(db);
}

/// The readable copy that a change has left beside an encrypted history, for the caller to rename. Any
/// other copy has a name of its own by then.
pub(crate) fn readable_copy(db: &Path) -> Result<Option<PathBuf>, LockError> {
    // One that was never finished often has all the clips, because the search index comes after them.
    let found = complete_copy(db).or_else(|| {
        [".new", ".old"]
            .map(|suffix| beside(db, suffix))
            .into_iter()
            .find(|copy| is_ordinary(copy) && is_plain(copy).unwrap_or(true))
    });
    keep_copies(db, found.as_deref())?;
    Ok(found)
}

// Gives the copies names of their own, as `Store::set_aside` does, so that nothing deletes them, and
// `plain_copy` names the readable ones. For when the history at this place is not the one that they
// were made from.
pub(crate) fn keep_copies(db: &Path, but: Option<&Path>) -> Result<(), LockError> {
    let (old, new) = (beside(db, ".old"), beside(db, ".new"));
    let old = Some(old).filter(|old| is_ordinary(old) && is_history(old).unwrap_or(true));
    let new = Some(new).filter(|new| is_ordinary(new) && is_plain(new).unwrap_or(true));
    let copies = old.into_iter().chain(new);
    for copy in copies.filter(|copy| Some(&**copy) != but) {
        let kept = free_name(db, "kept");
        if is_plain(&copy)? {
            fs::rename(copy, beside(&kept, READABLE))?;
            continue;
        }
        let key = beside(db, ".key");
        if key.exists() {
            copy_file(&key, &beside(&kept, ".key"))?;
        }
        fs::rename(copy, kept)?;
    }
    Ok(())
}

// A folder counts as well, and a link that leads nowhere.
fn is_there(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

// Two names of one file agree in all of this. Two encrypted files never begin in the same way.
fn is_second_name(copy: &Path, db: &Path) -> io::Result<bool> {
    let seen = |path| {
        let file = fs::symlink_metadata(path)?;
        Ok::<_, io::Error>((file.len(), file.modified()?, header(path)?))
    };
    Ok(seen(copy)? == seen(db)?)
}

fn is_history(path: &Path) -> io::Result<bool> {
    Ok(is_plain(path)? || is_encrypted(path)?)
}

// Whether this is a readable history that `write_copy` has finished: it sets the version last, when
// all the rest was checked and is on the drive.
fn is_complete(copy: &Path) -> Result<bool, LockError> {
    if !is_ordinary(copy) || !is_plain(copy)? {
        return Ok(false);
    }
    let version = open(copy, None)
        .and_then(|copy| Ok(copy.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?));
    match version {
        Err(LockError::Damaged) => Ok(false),
        version => Ok(version? > 0),
    }
}

/// Deletes the copies from before an update that are also from before the encryption. Only where a
/// key has opened the history: without that its beginning may be damaged, and such a copy can be
/// all that is left.
pub(crate) fn delete_readable_copies(conn: &Connection) -> Result<(), Error> {
    let mut copies = before_update::deletable(conn)?;
    copies.retain(|copy| copy.made.is_none() || is_plain(&copy.path).unwrap_or(false));
    let removed = copies.iter().map(|copy| {
        discard(&copy.path, true)?;
        let log = beside(&copy.path, "-wal");
        if is_ordinary(&log) {
            // As in `discard`.
            let _ = overwrite(&log);
        }
        before_update::remove(&copy.path)
    });
    // One that is stuck does not keep the others.
    Ok(removed.fold(Ok(()), io::Result::and)?)
}

fn discard(path: &Path, readable_is_secret: bool) -> io::Result<()> {
    if readable_is_secret && is_ordinary(path) && is_plain(path).unwrap_or(false) {
        // Fails on some full drives, where deleting still works.
        let _ = overwrite(path);
    }
    remove(path)
}

// Behind a link can be a file of another program.
fn is_ordinary(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

// Writes a complete copy as `.new` and checks it. Returns the old history, which is still locked.
fn copy(db: &Path, from: Option<&DbKey>, to: Option<&DbKey>) -> Result<Connection, LockError> {
    // Stays open and locked until the new file takes over, or a clip that another program adds in
    // between would be lost. Nothing else here may open the history in that time: on Linux and
    // macOS the lock ends as soon as this program closes the file anywhere.
    let conn = open(db, from)?;
    if let Some(key) = from {
        delete_copies(db, key);
    }
    let new = beside(db, ".new");
    if from.is_some() && is_plain(&new)? {
        // From a change that failed at its last step. Without the key file it can be all that anybody
        // can read, until `swap` puts the history in its place, and then there is a later one.
        if is_complete(&new)? {
            fs::rename(&new, beside(db, ".old"))?;
        } else {
            discard(&new, true)?;
        }
    }
    // Anything else that is here already is not replaced.
    let is_free = fs::symlink_metadata(&new).is_err();
    let e = match write_copy(&conn, db, to) {
        Ok(()) => return Ok(conn),
        Err(LockError::Db(_)) if is_out_of_room(&conn) => LockError::DriveFull,
        Err(e) => e,
    };
    drop(conn);
    if is_free {
        // An unfinished copy is of no use, and without its room on the drive the history could
        // perhaps not be opened again.
        let _ = discard(&new, from.is_some());
    }
    Err(e)
}

fn write_copy(conn: &Connection, db: &Path, to: Option<&DbKey>) -> Result<(), LockError> {
    let new = beside(db, ".new");
    let new_name = new
        .to_str()
        .ok_or(io::ErrorKind::InvalidInput)
        .map_err(io::Error::from)?;
    conn.execute_batch("PRAGMA main.locking_mode = EXCLUSIVE")?;
    // A log beside the new file would be replayed into it, so it has to be gone, not only empty.
    let mode: String = conn.query_row("PRAGMA journal_mode = DELETE", [], |r| r.get(0))?;
    if mode != "delete" {
        return Err(LockError::Busy);
    }
    // Changes nothing, but as a write it takes the lock in every mode. It also takes over a
    // journal that a crash left here, with a readable page, so that closing deletes it.
    let version: i64 = conn.query_row("PRAGMA main.user_version", [], |r| r.get(0))?;
    conn.execute_batch(&format!("PRAGMA main.user_version = {version}"))?;
    step(1);
    create(&new)?;
    conn.execute("ATTACH ?1 AS new KEY ''", [new_name])?;
    if let Some(key) = to {
        key.apply_to(conn, c"new", None)?;
    }
    // The copy is worthless until it is complete, so it needs no journal.
    conn.execute_batch(
        "PRAGMA new.journal_mode = OFF;
         PRAGMA new.synchronous = OFF;
         PRAGMA new.auto_vacuum = INCREMENTAL;",
    )?;
    #[cfg(test)]
    if FAULTS.get().full_disk {
        conn.execute_batch("PRAGMA new.max_page_count = 20")?;
    }
    conn.query_row("SELECT sqlcipher_export('new')", [], |_| Ok(()))?;
    conn.execute_batch("DETACH new")?;
    step(2);

    let copied = open(&new, to)?;
    if !is_sound(&copied)? || contents(&copied)? != contents(conn)? {
        // Trying again does not help if the copy only took over what is broken in the history.
        return Err(if is_sound(conn)? {
            LockError::CopyFailed
        } else {
            LockError::Damaged
        });
    }
    // The version says that the copy is finished, so everything else has to be on the drive first,
    // or a power cut could leave a copy with this mark and without some of its pages.
    settle(&new)?;
    copied.execute_batch(&format!(
        "PRAGMA journal_mode = OFF; PRAGMA user_version = {version};"
    ))?;
    copied.close().map_err(|(_, e)| e)?;
    // Encrypted without its key file, the history would be lost.
    if let Some(key) = to {
        KeyFile::read(db)?.confirm(key)?;
    }
    settle(&new)?;
    step(3);
    Ok(())
}

// The second rename is the only step that counts. Before it the old history is in use, after it
// the new one.
fn swap(db: &Path, conn: Connection) -> Result<(), LockError> {
    // Windows does not rename an open file, so there the lock ends here. A clip that another
    // program adds between this and the last rename is lost.
    #[cfg(windows)]
    conn.close().map_err(|(_, e)| e)?;
    let old = beside(db, ".old");
    // A second name, so that the old file can still be overwritten after the swap. exFAT has no
    // hard links. There the history has no name for a moment, and `clean_up` gives it back.
    if hard_link(db, &old).is_err() {
        fs::rename(db, &old)?;
    }
    step(4);
    fs::rename(beside(db, ".new"), db)?;
    #[cfg(not(windows))]
    drop(conn);
    Ok(())
}

fn open(db: &Path, key: Option<&DbKey>) -> Result<Connection, LockError> {
    // Without CREATE, so that a missing history is an error and not an empty one.
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(db, flags)?;
    if let Some(key) = key {
        key.apply(&conn)?;
    }
    Ok(conn)
}

fn is_sound(conn: &Connection) -> rusqlite::Result<bool> {
    let state: String = conn.query_row("PRAGMA main.quick_check", [], |r| r.get(0))?;
    Ok(state == "ok")
}

type Entry = (String, String, i64);

// Everything in the database by name, with its definition and the number of rows.
fn contents(conn: &Connection) -> rusqlite::Result<Vec<Entry>> {
    let mut entries: Vec<Entry> = conn
        .prepare(
            "SELECT name, coalesce(sql, ''), type = 'table' AND rootpage > 0
             FROM main.sqlite_schema WHERE name NOT GLOB 'sqlite_*' ORDER BY type, name",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (name, _, rows) in entries.iter_mut().filter(|e| e.2 == 1) {
        let sql = format!(
            "SELECT count(*) FROM main.\"{}\"",
            name.replace('"', "\"\"")
        );
        *rows = conn.query_row(&sql, [], |r| r.get(0))?;
    }
    Ok(entries)
}

// One line for each way to unlock, and one that recognises the key.
struct KeyFile(Vec<String>);

impl KeyFile {
    fn read(db: &Path) -> Result<KeyFile, LockError> {
        let file = File::open(beside(db, ".key")).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => LockError::KeyFileMissing,
            _ => LockError::Io(e),
        })?;
        let mut bytes = Vec::new();
        file.take(KEY_FILE_MAX_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > KEY_FILE_MAX_BYTES {
            return Err(LockError::KeyFileDamaged);
        }
        // A damaged byte must not stop the ways to unlock that are in the other lines.
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<String> = text.lines().map(Into::into).collect();
        if lines.first().is_none_or(|l| l != KEY_FILE_HEADER) {
            return Err(LockError::KeyFileDamaged);
        }
        Ok(KeyFile(lines))
    }

    fn find(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))
    }

    fn set(&mut self, name: &str, value: Option<String>) {
        self.0.retain(|l| l.split(' ').next() != Some(name));
        self.0.extend(value.map(|v| format!("{name} {v}")));
    }

    fn confirm(&self, key: &DbKey) -> Result<(), LockError> {
        match self.find("check") {
            Some(check) if check == key.check() => Ok(()),
            _ => Err(LockError::WrongKey),
        }
    }

    // Whether the password can open the history with it.
    fn is_whole(&self) -> bool {
        let line = self.find("password").and_then(parse);
        line.is_some() && self.find("check").is_some()
    }

    // Also beside all of this history that was set aside or copied. They have the same key, so an
    // old password that opens one of them opens the history of today. This comes last: after an
    // error or a crash the old password counts, and nobody takes it for changed.
    //
    // They get only the line called `name`, which has changed. Another one can be damaged here
    // and sound there, and be the last way in.
    fn write_all(&self, db: &Path, name: &str) -> Result<(), LockError> {
        let check = self.find("check");
        for aside in before_update::asides(db)? {
            match KeyFile::read(&aside.path) {
                Ok(mut its) if check.is_some() && its.find("check") == check => {
                    its.set(name, self.find(name).map(Into::into));
                    its.write(&aside.path)?;
                }
                Err(LockError::Io(e)) => return Err(e.into()),
                _ => {}
            }
        }
        self.write(db)
    }

    fn write(&self, db: &Path) -> Result<(), LockError> {
        let (new, key) = (beside(db, ".key-new"), beside(db, ".key"));
        let written = (|| {
            remove(&new)?;
            create(&new)?.write_all(format!("{}\n", self.0.join("\n")).as_bytes())?;
            settle(&new)?;
            fs::rename(&new, &key)?;
            settle(&key)
        })();
        if written.is_err() {
            let _ = remove(&new);
        }
        Ok(written?)
    }
}

// The settings, the salt, the nonce, the encrypted key, its tag and a checksum. The tag covers
// the settings too, and tells a wrong password from a damaged database, which SQLCipher cannot.
fn wrap(key: &DbKey, password: &str) -> Result<String, LockError> {
    let (mut salt, mut nonce) = ([0; 16], [0; 24]);
    random(&mut salt)?;
    random(&mut nonce)?;
    let settings = format!("{MEMORY} {PASSES} {LANES} {}", hex(&salt));
    let stretched = stretch(password, &salt, [MEMORY, PASSES, LANES])?;
    let mut wrapped = key.0.clone();
    let tag = XChaCha20Poly1305::new((&*stretched.0).into())
        .encrypt_inout_detached(
            &XNonce::from(nonce),
            settings.as_bytes(),
            wrapped.as_mut_slice().into(),
        )
        .map_err(|_| io::Error::other("the key could not be wrapped"))?;
    let line = format!(
        "{settings} {} {} {}",
        hex(&nonce),
        hex(&wrapped[..]),
        hex(&tag)
    );
    Ok(format!("{line} {}", checksum(&line)))
}

// Anybody can compute it. It is only there to tell a damaged file from a wrong password.
fn checksum(line: &str) -> String {
    hex(&blake3::hash(line.as_bytes()).as_bytes()[..8])
}

struct Wrapped {
    settings: String,
    cost: [u32; 3],
    salt: [u8; 16],
    nonce: [u8; 24],
    key: DbKey,
    tag: [u8; 16],
}

fn parse(line: &str) -> Option<Wrapped> {
    let (line, sum) = line.rsplit_once(' ')?;
    if sum != checksum(line) {
        return None;
    }
    let [memory, passes, lanes, salt, nonce, wrapped, tag] =
        line.split(' ').collect::<Vec<_>>()[..]
    else {
        return None;
    };
    let within = |text: &str, least: u32, most: u32| {
        text.parse().ok().filter(|n| (least..=most).contains(n))
    };
    Some(Wrapped {
        settings: format!("{memory} {passes} {lanes} {salt}"),
        // Below what is written here, somebody has made the password easier to guess.
        cost: [
            within(memory, MEMORY, MEMORY_MAX)?,
            within(passes, PASSES, PASSES_MAX)?,
            within(lanes, LANES, LANES_MAX)?,
        ],
        salt: bytes(salt)?,
        nonce: bytes(nonce)?,
        key: DbKey(Box::new(bytes(wrapped)?)),
        tag: bytes(tag)?,
    })
}

fn unwrap(line: &str, password: &str) -> Result<DbKey, LockError> {
    let mut wrapped = parse(line).ok_or(LockError::KeyFileDamaged)?;
    let stretched = stretch(password, &wrapped.salt, wrapped.cost)?;
    XChaCha20Poly1305::new((&*stretched.0).into())
        .decrypt_inout_detached(
            &XNonce::from(wrapped.nonce),
            wrapped.settings.as_bytes(),
            wrapped.key.0.as_mut_slice().into(),
            &wrapped.tag.into(),
        )
        .map_err(|_| LockError::WrongPassword)?;
    Ok(wrapped.key)
}

fn bytes<const N: usize>(text: &str) -> Option<[u8; N]> {
    unhex(text)?.try_into().ok()
}

// The result is the key around the key of the history.
fn stretch(
    password: &str,
    salt: &[u8],
    [memory, passes, lanes]: [u32; 3],
) -> Result<DbKey, LockError> {
    // An accented letter can be typed as one character or as two, depending on the system. The
    // text can grow threefold, and must not leave copies behind while it does. The few characters
    // that `nfc` holds at a time are not wiped.
    let mut composed = Zeroizing::new(String::with_capacity(password.len() * 3));
    composed.extend(password.nfc());
    let mut out = DbKey(Box::new([0; 32]));
    let params = Params::new(memory, passes, lanes, Some(out.0.len())).map_err(io::Error::other)?;
    // Its last blocks are enough to compute the result, and `hash_password_into` leaves them.
    let mut blocks = Zeroizing::new(Vec::new());
    blocks
        .try_reserve_exact(params.block_count())
        .map_err(io::Error::other)?;
    blocks.resize(params.block_count(), Block::default());
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into_with_memory(composed.as_bytes(), salt, &mut *out.0, &mut *blocks)
        .map_err(io::Error::other)?;
    Ok(out)
}

// Leaves the header for the deletion, so that `clean_up` still knows the file for a plain one
// if it is interrupted here.
fn overwrite(path: &Path) -> io::Result<()> {
    #[cfg(test)]
    if FAULTS.get().full_disk {
        return Err(io::ErrorKind::StorageFull.into());
    }
    let mut file = OpenOptions::new().write(true).open(path)?;
    let zeros = vec![0; 1 << 20];
    let mut left = file.metadata()?.len().saturating_sub(16);
    file.seek(SeekFrom::Start(16))?;
    while left > 0 {
        let n = left.min(zeros.len() as u64);
        file.write_all(&zeros[..n as usize])?;
        left -= n;
        step(6);
    }
    file.sync_all()
}

// Also makes the name of the file last: overwriting the old history before the swap is safely on
// disk could lose both in a power cut.
pub(crate) fn settle(path: &Path) -> io::Result<()> {
    OpenOptions::new().write(true).open(path)?.sync_all()?;
    settle_folder(path);
    Ok(())
}

// Windows cannot flush a folder. Flushing the file has to do there.
pub(crate) fn settle_folder(file: &Path) {
    #[cfg(unix)]
    if let Some(folder) = file.parent().and_then(|f| File::open(f).ok()) {
        let _ = folder.sync_all();
    }
    #[cfg(not(unix))]
    let _ = file;
}

fn hard_link(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(test)]
    if FAULTS.get().no_links {
        return Err(io::ErrorKind::Unsupported.into());
    }
    fs::hard_link(from, to)
}

// Never through a link that somebody has put there.
pub(crate) fn create(path: &Path) -> io::Result<File> {
    private(OpenOptions::new().write(true).create_new(true)).open(path)
}

// Nobody else may open the file, not even before anything is in it. On Windows it has the rights
// that its folder hands down, also if the history had others.
fn private(options: &mut OpenOptions) -> &OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options
}

fn beside(db: &Path, suffix: &str) -> PathBuf {
    let mut name = db.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

pub(crate) fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn random(out: &mut [u8]) -> io::Result<()> {
    getrandom::fill(out).map_err(|_| io::Error::other("the system gave no random numbers"))
}

const HEX: &[u8; 16] = b"0123456789abcdef";

fn hex(bytes: &[u8]) -> String {
    let digits = bytes.iter().flat_map(|b| [b >> 4, b & 15]);
    digits.map(|d| char::from(HEX[usize::from(d)])).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let digit = |c: &u8| char::from(*c).to_digit(16).map(|d| d as u8);
    let (pairs, []) = text.as_bytes().as_chunks::<2>() else {
        return None;
    };
    pairs
        .iter()
        .map(|[a, b]| Some(digit(a)? << 4 | digit(b)?))
        .collect()
}

// What a test makes go wrong.
#[cfg(test)]
#[derive(Clone, Copy)]
struct Faults {
    crash_at: u8,
    no_links: bool,
    full_disk: bool,
}

#[cfg(test)]
thread_local! {
    static FAULTS: std::cell::Cell<Faults> = const {
        std::cell::Cell::new(Faults { crash_at: 0, no_links: false, full_disk: false })
    };
    pub(crate) static MEANWHILE: std::cell::RefCell<Box<dyn Fn(u8)>> = std::cell::RefCell::new(Box::new(|_| {}));
}

// A test does something here that comes from another program, or unwinds, so that nothing after it
// runs, as in a crash. The numbers up to 6 are the steps of a change, and the others those of
// `store.rs` and `conn.rs`.
pub(crate) fn step(_at: u8) {
    #[cfg(test)]
    {
        MEANWHILE.with_borrow(|run| run(_at));
        if FAULTS.get().crash_at == _at {
            std::panic::resume_unwind(Box::new(_at));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::rc::Rc;
    use std::time::Duration;

    const CLIPS: i64 = 300;

    fn with<T>(faults: Faults, run: impl FnOnce() -> T) -> T {
        let before = FAULTS.replace(faults);
        let result = run();
        FAULTS.set(before);
        result
    }

    const FINE: Faults = Faults {
        crash_at: 0,
        no_links: false,
        full_disk: false,
    };

    // Runs `other` at every step of a change.
    fn meanwhile<T>(other: impl Fn(u8) + 'static, run: impl FnOnce() -> T) -> T {
        MEANWHILE.set(Box::new(other));
        let result = run();
        MEANWHILE.set(Box::new(|_| {}));
        result
    }

    fn history(folder: &Path) -> PathBuf {
        let db = folder.join("h.db");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(&format!(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE clips (id INTEGER PRIMARY KEY, data BLOB);
             CREATE VIRTUAL TABLE clip_text USING fts5(text, content='', tokenize='trigram');
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {CLIPS})
             INSERT INTO clips SELECT i, randomblob(2000) FROM n;
             INSERT INTO clip_text (rowid, text) SELECT id, 'clip ' || id || ' text' FROM clips;"
        ))
        .unwrap();
        db
    }

    fn encrypted(folder: &Path) -> (PathBuf, DbKey) {
        let db = history(folder);
        let key = DbKey::random().unwrap();
        write_check(&db, &key);
        switch(&db, None, Some(&key)).unwrap();
        (db, key)
    }

    // A key file that no password opens, because stretching one takes half a second.
    fn write_check(db: &Path, key: &DbKey) {
        let zeros = |bytes: usize| "00".repeat(bytes);
        let numbers = [16, 24, 32, 16].map(zeros).join(" ");
        let line = format!("{MEMORY} {PASSES} {LANES} {numbers}");
        KeyFile(vec![
            KEY_FILE_HEADER.into(),
            format!("check {}", key.check()),
            format!("password {line} {}", checksum(&line)),
        ])
        .write(db)
        .unwrap();
    }

    fn assert_whole(db: &Path, key: Option<&DbKey>) {
        assert_eq!(is_encrypted(db).unwrap(), key.is_some());
        let conn = open(db, key).unwrap();
        let number = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(number("SELECT count(*) FROM clips"), CLIPS);
        assert_eq!(
            number("SELECT rowid FROM clip_text WHERE clip_text MATCH '\"clip 77 \"'"),
            77
        );
    }

    // Without the lock file, which is always there.
    fn files(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|name| !name.ends_with(".lock"))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn interrupted_change_keeps_a_working_file() {
        for (on, no_links, crash_at) in [true, false]
            .into_iter()
            .flat_map(|on| [true, false].map(|links| (on, links)))
            .flat_map(|(on, links)| (1..=6).map(move |at| (on, links, at)))
        {
            let case = format!("on: {on}, no links: {no_links}, step {crash_at}");
            let dir = tempfile::tempdir().unwrap();
            let (db, key) = if on {
                let db = history(dir.path());
                let key = DbKey::random().unwrap();
                write_check(&db, &key);
                (db, key)
            } else {
                encrypted(dir.path())
            };
            let (from, to) = if on {
                (None, Some(&key))
            } else {
                (Some(&key), None)
            };
            let faults = Faults {
                crash_at,
                no_links,
                ..FINE
            };
            let done = with(FINE, || {
                FAULTS.set(faults);
                catch_unwind(AssertUnwindSafe(|| switch(&db, from, to).unwrap()))
            });
            // Nothing is overwritten on the way back to a plain file.
            assert_eq!(done.is_ok(), !on && crash_at == 6, "{case}");

            let changed = crash_at >= 5;
            let (now, found) = if on == changed {
                (Some(&key), Found::Encrypted)
            } else {
                (None, Found::Plain)
            };
            assert_eq!(clean_up(&db).unwrap(), found, "{case}");
            assert_whole(&db, now);
            if let Some(key) = now {
                delete_copies(&db, key);
            }
            // Nobody can tell whether the key file is the new one or was there before.
            let wanted: &[&str] = if on || now.is_some() {
                &["h.db", "h.db.key"]
            } else {
                &["h.db"]
            };
            assert_eq!(files(dir.path()), wanted, "{case}");
        }
    }

    // SQLite says what it takes from a log that was cut or changed: without a first page in the file,
    // it can only read the history if the log has one.
    #[test]
    fn the_first_page_is_found_in_a_log_whenever_sqlite_finds_it() {
        let dir = tempfile::tempdir().unwrap();
        let (db, copy) = (history(dir.path()), dir.path().join("copy.db"));
        let conn = open(&db, None).unwrap();
        // Starts the log again, over the frames of the last one.
        conn.query_row("PRAGMA wal_checkpoint(RESTART)", [], |_| Ok(()))
            .unwrap();
        for i in 1..=12 {
            // Every third one needs new pages, and only then is the first page written.
            let size = if i % 3 == 0 { 9000 } else { 0 };
            conn.execute_batch(&format!(
                "BEGIN; UPDATE clips SET data = zeroblob(2000) WHERE id = {i};
                 INSERT INTO clips SELECT NULL, zeroblob({size}) WHERE {size} > 0; COMMIT"
            ))
            .unwrap();
        }
        let log = fs::read(beside(&db, "-wal")).unwrap();
        let mut bytes = fs::read(&db).unwrap();
        bytes[..4096].fill(0);

        let (mut with, mut without) = (0, 0);
        let mut check = |log: &[u8], what: &str| {
            fs::write(&copy, &bytes).unwrap();
            fs::write(beside(&copy, "-wal"), log).unwrap();
            let found = first_page_in(log);
            assert_eq!(is_plain(&copy).unwrap(), found.is_some(), "{what}");
            let conn = Connection::open(&copy).unwrap();
            let read = conn.query_row("SELECT count(*) FROM clips", [], |_| Ok(()));
            assert_eq!(found.is_some(), read.is_ok(), "{what}: {read:?}");
            assert!(found.is_none_or(|start| start == PLAIN_HEADER), "{what}");
            *(if found.is_some() {
                &mut with
            } else {
                &mut without
            }) += 1;
            drop(conn);
            let _ = fs::remove_file(beside(&copy, "-shm"));
        };
        check(&log, "whole");
        check(&log[..20], "cut header");
        let frames = (log.len() - 32) / 4120;
        for frames in 0..frames {
            check(&log[..32 + frames * 4120], &format!("{frames} frames"));
            check(
                &log[..32 + frames * 4120 + 500],
                &format!("{frames} frames and a part"),
            );
            let mut changed = log.clone();
            changed[32 + frames * 4120 + 2000] ^= 1;
            check(&changed, &format!("frame {frames} changed"));
        }
        for at in [0, 5, 12, 17, 25] {
            let mut changed = log.clone();
            changed[at] ^= 1;
            check(&changed, &format!("byte {at} of the header"));
        }
        assert!(with > 20 && without > 10, "{with} {without}");
    }

    const MARKER: &str = "PLAINTEXTMARKER";

    fn mark(db: &Path) {
        let conn = open(db, None).unwrap();
        conn.execute("UPDATE clips SET data = ?1 WHERE id = 5", [MARKER])
            .unwrap();
    }

    fn holds_marker(path: &Path) -> bool {
        let bytes = fs::read(path).unwrap();
        bytes.windows(MARKER.len()).any(|w| w == MARKER.as_bytes())
    }

    // The second name shows what is left on the disk after the old file is deleted.
    #[test]
    fn the_old_history_is_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let db = history(dir.path());
        mark(&db);
        let (old, witness) = (beside(&db, ".old"), dir.path().join("witness"));
        let link = {
            let witness = witness.clone();
            move |at| {
                if at == 4 {
                    fs::hard_link(&old, &witness).unwrap();
                    assert!(holds_marker(&witness));
                }
            }
        };
        meanwhile(link, || encrypt(&db, "password").unwrap());
        assert_eq!(files(dir.path()), ["h.db", "h.db.key", "witness"]);
        assert!(!holds_marker(&witness));
    }

    // Turning it off has written it, and could neither swap nor delete it.
    #[test]
    fn a_readable_copy_is_reported_and_overwritten() {
        for full_disk in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (db, key) = encrypted(dir.path());
            assert_eq!(plain_copy(&db), None);
            let other = tempfile::tempdir().unwrap();
            mark(&history(other.path()));
            let (new, witness) = (beside(&db, ".new"), dir.path().join("witness"));
            fs::copy(other.path().join("h.db"), &new).unwrap();
            fs::hard_link(&new, &witness).unwrap();
            assert_eq!(plain_copy(&db), Some(new));

            // As long as nobody has opened the history, this can be the last copy.
            assert_eq!(clean_up(&db).unwrap(), Found::Encrypted);
            delete_copies(&db, &DbKey::random().unwrap());
            assert_eq!(plain_copy(&db), Some(beside(&db, ".new")));

            with(Faults { full_disk, ..FINE }, || delete_copies(&db, &key));
            assert_eq!(plain_copy(&db), None);
            assert_eq!(files(dir.path()), ["h.db", "h.db.key", "witness"]);
            assert_eq!(holds_marker(&witness), full_disk);
            assert_whole(&db, Some(&key));
        }
    }

    // Windows needs the old history closed before the last two renames.
    const LOCKED_UNTIL: u8 = if cfg!(windows) { 3 } else { 4 };

    // This copy is not complete, so it does not take the place.
    #[test]
    fn a_readable_copy_stays_until_there_is_a_history_again() {
        let dir = tempfile::tempdir().unwrap();
        let (db, key) = encrypted(dir.path());
        let whole = fs::read(&db).unwrap();
        fs::remove_file(&db).unwrap();
        let other = tempfile::tempdir().unwrap();
        mark(&history(other.path()));
        let (new, witness) = (beside(&db, ".new"), dir.path().join("witness"));
        fs::copy(other.path().join("h.db"), &new).unwrap();
        fs::hard_link(&new, &witness).unwrap();
        assert!(holds_marker(&witness));

        assert_eq!(clean_up(&db).unwrap(), Found::KeyOnly);
        delete_copies(&db, &key);
        assert_eq!(files(dir.path()), ["h.db.key", "h.db.new", "witness"]);
        fs::write(&db, whole).unwrap();
        delete_copies(&db, &key);
        assert_eq!(files(dir.path()), ["h.db", "h.db.key", "witness"]);
        assert!(!holds_marker(&witness));
    }

    // It would be missing from the new history, or readable in a log beside it.
    #[test]
    fn nobody_adds_a_clip_during_a_change() {
        for (on, no_links) in [(true, false), (true, true), (false, false), (false, true)] {
            let (dir, crashed) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let (db, key) = if on {
                let db = history(dir.path());
                let key = DbKey::random().unwrap();
                write_check(&db, &key);
                (db, key)
            } else {
                encrypted(dir.path())
            };
            let (path, folder) = (db.clone(), crashed.path().to_owned());
            let old = (!on).then(|| DbKey::from_bytes(key.bytes()).unwrap());
            let tries = Rc::new(Cell::new(0));
            let counted = tries.clone();
            let add = move |at| {
                if at > LOCKED_UNTIL {
                    return;
                }
                let refused = open(&path, old.as_ref()).and_then(|conn| {
                    conn.busy_timeout(Duration::ZERO)?;
                    Ok(conn.execute("INSERT INTO clips VALUES (NULL, 'late')", [])?)
                });
                // Without hard links, the history has no name just before the swap.
                let is_gone = at == 4 && no_links;
                let is_expected = match &refused {
                    Err(LockError::Busy) => !is_gone,
                    Err(LockError::Db(e)) => {
                        is_gone && e.sqlite_error_code() == Some(ErrorCode::CannotOpen)
                    }
                    _ => false,
                };
                assert!(
                    is_expected,
                    "on: {on}, no links: {no_links}, step {at}: {refused:?}"
                );
                counted.set(counted.get() + 1);
                // What a crash would leave, with the locked history still open.
                if at == 3 {
                    for name in files(path.parent().unwrap()) {
                        fs::copy(path.with_file_name(&name), folder.join(name)).unwrap();
                    }
                }
            };
            let (from, to) = if on {
                (None, Some(&key))
            } else {
                (Some(&key), None)
            };
            let faults = Faults { no_links, ..FINE };
            with(faults, || {
                meanwhile(add, || switch(&db, from, to).unwrap());
            });
            assert_eq!(tries.get(), LOCKED_UNTIL);
            assert_whole(&db, to);
            let wanted: &[&str] = if on { &["h.db", "h.db.key"] } else { &["h.db"] };
            assert_eq!(files(dir.path()), wanted);

            // Between the swap and the closing, the emptied journal of the old one is still there.
            let journal = beside(&db, "-journal");
            fs::copy(crashed.path().join("h.db-journal"), &journal).unwrap();
            assert_whole(&db, to);
            let conn = open(&db, to).unwrap();
            conn.execute_batch("PRAGMA journal_mode = WAL").unwrap();
            assert!(!journal.exists());
            drop(conn);

            let db = crashed.path().join("h.db");
            finish_or_undo(&db).unwrap();
            assert_whole(&db, from);
            if on {
                write_check(&db, &key);
            }
            switch(&db, from, to).unwrap();
            assert_whole(&db, to);
            assert_eq!(files(crashed.path()), wanted);
        }
    }

    // The emptied journal of the old history is still there then, except on Windows, where the history
    // is closed by now.
    #[test]
    fn a_crash_before_the_swap_leaves_nothing_behind_without_hard_links() {
        for on in [true, false] {
            let (dir, crashed) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let (db, key) = if on {
                let db = history(dir.path());
                let key = DbKey::random().unwrap();
                write_check(&db, &key);
                (db, key)
            } else {
                encrypted(dir.path())
            };
            let (from, to) = if on {
                (None, Some(&key))
            } else {
                (Some(&key), None)
            };
            let (path, folder) = (db.clone(), crashed.path().to_owned());
            let crash = move |at| {
                if at == 4 {
                    for name in files(path.parent().unwrap()) {
                        fs::copy(path.with_file_name(&name), folder.join(name)).unwrap();
                    }
                }
            };
            let faults = Faults {
                no_links: true,
                ..FINE
            };
            with(faults, || {
                meanwhile(crash, || switch(&db, from, to).unwrap());
            });

            let db = crashed.path().join("h.db");
            assert!(!db.exists());
            assert_eq!(beside(&db, "-journal").exists(), !cfg!(windows));
            let _ = clean_up(&db).unwrap();
            delete_copies(&db, &key);
            assert_whole(&db, from);
            assert_eq!(files(crashed.path()), ["h.db", "h.db.key"], "on: {on}");
        }
    }

    // On a drive without hard links it could put the old file back over the new one.
    #[test]
    fn nobody_cleans_up_during_a_change() {
        for no_links in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let db = history(dir.path());
            let other = || {
                let db = db.clone();
                move |at| {
                    let refused = clean_up(&db);
                    assert!(matches!(refused, Err(LockError::InUse)), "step {at}");
                }
            };
            with(Faults { no_links, ..FINE }, || {
                let key = meanwhile(other(), || encrypt(&db, "password").unwrap());
                assert_whole(&db, Some(&key));
                meanwhile(other(), || decrypt(&db, &key).unwrap());
                assert_whole(&db, None);
            });
        }
    }

    #[test]
    fn a_copy_that_lacks_a_clip_is_not_taken() {
        let dir = tempfile::tempdir().unwrap();
        let (db, key) = encrypted(dir.path());
        let new = beside(&db, ".new");
        let lose = move |at| {
            if at == 2 {
                let conn = open(&new, None).unwrap();
                conn.execute("DELETE FROM clips WHERE id = 5", []).unwrap();
            }
        };
        let refused = meanwhile(lose, || decrypt(&db, &key));
        assert!(matches!(refused, Err(LockError::CopyFailed)));
        assert_whole(&db, Some(&key));
        assert_eq!(files(dir.path()), ["h.db", "h.db.key"]);
    }

    #[test]
    fn works_without_hard_links() {
        let dir = tempfile::tempdir().unwrap();
        with(
            Faults {
                no_links: true,
                ..FINE
            },
            || {
                let (db, key) = encrypted(dir.path());
                assert_whole(&db, Some(&key));
                assert_eq!(files(dir.path()), ["h.db", "h.db.key"]);
                decrypt(&db, &key).unwrap();
                assert_whole(&db, None);
                assert_eq!(files(dir.path()), ["h.db"]);
            },
        );
    }

    #[test]
    fn a_key_file_that_cannot_be_replaced_keeps_only_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let db = history(dir.path());
        fs::write(beside(&db, ".key"), "of another history").unwrap();
        fs::create_dir_all(beside(&db, ".key-new").join("x")).unwrap();
        assert!(encrypt(&db, "correct horse").is_err());
        assert_whole(&db, None);
        let key_file = fs::read_to_string(beside(&db, ".key")).unwrap();
        assert_eq!(key_file, "of another history");
        assert_eq!(files(dir.path()), ["h.db", "h.db.key", "h.db.key-new"]);
    }

    // As after a swap that failed half way, when the history did not get its name back either.
    #[test]
    fn a_history_that_has_only_its_other_name_is_not_deleted_as_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        let (db, key) = encrypted(dir.path());
        fs::rename(&db, beside(&db, ".old")).unwrap();
        delete_copies(&db, &key);
        assert_eq!(clean_up(&db).unwrap(), Found::Encrypted);
        assert_whole(&db, Some(&key));
    }

    // The history has just been opened with this key, and the key file is there.
    #[test]
    fn a_change_that_fails_at_its_end_leaves_no_readable_copy() {
        let dir = tempfile::tempdir().unwrap();
        let (db, key) = encrypted(dir.path());
        fs::create_dir_all(beside(&db, ".old").join("x")).unwrap();
        assert!(decrypt(&db, &key).is_err());
        assert!(is_encrypted(&db).unwrap());
        assert!(!beside(&db, ".new").exists());
    }

    #[test]
    fn full_disk_leaves_the_old_history() {
        let full = |e: LockError| assert!(matches!(e, LockError::DriveFull), "{e:?}");
        let faults = Faults {
            full_disk: true,
            ..FINE
        };
        let dir = tempfile::tempdir().unwrap();
        let db = history(dir.path());
        let key = DbKey::random().unwrap();
        write_check(&db, &key);
        full(with(faults, || switch(&db, None, Some(&key))).unwrap_err());
        assert_whole(&db, None);
        assert_eq!(files(dir.path()), ["h.db", "h.db.key"]);

        let dir = tempfile::tempdir().unwrap();
        let (db, key) = encrypted(dir.path());
        full(with(faults, || decrypt(&db, &key)).unwrap_err());
        assert_whole(&db, Some(&key));
        assert_eq!(files(dir.path()), ["h.db", "h.db.key"]);
    }

    #[test]
    fn a_copy_from_an_earlier_try_stays_if_there_is_no_room_for_another() {
        let dir = tempfile::tempdir().unwrap();
        let db = history(dir.path());
        let conn = open(&db, None).unwrap();
        conn.execute_batch("PRAGMA user_version = 1").unwrap();
        drop(conn);
        let copy = fs::read(&db).unwrap();
        let key = DbKey::random().unwrap();
        write_check(&db, &key);
        switch(&db, None, Some(&key)).unwrap();
        fs::remove_file(beside(&db, ".key")).unwrap();
        fs::write(beside(&db, ".new"), &copy).unwrap();
        let faults = Faults {
            full_disk: true,
            ..FINE
        };
        for _ in 0..2 {
            let e = with(faults, || decrypt(&db, &key)).unwrap_err();
            assert!(matches!(e, LockError::DriveFull), "{e:?}");
            assert!(fs::read(beside(&db, ".old")).unwrap() == copy);
            assert_eq!(files(dir.path()), ["h.db", "h.db.old"]);
        }
        decrypt(&db, &key).unwrap();
        assert_whole(&db, None);
        assert_eq!(files(dir.path()), ["h.db"]);
    }

    #[test]
    fn a_full_drive_is_the_same_wherever_it_shows_up() {
        use io::ErrorKind::{FileTooLarge, PermissionDenied, QuotaExceeded, StorageFull};
        for kind in [StorageFull, QuotaExceeded, FileTooLarge] {
            let e = io::Error::from(kind).into();
            assert!(matches!(e, LockError::DriveFull), "{e:?}");
        }
        for code in [ffi::SQLITE_FULL, ffi::SQLITE_IOERR_SHMSIZE] {
            assert!(matches!(sqlite_error(code), LockError::DriveFull), "{code}");
        }
        let e = io::Error::from(PermissionDenied).into();
        assert!(matches!(e, LockError::Io(_)), "{e:?}");
        assert!(matches!(
            sqlite_error(ffi::SQLITE_READONLY),
            LockError::Db(_)
        ));
    }

    // These numbers mean something else on the other systems.
    #[test]
    fn a_file_that_another_program_holds_is_busy_on_windows() {
        for code in [32, 33] {
            let e = io::Error::from_raw_os_error(code).into();
            assert_eq!(matches!(e, LockError::Busy), cfg!(windows), "{e:?}");
        }
    }

    // Two things went wrong: the old file could not be deleted, and then the key file was lost.
    #[test]
    fn the_last_readable_copy_stays_while_nobody_can_open_the_history() {
        type Change = fn(&Path);
        let gone: Change = |key| fs::remove_file(key).unwrap();
        let rubbish: Change = |key| fs::write(key, "rubbish").unwrap();
        let one_digit: Change = |key| {
            let file = fs::read_to_string(key).unwrap();
            fs::write(key, file.replace(" 00", " 10")).unwrap();
        };
        let cut: Change = |key| fs::write(key, format!("{KEY_FILE_HEADER}\n")).unwrap();
        for (what, lose) in [
            ("gone", gone),
            ("rubbish", rubbish),
            ("digit", one_digit),
            ("cut", cut),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let db = history(dir.path());
            let before = fs::read(&db).unwrap();
            let (key, old) = (DbKey::random().unwrap(), beside(&db, ".old"));
            write_check(&db, &key);
            switch(&db, None, Some(&key)).unwrap();
            fs::write(&old, &before).unwrap();
            lose(&beside(&db, ".key"));
            assert_eq!(clean_up(&db).unwrap(), Found::Encrypted, "{what}");
            assert_eq!(plain_copy(&db), Some(old.clone()), "{what}");
            assert!(fs::read(&old).unwrap() == before, "{what}");

            // Once the lost one is out of the way, the readable one takes its place.
            fs::rename(&db, dir.path().join("away")).unwrap();
            assert_eq!(clean_up(&db).unwrap(), Found::Plain, "{what}");
            assert_whole(&db, None);

            // With the key file it goes as soon as the key has opened the history.
            fs::rename(dir.path().join("away"), &db).unwrap();
            fs::write(&old, &before).unwrap();
            write_check(&db, &key);
            assert_eq!(clean_up(&db).unwrap(), Found::Encrypted, "{what}");
            assert!(old.exists(), "{what}");
            delete_copies(&db, &key);
            assert!(!old.exists() && plain_copy(&db).is_none(), "{what}");
        }
    }

    #[test]
    fn no_key_file_no_switch() {
        let dir = tempfile::tempdir().unwrap();
        let db = history(dir.path());
        let key = DbKey::random().unwrap();
        let refused = switch(&db, None, Some(&key));
        assert!(matches!(refused, Err(LockError::KeyFileMissing)));
        assert_whole(&db, None);
        assert_eq!(files(dir.path()), ["h.db"]);

        write_check(&db, &DbKey::random().unwrap());
        assert!(matches!(
            switch(&db, None, Some(&key)),
            Err(LockError::WrongKey)
        ));
        assert_whole(&db, None);
    }

    // The old file is damaged in its search index, which copies without an error.
    #[test]
    fn a_broken_copy_is_not_taken() {
        let dir = tempfile::tempdir().unwrap();
        let db = history(dir.path());
        let conn = open(&db, None).unwrap();
        conn.execute_batch("UPDATE clip_text_data SET block = zeroblob(50) WHERE id > 100")
            .unwrap();
        drop(conn);
        let key = DbKey::random().unwrap();
        write_check(&db, &key);
        assert!(matches!(
            switch(&db, None, Some(&key)),
            Err(LockError::Damaged)
        ));
        assert!(is_plain(&db).unwrap());
        assert_eq!(files(dir.path()), ["h.db", "h.db.key"]);
    }

    // SQLite notices this one while it copies.
    #[test]
    fn a_page_that_cannot_be_read_counts_as_damage() {
        let dir = tempfile::tempdir().unwrap();
        let db = history(dir.path());
        let conn = open(&db, None).unwrap();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap();
        drop(conn);
        let mut bytes = fs::read(&db).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle..].fill(0xff);
        fs::write(&db, bytes).unwrap();
        let key = DbKey::random().unwrap();
        write_check(&db, &key);
        let refused = switch(&db, None, Some(&key));
        assert!(matches!(refused, Err(LockError::Damaged)), "{refused:?}");
        assert!(is_plain(&db).unwrap());
        assert_eq!(files(dir.path()), ["h.db", "h.db.key"]);
    }
}
