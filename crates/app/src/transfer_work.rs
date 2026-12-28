//! What an import, an export, a backup and a restore do with files and with the history. Nothing here
//! knows the window, and all of it can take long, so it never runs on the thread that draws.

use crate::backup_plan::{self, Look};
use crate::data_folder::HISTORY;
use crate::transfer_view::{BackupFile, Failure, FileKind, Form, Source, file_kind, screen};
use crate::unlock_view::key_file;
use crate::worker::now_ms;
use hoardling_core::archive::{self, ArchiveError, Reader};
use hoardling_core::ditto::{self, DittoDb, DittoError};
use hoardling_core::lock::{self, DbKey, LockError};
use hoardling_core::text_export::{TextExport, TextFormat, save_image};
use hoardling_core::{
    CleanUp, ClipId, Error, ImportError, Incoming, Outcome, Skipped, Store, Unlock, check_backup,
    count_clips, holds_only_ours, merge, read_only_address, restore_while,
};
use hoardling_sys::utc_offset_minutes;
use rusqlite::{Connection, OpenFlags};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

// The most that one step of a clean-up gives back, so that a cancel does not wait for long.
const PAGES_AT_ONCE: u32 = 256;
const ROWS_AT_ONCE: u32 = 1000;

/// Gets how much is done and of how much, if that is known. The work ends once it says `false`.
pub type GoesOn<'a> = dyn FnMut(u64, Option<u64>) -> bool + 'a;

/// Why work did not come to its end. The history is as it was, and no file was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    Cancelled,
    Failed(Failure),
}

impl From<Failure> for Stopped {
    fn from(failure: Failure) -> Stopped {
        Stopped::Failed(failure)
    }
}

impl From<Error> for Stopped {
    fn from(error: Error) -> Stopped {
        match error {
            Error::Cancelled => Stopped::Cancelled,
            error => Failure::from_store(&error).into(),
        }
    }
}

impl From<io::Error> for Stopped {
    fn from(error: io::Error) -> Stopped {
        Failure::from_io(&error).into()
    }
}

/// Whether Ditto has a database where it usually is, for the offer at the first start. Opens nothing.
pub fn ditto_available(app_data: [Option<PathBuf>; 2]) -> bool {
    !ditto::usual_places(app_data).is_empty()
}

/// A file that can be imported, with the number of its clips if that can be told without reading them.
pub enum Found {
    Ditto(DittoDb),
    History(PathBuf, Option<u64>),
    /// An encrypted history, and its password once the person has given it.
    Encrypted(PathBuf, Option<Zeroizing<String>>),
    Export(PathBuf, Option<u64>),
}

impl Found {
    pub fn source(&self) -> Source {
        match self {
            Found::Ditto(_) => Source::Ditto,
            Found::History(..) | Found::Encrypted(..) => Source::History,
            Found::Export(..) => Source::Export,
        }
    }

    pub fn clips(&self) -> Option<u64> {
        match self {
            Found::Ditto(db) => Some(db.len()),
            Found::History(_, clips) | Found::Export(_, clips) => *clips,
            Found::Encrypted(..) => None,
        }
    }
}

/// What the file at `path` is. Never for the history that is open, see `Store::is_at`. `ditto` says that
/// the person meant a database of Ditto, which changes only the words for an encrypted one.
pub fn look(path: &Path, ditto: bool) -> Result<Found, Failure> {
    match kind_of(path)? {
        FileKind::Database => match ditto::open(path) {
            Ok(db) => Ok(Found::Ditto(db)),
            Err(DittoError::NotDitto) => {
                Ok(Found::History(path.to_path_buf(), count_at_rest(path)))
            }
            Err(e) => Err(Failure::from_ditto(&e)),
        },
        FileKind::Export => {
            let clips = File::open(path).ok().and_then(archive::count);
            Ok(Found::Export(path.to_path_buf(), clips))
        }
        FileKind::Settings => Err(Failure::SettingsFile),
        FileKind::Encrypted if ditto => Err(Failure::DittoEncrypted),
        FileKind::Encrypted if has_key_file(path) => Ok(Found::Encrypted(path.to_path_buf(), None)),
        FileKind::Encrypted => Err(Failure::Encrypted),
        FileKind::TooNew => Err(Failure::TooNew),
        FileKind::Other => Err(Failure::NotOurs),
    }
}

