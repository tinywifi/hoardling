//! What locking, unlocking and encrypting do with the history and its files. Nothing here knows the
//! window, and most of it takes half a second or more, so it never runs on the thread that draws.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use hoardling_core::lock::{self, DbKey, LockError};
use hoardling_core::{Changed, Error, Opened, Store};
use zeroize::Zeroizing;

use crate::keeper::Keeper;
use crate::log;
use crate::unlock_view::{
    Check, Failed, Left, Old, OpenedBy, READABLE, Refused, Shut, State, WasEncrypted,
    after_failed_change, check, home, may_open,
};
use crate::vault::{Beside, Vault};

const TRY_AGAIN: Duration = Duration::from_millis(250);
/// A virus scanner or a backup program can hold the file for a moment.
const PATIENCE: Duration = Duration::from_secs(5);

/// What a page names, out of the files beside the history.
#[derive(Clone, Debug, Default)]
pub struct Known {
    /// Only while the history is closed.
    pub plain_copy: Option<PathBuf>,
    /// There is a copy that is finished.
    pub complete_copy: bool,
    /// The key file opens the history, but not with its password.
    pub password_damaged: bool,
    pub login_on: bool,
    pub reader_on: bool,
    /// Readable histories that were set aside as damaged.
    pub damaged: Vec<PathBuf>,
}

/// What some work has led to.
#[derive(Debug, Default)]
pub struct Went {
    /// `None`: there is nothing to say. If the history is not open either, nothing has changed.
    pub page: Option<State>,
    pub known: Known,
    pub is_open: bool,
    /// The history that is open is encrypted.
    pub has_key: bool,
    /// This work has opened it.
    pub beside: Option<Beside>,
    pub opened_by: Option<OpenedBy>,
    /// The password was, so the page stays.
    pub wrong: bool,
    pub refused: Option<Refused>,
    /// The readable copy cannot be read completely.
    pub copy_failed: bool,
    /// A damaged history that was set aside for a new one, which can get its clips.
    pub old: Option<PathBuf>,
}

impl Went {
    /// Whether another try can work without the person: another program has the file, or its drive is not
    /// there yet.
    pub fn may_pass(&self) -> bool {
        matches!(self.page, Some(State::Shut(Shut::InUse | Shut::Unreadable)))
    }
}

/// What opens the locked history.
pub enum With {
    Password(Zeroizing<String>),
    Login,
    /// What the reader gave back.
    Reader(Zeroizing<Vec<u8>>),
}

impl With {
    fn by(&self) -> OpenedBy {
        match self {
            With::Password(_) => OpenedBy::Password,
            With::Login => OpenedBy::Login,
            With::Reader(_) => OpenedBy::Reader,
        }
    }
}

/// What tells who it is before the encryption or the password of an open history is changed.
pub enum Present {
    Password(Zeroizing<String>),
    Reader(Zeroizing<Vec<u8>>),
    NotNeeded,
}

type Taken = Result<Beside, (State, Option<String>)>;

/// What this run has seen of the login and the reader. A line in the key file does not say that they
/// still give the key back.
#[derive(Clone, Default)]
pub struct Tried {
    /// The login did not open the history once. It can do so again later.
    pub login_failed: bool,
    pub reader_gone: bool,
    /// The line with which the reader gave the right key back.
    pub reader_line: Option<Vec<u8>>,
}

#[derive(Clone)]
pub struct LockWork {
    pub history: PathBuf,
    pub keeper: Arc<dyn Keeper>,
    pub tried: Tried,
}

impl LockWork {
    /// Opens the history if nobody has to be asked. For the start, and for "Try again" without a store.
    pub fn open(&self, vault: &mut Vault) -> Went {
        let opened = vault.open(&self.history);
        let went = self.after(vault, opened);
        let by_login = went.page == Some(State::Locked)
            && went.known.login_on
            // Whoever turned that on last may have meant to turn the login off.
            && !went.known.reader_on
            // The person wants to be asked now.
            && !vault.was_locked;
        if by_login {
            return self.unlock(vault, State::Locked, With::Login);
        }
        went
    }

