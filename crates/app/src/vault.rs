//! The history together with its lock.

use hoardling_core::Store;

use crate::unlock_view::WasEncrypted;
use crate::view::Call;

/// The history as the unlock screen works with it.
#[derive(Default)]
pub struct Vault {
    pub store: Option<Store>,
    /// One that did not open again after a change of the encryption. Its key can be the only one that is
    /// left, so `Left::of` has to be asked before it is dropped.
    pub shut: Option<Store>,
    pub was_encrypted: WasEncrypted,
}

/// It gives back what to go on with.
pub type VaultWork = Box<dyn FnOnce(Vault) -> (Vault, Call) + Send>;