/// Nothing opens an encrypted history without it. Whose file it is does not matter here: the person has
/// picked the history, and on a drive from another computer everything belongs to another account.
fn has_key_file(history: &Path) -> bool {
    key_file(history).is_file()
}

fn kind_of(path: &Path) -> Result<FileKind, Failure> {
    let read = || {
        let file = File::open(path)?;
        let length = file.metadata()?.len();
        let mut head = Vec::new();
        file.take(4096).read_to_end(&mut head)?;
        Ok(file_kind(&head, length))
    };
    read().map_err(|e| Failure::from_io(&e))
}

/// Takes over all of it or, after an error or a cancel, nothing.
pub fn import(
    store: &mut Store,
    found: Found,
    other_computers: bool,
    goes_on: &mut GoesOn<'_>,
) -> Result<Outcome, Stopped> {
    let judge = |clip: Result<Incoming, Skipped>| clip.and_then(|c| screen(c, other_computers));
    match found {
        Found::Ditto(mut db) => {
            let all = Some(db.len());
            let done = store.import(
                |take| db.clips(|clip| take(judge(clip))),
                |taken| goes_on(taken, all),
            );
            done.map_err(|e| why_not(e, Failure::from_ditto))
        }
        Found::History(..) | Found::Encrypted(..) => {
            let (path, password) = match found {
                Found::Encrypted(path, password) => (path, password),
                Found::History(path, _) => (path, None),
                _ => return Err(Failure::Unexpected.into()),
            };
            let password = password.as_ref().map(|password| password.as_str());
            let not_ours = |e: &Error| match e {
                // Any other database would be told that somebody has changed it.
                Error::NotOurs => Failure::NotOurs,
                Error::StillOpen => Failure::OwnHistory,
                e => Failure::from_store(e),
            };
            let db = merge::open(&path, password, store).map_err(|e| not_ours(&e))?;
            let all = Some(db.len());
            let done = store.import(
                |take| db.clips(|clip| take(judge(clip))),
                |taken| goes_on(taken, all),
            );
            done.map_err(|e| why_not(e, not_ours))
        }
        Found::Export(path, _) => {
            let done = store.import(
                |take| {
                    for entry in Reader::new(BufReader::new(File::open(&path)?))? {
                        if !take(judge(Ok(entry?.into()))) {
                            break;
                        }
                    }
                    Ok(())
                },
                |taken| goes_on(taken, None),
            );
            done.map_err(|e| why_not(e, Failure::from_archive))
        }
    }
}

fn why_not<E>(error: ImportError<E>, read: impl Fn(&E) -> Failure) -> Stopped {
    match error {
        ImportError::Cancelled => Stopped::Cancelled,
        ImportError::Read(e) => read(&e).into(),
        ImportError::Store(e) => e.into(),
    }
}