    /// "Try again". `state` is that of the page.
    pub fn again(&self, vault: &mut Vault, state: State) -> Went {
        if let Some(store) = &vault.store {
            return self.home(store);
        }
        match state {
            State::Failed(why, _) => self.back(vault, why),
            State::Shut(Shut::KeyDamaged) => {
                let went = self.open(vault);
                // The page has said so, so it holds after a lock too.
                let login_may_open = went.known.login_on
                    && (!went.known.reader_on || self.tried.reader_gone)
                    && went.refused.is_none();
                match went.page {
                    Some(State::Locked) if login_may_open => {
                        self.unlock(vault, State::Locked, With::Login)
                    }
                    _ => went,
                }
            }
            _ => self.open(vault),
        }
    }

    /// Closes an encrypted history, unless nobody could open it again after that.
    pub fn lock(&self, vault: &mut Vault) -> Went {
        let Some(store) = &vault.store else {
            return Went::default();
        };
        if store.key().is_none() || self.has_last_key(store, true) {
            return self.home(store);
        }
        vault.store = None;
        vault.spare = None;
        vault.was_locked = true;
        self.open(vault)
    }

    /// `shown` is what the page said when the person typed the password.
    pub fn unlock(&self, vault: &mut Vault, shown: State, with: With) -> Went {
        // The reader was faster than the password, or the other way round.
        if let Some(store) = &vault.store {
            return self.opened(store, Beside::default());
        }
        let by = with.by();
        let found = match vault.was_encrypted.look(&self.history) {
            (Some(found), _) if may_open(shown, found, by) => found,
            (found, error) => return self.found(vault, found, error),
        };
        let key = match &with {
            With::Password(password) => lock::unlock(&self.history, password),
            With::Reader(key) => lock::unlock_with_login(&self.history, key),
            With::Login => match self.key_from_login() {
                Ok(key) => Ok(key),
                Err(why) => {
                    log::note("history", &format!("the login did not open it: {why}"));
                    return Went {
                        refused: Some(Refused::Login),
                        ..self.closed(vault, found)
                    };
                }
            },
        };
        let key = match key {
            Ok(key) => key,
            Err(e) => {
                let Some(why) = Shut::after(&e) else {
                    let by_reader = by == OpenedBy::Reader;
                    return Went {
                        wrong: !by_reader,
                        refused: by_reader.then_some(Refused::ReaderGone),
                        ..self.closed(vault, found)
                    };
                };
                log::note("history", &e.to_string());
                return self.closed(vault, State::Shut(why));
            }
        };
        let mut went = self.open_with(vault, key);
        if went.is_open {
            went.opened_by = Some(by);
            // Left by a crash between turning the one on and the other off.
            if by == OpenedBy::Reader
                && let Err(why) = self.login_off()
            {
                log::note("history", &format!("the login still opens it: {why}"));
            }
        }
        went
    }

    /// The page of an encrypted history that is open. A readable one has none.
    pub fn home(&self, store: &Store) -> Went {
        let page = store.key().map(|key| home(&self.history, key));
        self.on(store, page)
    }

    /// The page for turning the encryption on, of a readable history that is open.
    pub fn page_for_encrypting(&self, store: &Store) -> Went {
        match store.key() {
            None => self.on(store, Some(State::On)),
            Some(_) => self.home(store),
        }
    }

    /// Whether nobody could open the history again once this store is gone.
    pub fn has_last_key(&self, store: &Store, is_open: bool) -> bool {
        self.left(store.key(), is_open).last_key
    }

    /// The reader is not asked here, since that needs the person. So it counts only if it has given the
    /// key back in this run.
    fn left(&self, key: Option<&DbKey>, is_open: bool) -> Left {
        let left = Left::of(&self.history, key, is_open);
        let opens = || {
            let line = lock::presence_blob(&self.history).ok().flatten();
            let by_reader = line.is_some() && line == self.tried.reader_line;
            let fits = |key: &DbKey| lock::unlock_with_login(&self.history, key.bytes()).is_ok();
            key.is_some_and(fits) && (by_reader || self.key_from_login().is_ok())
        };
        Left {
            last_key: left.last_key && !opens(),
            ..left
        }
    }

