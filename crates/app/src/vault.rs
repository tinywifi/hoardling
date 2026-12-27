//! The history together with its lock.

use std::path::{Path, PathBuf};

use hoardling_core::lock::DbKey;
use hoardling_core::{Opened, Store};

use crate::unlock_view::{State, WasEncrypted, after_opening};
use crate::view::Call;

/// The history as the unlock screen works with it.
#[derive(Default)]
pub struct Vault {
    /// `None` while it is locked or cannot be opened.
    pub store: Option<Store>,
    /// A store whose history did not open again. Its key can be the last one.
    pub shut: Option<Store>,
    /// A key that does not fit the history, for the page that says so.
    pub spare: Option<DbKey>,
    pub was_encrypted: WasEncrypted,
    /// The person has locked it since it was open, so the login alone does not open it.
    pub was_locked: bool,
}

impl From<Store> for Vault {
    fn from(store: Store) -> Vault {
        Vault {
            store: Some(store),
            ..Vault::default()
        }
    }
}

impl Vault {
    /// Opens a history that needs no password, or says why it stays closed and what goes into the log.
    /// There must be no store on it.
    pub fn open(&mut self, history: &Path) -> Result<Beside, (State, Option<String>)> {
        let (state, error) = self.was_encrypted.look(history);
        if let Some(state) = state {
            return Err((state, error.map(|e| e.to_string())));
        }
        let opened = Store::open(history);
        self.take(opened)
    }

    /// The history that was opened for it.
    pub fn take(
        &mut self,
        opened: Result<Opened, hoardling_core::Error>,
    ) -> Result<Beside, (State, Option<String>)> {
        let Opened {
            store,
            recovered_from,
            plain_copy,
            created,
            ..
        } = opened.map_err(|e| {
            let error = Some(e.to_string());
            (after_opening(e), error)
        })?;
        self.store = Some(store);
        self.spare = None;
        self.was_locked = false;
        Ok(Beside {
            recovered_from,
            plain_copy,
            created,
        })
    }
}

/// What lies beside a history that was opened.
#[derive(Debug, Default)]
pub struct Beside {
    /// Where the damaged history is that this one stands in for.
    pub recovered_from: Option<PathBuf>,
    /// A readable copy of an encrypted history.
    pub plain_copy: Option<PathBuf>,
    /// The history is new and empty.
    pub created: bool,
}

/// It gives back what to go on with.
pub type VaultWork = Box<dyn FnOnce(Vault) -> (Vault, Call) + Send>;