pub struct Export {
    /// `None` for the whole history.
    pub clips: Option<Vec<ClipId>>,
    pub form: Form,
    /// What stands between two clips in plain text.
    pub separator: String,
    /// An old file there is replaced once the new one is complete.
    pub to: PathBuf,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Exported {
    pub written: u64,
    /// They have no form in such a file.
    pub left_out: u64,
    /// They expire or are wiped after a paste, and nothing would remove them from the file. Only counted
    /// for the whole history: whoever selects one wants it.
    pub temporary: u64,
}

pub fn export(
    store: &Store,
    export: &Export,
    goes_on: &mut GoesOn<'_>,
) -> Result<Exported, Stopped> {
    if store.is_at(&export.to) {
        return Err(Failure::OwnHistory.into());
    }
    let (mut ids, mut bytes, mut temporary) = (Vec::new(), 0, 0);
    let mut add = |id, size| {
        ids.push(id);
        bytes += size;
    };
    match &export.clips {
        Some(chosen) => {
            for id in chosen {
                add(*id, store.row(*id)?.map_or(0, |row| row.size));
            }
        }
        None => {
            let mut before = None;
            loop {
                let rows = store.recent(ROWS_AT_ONCE, before)?;
                let Some(last) = rows.last() else { break };
                before = Some(last.seq);
                for row in &rows {
                    let details = store.details(row.id)?;
                    if details.is_some_and(|d| d.expires_at.is_some() || d.wipe_after_paste) {
                        temporary += 1;
                    } else {
                        add(row.id, row.size);
                    }
                }
            }
        }
    }
    let file = beside(&export.to)?;
    let mut cancelled = false;
    let counted = |done| {
        cancelled = !goes_on(done, Some(bytes));
        !cancelled
    };
    let mut images = Images::beside(&export.to);
    let written = match text_format(export) {
        None => store
            .export(&ids, Counted::new(file.as_file(), counted))
            .map_err(io::Error::from),
        Some(format) => write_text(store, &ids, format, file.as_file(), &mut images, counted),
    };
    let done = match written {
        _ if cancelled => Err(Stopped::Cancelled),
        Err(e) => Err(e.into()),
        Ok(written) => put(file, &export.to).map(|()| Exported {
            written,
            left_out: (ids.len() as u64).saturating_sub(written),
            temporary,
        }),
    };
    if done.is_err() {
        images.take_back();
    }
    done
}

fn text_format(export: &Export) -> Option<TextFormat> {
    match export.form {
        Form::Hoard => None,
        Form::Text => Some(TextFormat::Lines {
            separator: export.separator.clone(),
        }),
        Form::Csv => Some(TextFormat::Csv {
            utc_offset: utc_offset_minutes,
        }),
    }
}

/// The store writes its own form into a pipe, and a second thread makes text and images of it.
fn write_text(
    store: &Store,
    ids: &[ClipId],
    format: TextFormat,
    file: &File,
    images: &mut Images,
    counted: impl FnMut(u64) -> bool,
) -> io::Result<u64> {
    let (from, to) = io::pipe()?;
    thread::scope(|scope| {
        let made = scope.spawn(move || {
            let mut text = TextExport::new(BufWriter::new(file), format)?;
            let mut written = 0;
            for entry in Reader::new(BufReader::new(from)).map_err(broken)? {
                let entry = entry.map_err(broken)?;
                let has_text = text.add(&entry)?;
                let offset = utc_offset_minutes(entry.used_at);
                let has_image = match save_image(&images.folder, &entry, offset) {
                    Ok(Some(path)) => {
                        images.saved.push(path);
                        true
                    }
                    Err(e) if e.kind() == ErrorKind::StorageFull => return Err(e),
                    // Such as a name that is too long there. The others can still be written.
                    Ok(None) | Err(_) => false,
                };
                written += u64::from(has_text || has_image);
            }
            text.finish()?;
            Ok(written)
        });
        let sent = store.export(ids, Counted::new(to, counted));
        let made = made
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("the text could not be made")));
        match sent.map_err(io::Error::from) {
            // The other thread has stopped reading and says why.
            Err(e) if e.kind() != ErrorKind::BrokenPipe => Err(e),
            _ => made,
        }
    })
}

fn broken(error: ArchiveError) -> io::Error {
    match error {
        ArchiveError::Io(e) => e,
        e => io::Error::other(e),
    }
}

/// The images of a text export, which go into a folder beside it.
struct Images {
    folder: PathBuf,
    was_there: bool,
    saved: Vec<PathBuf>,
}

impl Images {
    fn beside(file: &Path) -> Images {
        let mut name = file.file_stem().unwrap_or_default().to_os_string();
        name.push("-images");
        let folder = file.with_file_name(name);
        Images {
            was_there: folder.exists(),
            folder,
            saved: Vec::new(),
        }
    }

    fn take_back(self) {
        for image in &self.saved {
            let _ = fs::remove_file(image);
        }
        if self.was_there {
            return;
        }
        // Only what is empty goes, the inner ones first.
        for image in &self.saved {
            let folders = image.ancestors().skip(1);
            for folder in folders.take_while(|folder| folder.starts_with(&self.folder)) {
                let _ = fs::remove_dir(folder);
            }
        }
    }
}

struct Counted<W, F> {
    out: W,
    done: u64,
    goes_on: F,
}

impl<W: Write, F: FnMut(u64) -> bool> Counted<W, F> {
    fn new(out: W, goes_on: F) -> Counted<W, F> {
        Counted {
            out,
            done: 0,
            goes_on,
        }
    }
}