    /// The page for that, if it is so.
    pub fn if_last_key(&self, store: &Store) -> Option<Went> {
        self.has_last_key(store, true).then(|| self.home(store))
    }

    /// "Go on without encryption".
    pub fn go_on(&self, vault: &mut Vault) -> Went {
        if let Some(store) = &vault.store {
            return self.home(store);
        }
        if let Err(e) = vault.was_encrypted.go_on(&self.history) {
            log::note("history", &e.to_string());
            let (found, error) = vault.was_encrypted.look(&self.history);
            if found != Some(State::Readable) {
                return self.found(vault, found, error);
            }
            let left = self.left(None, false);
            let state = vault
                .was_encrypted
                .after_switch(false, Some(&e), left, false);
            return self.closed(vault, state.unwrap_or(State::Readable));
        }
        self.open_readable(vault)
    }

    /// "Use the readable copy". `state` is that of the page.
    pub fn use_copy(&self, vault: &mut Vault, state: State) -> Went {
        if let Some(store) = &vault.store {
            return self.home(store);
        }
        if let Err(e) = vault.was_encrypted.use_copy(&self.history) {
            log::note("history", &e.to_string());
            return match Shut::after_copy(&e) {
                Some(why) => self.closed(vault, State::Shut(why)),
                None => Went {
                    copy_failed: true,
                    ..self.closed(vault, state)
                },
            };
        }
        self.open_readable(vault)
    }

    /// "Start a new history". `from` is the page that offered it, before the question.
    pub fn start_new(&self, vault: &mut Vault, from: State) -> Went {
        let was_open = vault.store.is_some();
        if from == State::AllGone && !was_open {
            // The drive can be back by now.
            let (found, error) = vault.was_encrypted.look(&self.history);
            if found != Some(State::AllGone) {
                return self.found(vault, found, error);
            }
            vault.was_encrypted = WasEncrypted::default();
            return self.open_readable(vault);
        }
        let held = vault.store.take().or_else(|| vault.shut.take());
        let was_held = held.is_some();
        let mut own = None;
        if let Some(store) = held
            && let Some(key) = store.key()
        {
            let left = self.left(Some(key), was_open);
            if left.last_key {
                let page = match from {
                    State::Failed(why, _) if !was_open => State::Failed(why, left),
                    _ => home(&self.history, key),
                };
                return self.keep(vault, store, was_open, page);
            }
            // The key goes with the store, and the old one may have to be opened again.
            own = lock::unlock_with_login(&self.history, key.bytes()).ok();
        }
        if from.question() == State::Aside(Old::SameKey) {
            return match vault.spare.take() {
                Some(spare) => {
                    let opened = Store::start_anew(&self.history, &spare);
                    self.take(vault, opened)
                }
                None => self.open(vault),
            };
        }
        let aside = lock::clean_up(&self.history).map_err(Error::from);
        match aside.and_then(|_| vault.was_encrypted.set_aside(&self.history)) {
            Ok(old) => {
                let is_damaged = matches!(
                    from,
                    State::Shut(Shut::Damaged) | State::Failed(Failed::Damaged(_), _)
                );
                let mut copy = old.clone().into_os_string();
                copy.push(READABLE);
                let copy = PathBuf::from(copy);
                Went {
                    // Without its key only the copy gives clips back, also an unfinished one.
                    old: match is_damaged {
                        true => Some(old),
                        false => Some(copy).filter(|copy| copy.exists()),
                    },
                    ..self.open_readable(vault)
                }
            }
            Err(e) => {
                log::note("history", &e.to_string());
                let again = was_held.then(|| match &own {
                    Some(key) => Store::open_with(&self.history, key),
                    None => Store::open(&self.history),
                });
                let beside = again.and_then(|opened| vault.take(opened).ok());
                let state = State::AsideFailed {
                    open: beside.is_some(),
                };
                Went {
                    beside,
                    ..self.page(vault, state)
                }
            }
        }
    }

