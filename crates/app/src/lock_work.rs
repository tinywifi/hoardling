//! What locking, unlocking and encrypting do with the history and its files. Nothing here knows the
//! window, and most of it takes half a second or more, so it never runs on the thread that draws.

use std::fs;
use std::path::{Path, PathBuf};

use hoardling_core::lock::{self, LockError};

use crate::log;
use crate::unlock_view::{Shut, State};
use crate::vault::{Beside, Vault};

/// What a page names, out of the files beside the history.
#[derive(Clone, Debug, Default)]
pub struct Known {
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
    /// `None`: the history is open, and there is nothing to say.
    pub page: Option<State>,
    pub known: Known,
    pub is_open: bool,
    /// This work has opened it.
    pub beside: Option<Beside>,
    /// The password was, so the page stays.
    pub wrong: bool,
}

impl Went {
    /// Whether another try can work without the person: another program has the file, or its drive is not
    /// there yet.
    pub fn may_pass(&self) -> bool {
        matches!(self.page, Some(State::Shut(Shut::InUse | Shut::Unreadable)))
    }
}

/// Opens the history if it needs no password. Also for "Try again".
pub fn open(vault: &mut Vault, history: &Path) -> Went {
    let opened = vault.open(history);
    after(vault, history, opened)
}

fn after(vault: &Vault, history: &Path, opened: Result<Beside, (State, Option<String>)>) -> Went {
    match opened {
        Ok(beside) => Went {
            is_open: true,
            beside: Some(beside),
            ..Went::default()
        },
        Err((state, error)) => {
            if let Some(error) = error {
                log::note("history", &error);
            }
            page(vault, history, state)
        }
    }
}

/// A page that is shown while the history is as `vault` has it.
fn page(vault: &Vault, history: &Path, state: State) -> Went {
    let is_open = vault.store.is_some();
    Went {
        page: Some(state),
        known: closed(history, state),
        is_open,
        ..Went::default()
    }
}

/// While this program does not have the history open: reading the file would take the locks of the store
/// away.
fn closed(history: &Path, state: State) -> Known {
    Known {
        plain_copy: lock::plain_copy(history),
        complete_copy: lock::complete_copy(history).is_some(),
        ..in_key_file(history, state)
    }
}

fn in_key_file(history: &Path, state: State) -> Known {
    let has = |line| matches!(line, Ok(Some(_)));
    // Then there is more to say than that.
    let is_lost = matches!(state, State::KeyLost | State::Shut(_));
    let check = lock::check_key_file(history);
    Known {
        password_damaged: !is_lost && matches!(check, Err(LockError::KeyFileDamaged)),
        login_on: has(lock::login_blob(history)),
        reader_on: has(lock::presence_blob(history)),
        damaged: damaged(history),
        ..Known::default()
    }
}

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