impl<W: Write, F: FnMut(u64) -> bool> Write for Counted<W, F> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if !(self.goes_on)(self.done) {
            return Err(io::Error::other("cancelled"));
        }
        let written = self.out.write(data)?;
        self.done += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// A file with another name until it is complete, so that nobody takes half of it for the whole. Only the
/// person can open it, and it goes when it is dropped.
fn beside(to: &Path) -> Result<NamedTempFile, Failure> {
    let folder = to.parent().ok_or(Failure::Missing)?;
    let mut new = tempfile::Builder::new();
    new.prefix(".hoardling-").suffix(".tmp");
    new.tempfile_in(folder).map_err(|e| Failure::from_io(&e))
}

fn put(file: NamedTempFile, to: &Path) -> Result<(), Stopped> {
    match file.as_file().sync_all() {
        // Many network drives have no way to do it.
        Err(e) if !matches!(e.kind(), ErrorKind::Unsupported | ErrorKind::InvalidInput) => {
            return Err(e.into());
        }
        _ => {}
    }
    file.persist(to).map_err(|e| e.error)?;
    Ok(())
}

/// Writes the whole history to `to`, without what the person has deleted. So undo ends for that. `true`
/// when the history is damaged, and deleted text may be in the backup all the same.
pub fn back_up(
    store: &mut Store,
    history: &Path,
    to: &Path,
    goes_on: &mut GoesOn<'_>,
) -> Result<bool, Stopped> {
    if store.is_at(to) {
        return Err(Failure::OwnHistory.into());
    }
    // The backup would get the same key file.
    if let Some(key) = store.key()
        && lock::unlock_with_login(history, key.bytes()).is_ok()
        && lock::check_key_file(history).is_err()
    {
        return Err(Failure::NoPassword.into());
    }
    let mut rest = || {
        thread::sleep(Duration::from_millis(1));
        if goes_on(0, None) {
            Ok(())
        } else {
            Err(Stopped::Cancelled)
        }
    };
    if store.holds_deleted_text()? {
        store.end_undo()?;
        while store.purge_deleted(now_ms())? {
            rest()?;
        }
        while store.compact(PAGES_AT_ONCE)? == CleanUp::More {
            rest()?;
        }
    }
    let damaged = store.is_damaged()?;
    let copy = beside(to)?.into_temp_path();
    rest()?;
    store.backup(&copy)?;
    rest()?;
    let Some(key) = store.key() else {
        copy.persist(to).map_err(|e| e.error)?;
        return Ok(damaged);
    };
    // Nobody could open the backup without it, not even with the right password. So both are ready
    // before either of them takes the place of an older one.
    let own_key = key_file(&copy);
    let (folder, name) = (own_key.parent(), own_key.file_name());
    let (Some(folder), Some(name)) = (folder, name) else {
        return Err(Failure::Missing.into());
    };
    let mut new = tempfile::Builder::new();
    let mut key_copy = new.prefix(name).rand_bytes(0).tempfile_in(folder)?;
    io::copy(&mut File::open(key_file(history))?, &mut key_copy)?;
    if let Err(why) = lock::unlock_with_login(&copy, key.bytes()) {
        return Err(match why {
            LockError::Io(why) => why.into(),
            _ => Failure::KeyLost.into(),
        });
    }
    let older = match fs::read(key_file(to)) {
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        key => Some(key?),
    };
    // The key goes first: a readable backup opens beside it too, if this ends here.
    put(key_copy, &key_file(to))?;
    if let Err(e) = copy.persist(to) {
        // The older backup is still there.
        let _ = match older {
            Some(key) => fs::write(key_file(to), key),
            None => fs::remove_file(key_file(to)),
        };
        return Err(e.error.into());
    }
    Ok(damaged)
}

/// What a restore came to.
pub struct Restored {
    /// Where the history that was there is now.
    pub kept: Option<PathBuf>,
    pub failed: Option<Stopped>,
}