    /// "Back", or "Try again", on the page that says why a change was not made.
    pub fn back(&self, vault: &mut Vault, why: Failed) -> Went {
        if let Some(store) = &vault.store {
            return self.home(store);
        }
        let Some(mut store) = vault.shut.take() else {
            return self.open(vault);
        };
        match store.open_again() {
            Ok(()) => {
                let went = self.home(&store);
                vault.store = Some(store);
                Went {
                    beside: Some(Beside::default()),
                    ..went
                }
            }
            // Another Hoardling has changed the encryption, so this key is of no use.
            Err(Error::NotEncrypted { .. } | Error::NeedsPassword { .. }) => {
                drop(store);
                self.open(vault)
            }
            Err(e) => {
                log::note("history", &e.to_string());
                let left = self.left(store.key(), false);
                if left.last_key {
                    return self.keep(vault, store, false, State::Failed(why, left));
                }
                drop(store);
                self.open(vault)
            }
        }
    }

    /// Turns the encryption on, of a history that is open or of a readable one that waits for a choice.
    /// `damaged` are the histories that the page has said it deletes.
    pub fn encrypt(&self, vault: &mut Vault, password: &str, damaged: &[PathBuf]) -> Went {
        let went = match vault.store.take() {
            Some(mut store) => {
                let changed = store.encrypt(password);
                self.switched(vault, store, changed, true, false)
            }
            None => match lock::encrypt(&self.history, password) {
                Ok(key) => {
                    let went = self.open_with(vault, key);
                    let Some(store) = vault.store.as_ref() else {
                        return went;
                    };
                    let left = self.left(store.key(), true);
                    let page = vault.was_encrypted.after_switch(true, None, left, false);
                    Went {
                        beside: went.beside,
                        ..self.on(store, page)
                    }
                }
                Err(e) => {
                    log::note("history", &e.to_string());
                    let left = self.left(None, false);
                    let state = vault
                        .was_encrypted
                        .after_switch(true, Some(&e), left, false);
                    self.closed(vault, state.unwrap_or(State::Readable))
                }
            },
        };
        if went.page != Some(State::Encrypted) {
            return went;
        }
        for old in damaged {
            if let Err(e) = Store::delete_set_aside(old) {
                log::note("history", &format!("a damaged one was not deleted: {e}"));
            }
        }
        // Those that are still there have to be told of.
        let known = Known {
            damaged: still_there(damaged),
            ..went.known
        };
        Went {
            opened_by: Some(OpenedBy::Password),
            known,
            ..went
        }
    }

    /// Whether this person may change the encryption or the password. If not, what to show. `on` is the
    /// page that asked.
    fn stops(&self, store: &Store, on: State, present: &Present) -> Option<Went> {
        let key = store.key()?;
        let checked = match present {
            Present::Password(password) => check(&self.history, key, password),
            Present::Reader(_) | Present::NotNeeded => match home(&self.history, key) {
                State::Home => Check::Right,
                state => Check::Stopped(state),
            },
        };
        match (checked, present) {
            (Check::Right, Present::Reader(back)) => {
                let fits = lock::unlock_with_login(&self.history, back).is_ok();
                (!fits).then(|| Went {
                    refused: Some(Refused::ReaderGone),
                    ..self.on(store, Some(on))
                })
            }
            (Check::Right, _) => None,
            (Check::Wrong, _) => Some(Went {
                wrong: true,
                ..self.on(store, Some(on))
            }),
            (Check::Stopped(state), _) => Some(self.on(store, Some(state))),
        }
    }

    pub fn change_password(&self, store: &Store, present: &Present, new: &str) -> Went {
        if let Some(stopped) = self.stops(store, State::Change, present) {
            return stopped;
        }
        let Some(key) = store.key() else {
            return self.home(store);
        };
        // With the key of the store: the key file can come from elsewhere.
        let state = match lock::change_password(&self.history, key, new) {
            Ok(()) => State::PasswordChanged,
            Err(e) => {
                log::note("history", &e.to_string());
                match after_failed_change(&self.history, key, new, &e) {
                    State::Failed(why, _) => State::Failed(why, self.left(Some(key), true)),
                    state => state,
                }
            }
        };
        self.on(store, Some(state))
    }

    /// What keeps the encryption from being turned off, or `None`. `on` is the page that asked.
    pub fn before_decrypting(&self, store: &Store, on: State, present: &Present) -> Option<Went> {
        // Nothing can check a password without the key file.
        if on != State::KeyLost
            && let Some(stopped) = self.stops(store, on, present)
        {
            return Some(stopped);
        }
        if self.has_room() {
            return None;
        }
        let left = self.left(store.key(), true);
        let full = LockError::DriveFull;
        let state = WasEncrypted::default().after_switch(false, Some(&full), left, false);
        Some(self.on(store, state))
    }

    /// For a second history.
    fn has_room(&self) -> bool {
        let mut log = self.history.as_os_str().to_owned();
        log.push("-wal");
        let size = |path: &Path| path.metadata().map_or(0, |file| file.len());
        let folder = self.history.parent().unwrap_or(Path::new("."));
        match self.keeper.free_space(folder) {
            Ok(free) => free >= size(&self.history) + size(Path::new(&log)),
            // It fails without a loss if there is none.
            Err(_) => true,
        }
    }

    /// Turns the encryption off. `before_decrypting` comes first.
    pub fn decrypt(&self, vault: &mut Vault, has_backups: bool) -> Went {
        let Some(mut store) = vault.store.take() else {
            return Went::default();
        };
        if store.key().is_none() {
            let went = self.home(&store);
            vault.store = Some(store);
            return went;
        }
        // They go with the key file.
        let login = lock::login_blob(&self.history).ok().flatten();
        let reader = lock::presence_blob(&self.history).ok().flatten();
        let changed = store.decrypt();
        if changed.refused.is_none() {
            login.iter().for_each(|line| self.forget_login(line));
            reader.iter().for_each(|line| self.forget_reader(line));
        }
        self.switched(vault, store, changed, false, has_backups)
    }

    fn switched(
        &self,
        vault: &mut Vault,
        store: Store,
        changed: Changed,
        encrypts: bool,
        has_backups: bool,
    ) -> Went {
        for error in [
            changed.refused.as_ref().map(LockError::to_string),
            changed.closed.as_ref().map(Error::to_string),
        ] {
            error.iter().for_each(|error| {
                log::note("history", &format!("changing the encryption: {error}"))
            });
        }
        let is_open = changed.closed.is_none();
        let left = self.left(store.key(), is_open);
        let refused = changed.refused.as_ref();
        let state = vault
            .was_encrypted
            .after_switch(encrypts, refused, left, has_backups);
        let Some(state) = state else {
            drop(store);
            return self.open(vault);
        };
        Went {
            beside: Some(Beside {
                plain_copy: changed.plain_copy,
                ..Beside::default()
            }),
            ..self.keep(vault, store, is_open, state)
        }
    }

    /// The switch for the login.
    pub fn set_login(&self, store: &Store, on: bool) -> Went {
        self.set_line(store, Refused::Login, |key| match on {
            true => self.login_on(key),
            false => self.login_off(),
        })
    }

    /// The switch for the reader, with the line that it has made and tried out.
    pub fn set_reader(&self, store: &Store, line: Option<Vec<u8>>) -> Went {
        self.set_line(store, Refused::Reader, |_| match line {
            Some(line) => self.reader_on(line),
            // The page showed the login as off, so it has to be off after that.
            None => self.login_off().and_then(|()| self.reader_off()),
        })
    }