/// Nobody may have the history open. `password` is that of the backup, if it is encrypted.
pub fn restore(
    backup: &Path,
    password: Option<&str>,
    history: &Path,
    goes_on: &mut GoesOn<'_>,
) -> Restored {
    let before = kept_beside(history);
    let unlock = password.map(Unlock::Password);
    match restore_while(backup, unlock, history, &mut || goes_on(0, None)) {
        Ok(kept) => Restored { kept, failed: None },
        Err(e) => Restored {
            // It can have its new name already.
            kept: kept_beside(history)
                .into_iter()
                .find(|kept| !before.contains(kept)),
            failed: Some(e.into()),
        },
    }
}

fn kept_beside(history: &Path) -> Vec<PathBuf> {
    let folder = history
        .parent()
        .and_then(|folder| fs::read_dir(folder).ok());
    let is_kept = |path: &PathBuf| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let time = name
            .strip_prefix(HISTORY)
            .and_then(|rest| rest.strip_prefix(".kept-"));
        time.is_some_and(|time| time.bytes().all(|b| b.is_ascii_digit()))
    };
    let files = folder.into_iter().flatten().flatten();
    files.map(|file| file.path()).filter(is_kept).collect()
}

/// The number of clips of a backup, for `BackupPlan`.
/// `key` is that of the history. It opens the encrypted ones.
pub fn check(path: &Path, look: Look, key: Option<&DbKey>) -> Option<u64> {
    // Those from before the history was encrypted have no key file.
    let is_ours = || matches!(backup_plan::is_foreign(&key_file(path)), Ok(false));
    let fits = |key: &&DbKey| is_ours() && lock::unlock_with_login(path, key.bytes()).is_ok();
    let key = key.filter(fits);
    match look {
        Look::Whole => check_backup(path, key).ok(),
        Look::Quick => count(path, key).ok(),
    }
}

fn count(path: &Path, key: Option<&DbKey>) -> Result<u64, Error> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let mut conn =
        Connection::open_with_flags(read_only_address(path), flags).map_err(Error::Db)?;
    if let Some(key) = key {
        key.apply(&conn)?;
    }
    if !holds_only_ours(&mut conn)? {
        return Err(Error::NotOurs);
    }
    count_clips(&conn)
}

/// `None` while the newest clips are only in the log beside the file, where `count` does not look.
fn count_at_rest(path: &Path) -> Option<u64> {
    let mut log = path.as_os_str().to_owned();
    log.push("-wal");
    let has_more = fs::metadata(log).is_ok_and(|log| log.len() > 0);
    if has_more {
        None
    } else {
        count(path, None).ok()
    }
}

/// A file that the person picked to restore. Never for the history that is open.
pub fn look_at_backup(path: &Path) -> Result<BackupFile, Failure> {
    let encrypted = match kind_of(path)? {
        FileKind::Database => false,
        FileKind::Encrypted if has_key_file(path) => true,
        FileKind::Encrypted => return Err(Failure::Encrypted),
        FileKind::TooNew => return Err(Failure::TooNew),
        _ => return Err(Failure::NotABackup),
    };
    let clips = match encrypted {
        true => None,
        false => Some(count(path, None).map_err(|e| match e {
            Error::NotOurs => Failure::NotABackup,
            e => Failure::from_store(&e),
        })?),
    };
    let file = fs::metadata(path).map_err(|e| Failure::from_io(&e))?;
    Ok(BackupFile {
        path: path.to_path_buf(),
        made: file.modified().unwrap_or(UNIX_EPOCH),
        size: file.len(),
        clips,
        foreign: false,
        encrypted,
    })
}

/// The files in the folder that are named like scheduled backups, in no order. `key` as for `check`.
pub fn backups_in(folder: &Path, key: Option<&DbKey>) -> io::Result<Vec<BackupFile>> {
    let mut found = Vec::new();
    for file in fs::read_dir(folder)? {
        let path = file?.path();
        let made = path
            .file_name()
            .and_then(|name| backup_plan::made_at(name.to_str()?));
        if let Some(made) = made
            // It can be gone again.
            && let Ok(file) = BackupFile::look(path, made, |path| check(path, Look::Quick, key))
        {
            found.push(file);
        }
    }
    Ok(found)
}

/// When the newest of these that opens was made, and how many clips it holds.
pub fn newest(files: &[BackupFile]) -> Option<(SystemTime, u64)> {
    let good = files.iter().filter(|file| !file.foreign);
    good.filter_map(|file| Some((file.made, file.clips?))).max()
}