    fn set_line(
        &self,
        store: &Store,
        what: Refused,
        set: impl FnOnce(&DbKey) -> Result<(), String>,
    ) -> Went {
        let Some(key) = store.key() else {
            return self.home(store);
        };
        if home(&self.history, key) != State::Home {
            return self.home(store);
        }
        let failed = set(key).err();
        if let Some(why) = &failed {
            log::note(
                "history",
                &format!("the way to unlock was not changed: {why}"),
            );
        }
        Went {
            refused: failed.map(|_| what),
            ..self.home(store)
        }
    }

    fn login_on(&self, key: &DbKey) -> Result<(), String> {
        let old = lock::login_blob(&self.history).ok().flatten();
        let new = self.keeper.keep_for_login(key.bytes());
        let new = new.map_err(|e| e.to_string())?;
        let set = lock::set_login_blob(&self.history, Some(&new));
        // The file can be in place although the last flush failed.
        if let Err(e) = set
            && lock::login_blob(&self.history).ok().flatten().as_ref() != Some(&new)
        {
            self.forget_login(&new);
            return Err(e.to_string());
        }
        old.iter().for_each(|line| self.forget_login(line));
        self.reader_off()
    }

    fn login_off(&self) -> Result<(), String> {
        let Some(old) = lock::login_blob(&self.history).ok().flatten() else {
            return Ok(());
        };
        let set = lock::set_login_blob(&self.history, None);
        if let Err(e) = set
            && lock::login_blob(&self.history).ok().flatten().is_some()
        {
            return Err(e.to_string());
        }
        self.forget_login(&old);
        Ok(())
    }

    fn reader_on(&self, new: Vec<u8>) -> Result<(), String> {
        let old = lock::presence_blob(&self.history).ok().flatten();
        let set = lock::set_presence_blob(&self.history, Some(&new));
        if let Err(e) = set
            && lock::presence_blob(&self.history).ok().flatten().as_ref() != Some(&new)
        {
            self.forget_reader(&new);
            return Err(e.to_string());
        }
        old.iter().for_each(|line| self.forget_reader(line));
        self.login_off()
    }

    fn reader_off(&self) -> Result<(), String> {
        let Some(old) = lock::presence_blob(&self.history).ok().flatten() else {
            return Ok(());
        };
        let set = lock::set_presence_blob(&self.history, None);
        if let Err(e) = set
            && lock::presence_blob(&self.history).ok().flatten().is_some()
        {
            return Err(e.to_string());
        }
        self.forget_reader(&old);
        Ok(())
    }

    /// The history does not name it any more, so nothing depends on it.
    fn forget_login(&self, line: &[u8]) {
        if let Err(e) = self.keeper.forget_login(line) {
            log::note("history", &format!("the login keeps an old key: {e}"));
        }
    }

    pub fn forget_reader(&self, line: &[u8]) {
        if let Err(e) = self.keeper.forget_reader(line) {
            log::note("history", &format!("the reader keeps an old key: {e}"));
        }
    }

    /// Also for a history that was set aside with its key file.
    pub fn key_from_login(&self) -> Result<DbKey, String> {
        let line = lock::login_blob(&self.history).map_err(|e| e.to_string())?;
        let line = line.ok_or("it is not turned on")?;
        let key = self.keeper.login_key(&line).map_err(|e| e.to_string())?;
        lock::unlock_with_login(&self.history, &key).map_err(|e| e.to_string())
    }

    /// After a restore, whose key file can be from another computer or from before the person turned a way
    /// off or on anew. `before` are the lines of the login and of the reader until then. The system may keep
    /// what the lines name for another history, so that stays.
    pub fn drop_foreign_ways(&self, before: [Option<Vec<u8>>; 2]) {
        let [login_before, reader_before] = before;
        let [login, reader] = self.lines();
        // Windows still knows a line of the login that was turned off.
        let login_goes =
            login.is_some() && (login_before.is_none() || self.key_from_login().is_err());
        let reader_goes = reader.is_some() && reader != reader_before;
        if (login_goes || reader_goes)
            && let Err(e) = lock::drop_ways(&self.history, login_goes, reader_goes)
        {
            log::note("history", &format!("a way to unlock was not dropped: {e}"));
        }
    }

    /// Those of the login and of the reader in the key file.
    pub fn lines(&self) -> [Option<Vec<u8>>; 2] {
        [lock::login_blob, lock::presence_blob].map(|line| line(&self.history).ok().flatten())
    }

    /// Goes on with what `look` says, which is `None` if nobody has to be asked.
    fn found(&self, vault: &mut Vault, found: Option<State>, error: Option<LockError>) -> Went {
        if let Some(error) = error {
            log::note("history", &error.to_string());
        }
        match found {
            Some(state) => self.closed(vault, state),
            None => self.open_readable(vault),
        }
    }

    fn open_readable(&self, vault: &mut Vault) -> Went {
        let opened = Store::open(&self.history);
        self.take(vault, opened)
    }

    fn open_with(&self, vault: &mut Vault, key: DbKey) -> Went {
        self.reopen(vault, Some(key), Duration::ZERO)
    }

    /// Closes the history for work on its file, and gives what opens it after that. If nothing would, it
    /// stays open.
    pub fn close(&self, vault: &mut Vault) -> Result<Option<DbKey>, LockError> {
        let key = vault.store.as_ref().and_then(Store::key);
        let key = key.map(|key| lock::unlock_with_login(&self.history, key.bytes()));
        let key = key.transpose()?;
        vault.store = None;
        Ok(key)
    }

    /// Opens it after that. Another program can have the file for a moment, and this waits for so long.
    pub fn reopen(&self, vault: &mut Vault, key: Option<DbKey>, patience: Duration) -> Went {
        let until = Instant::now() + patience;
        let Some(key) = key else {
            loop {
                let went = self.open(vault);
                if !went.may_pass() || Instant::now() >= until {
                    return went;
                }
                thread::sleep(TRY_AGAIN);
            }
        };
        let opened = loop {
            match Store::open_with(&self.history, &key) {
                Err(e) if e.may_pass() && Instant::now() < until => thread::sleep(TRY_AGAIN),
                opened => break opened,
            }
        };
        let does_not_fit = matches!(opened, Err(Error::Lock(LockError::KeyDoesNotFit)));
        let went = self.take(vault, opened);
        if does_not_fit {
            vault.spare = Some(key);
        }
        went
    }

    /// `reopen` after a restore, which can have failed at any point. `key` is for what is there now.
    pub fn reopen_restored(
        &self,
        vault: &mut Vault,
        key: Option<DbKey>,
        patience: Duration,
    ) -> Went {
        // First without the key: with it a history that is missing would begin anew.
        let went = self.reopen(vault, None, patience);
        match key {
            Some(key) if went.page == Some(State::Locked) => {
                self.reopen(vault, Some(key), patience)
            }
            _ => went,
        }
    }

    /// "Begin a new history" in place of an open one that is damaged. The new one is encrypted if the old
    /// one was, and the same password opens it. Gives where the old one is now, or why it is still in
    /// its place.
    pub fn begin_anew(&self, vault: &mut Vault) -> (Went, Result<PathBuf, String>) {
        let key = match self.close(vault) {
            Ok(key) => key,
            Err(e) => {
                let went = vault.store.as_ref().map(|store| self.home(store));
                return (went.unwrap_or_default(), Err(e.to_string()));
            }
        };
        // Its last step can have been missing since an interrupted change of the encryption.
        let aside = lock::clean_up(&self.history).map_err(Error::from);
        let old = aside.and_then(|_| match &key {
            Some(_) => Store::set_aside_but_key(&self.history),
            None => Store::set_aside(&self.history),
        });
        // If it is in its place still, it was in use until now, so its key is right too.
        let went = self.reopen(vault, key, PATIENCE);
        (went, old.map_err(|e| e.to_string()))
    }

    fn take(&self, vault: &mut Vault, opened: Result<Opened, Error>) -> Went {
        let taken = vault.take(opened);
        self.after(vault, taken)
    }

    fn after(&self, vault: &Vault, taken: Taken) -> Went {
        match (taken, &vault.store) {
            (Ok(beside), Some(store)) => self.opened(store, beside),
            (Ok(_), None) => Went::default(),
            (Err((state, error)), _) => {
                if let Some(error) = error {
                    log::note("history", &error);
                }
                self.closed(vault, state)
            }
        }
    }

    fn opened(&self, store: &Store, beside: Beside) -> Went {
        Went {
            beside: Some(beside),
            ..self.on(store, None)
        }
    }

    /// Puts a store back, open or closed, and shows this page.
    fn keep(&self, vault: &mut Vault, store: Store, is_open: bool, state: State) -> Went {
        match is_open {
            true => vault.store = Some(store),
            false => vault.shut = Some(store),
        }
        self.page(vault, state)
    }

    fn page(&self, vault: &Vault, state: State) -> Went {
        match &vault.store {
            Some(store) => self.on(store, Some(state)),
            None => self.closed(vault, state),
        }
    }

    /// A page while the history is open.
    fn on(&self, store: &Store, page: Option<State>) -> Went {
        let mut known = match page {
            Some(state) => self.in_key_file(store.key(), state),
            None => self.ways(),
        };
        // Not each time, because a Mac can ask the person.
        if self.tried.login_failed {
            known.login_on = known.login_on && self.key_from_login().is_ok();
        }
        Went {
            page,
            known,
            is_open: true,
            has_key: store.key().is_some(),
            ..Went::default()
        }
    }

    /// A page while this program does not have the history open. Reading the file would take the locks of
    /// an open store away.
    fn closed(&self, vault: &Vault, state: State) -> Went {
        let key = vault.shut.as_ref().and_then(Store::key);
        Went {
            page: Some(state),
            known: Known {
                plain_copy: lock::plain_copy(&self.history),
                complete_copy: lock::complete_copy(&self.history).is_some(),
                ..self.in_key_file(key, state)
            },
            ..Went::default()
        }
    }

    fn in_key_file(&self, key: Option<&DbKey>, state: State) -> Known {
        let history = &self.history;
        // Then there is more to say than that its password is damaged.
        let is_lost = matches!(state, State::KeyLost | State::Shut(_))
            || key.is_some_and(|key| home(history, key) != State::Home);
        let is_damaged = matches!(
            lock::check_key_file(history),
            Err(LockError::KeyFileDamaged)
        );
        Known {
            password_damaged: !is_lost && is_damaged,
            damaged: match state {
                State::On | State::Readable => damaged(history),
                _ => Vec::new(),
            },
            ..self.ways()
        }
    }

    /// What opens the history beside its password. Without a key file nothing does.
    fn ways(&self) -> Known {
        let has = |line| matches!(line, Ok(Some(_)));
        Known {
            login_on: has(lock::login_blob(&self.history)),
            reader_on: has(lock::presence_blob(&self.history)),
            ..Known::default()
        }
    }
}

/// The histories that were set aside as damaged and that anyone can read.
fn damaged(history: &Path) -> Vec<PathBuf> {
    let folder = history.parent().and_then(|dir| fs::read_dir(dir).ok());
    let name = history.file_name().unwrap_or_default().to_string_lossy();
    let is_one = |path: &PathBuf| {
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        let ending = file.strip_prefix(&*name);
        let time = ending.and_then(|ending| ending.strip_prefix(".damaged-"));
        time.is_some_and(|time| !time.is_empty() && time.bytes().all(|b| b.is_ascii_digit()))
            && lock::is_encrypted(path).is_ok_and(|is| !is)
    };
    let files = folder.into_iter().flatten().flatten();
    files.map(|file| file.path()).filter(is_one).collect()
}

fn still_there(files: &[PathBuf]) -> Vec<PathBuf> {
    let files = files.iter().filter(|file| file.exists());
    files.cloned().collect()
}

/// Deletes these files, and gives those that are still there after it.
pub fn delete(files: Vec<PathBuf>) -> Vec<PathBuf> {
    for file in &files {
        if let Err(e) = fs::remove_file(file)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            log::note("backup", &format!("not deleted: {e}"));
        }
    }
    still_there(&files)
}
