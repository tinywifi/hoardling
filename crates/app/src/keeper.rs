//! What the lock of the history needs of the system: the login and the reader, which keep its key, and
//! the room on the drive.

use std::io;
use std::num::NonZeroIsize;
use std::path::Path;

use hoardling_sys::presence::{self, Kind, PresenceError};
use hoardling_sys::volume;
use zeroize::Zeroizing;

use crate::unlock_view::Reader;

type Key = Zeroizing<Vec<u8>>;

/// The system, or something in its place in a test. What a reader is asked can stay open for minutes, so
/// that belongs on a thread of its own.
pub trait Keeper: Send + Sync {
    /// What `login_key` needs to give the key back, which is not a secret.
    fn keep_for_login(&self, key: &[u8]) -> io::Result<Vec<u8>>;
    fn login_key(&self, line: &[u8]) -> io::Result<Key>;
    fn forget_login(&self, line: &[u8]) -> io::Result<()>;

    /// The one of this computer, and whether nothing but the PIN protects its key.
    fn reader(&self) -> (Option<Reader>, bool);
    fn keep_for_reader(&self, key: &[u8], ask: &Ask) -> Result<Vec<u8>, PresenceError>;
    fn reader_key(&self, line: &[u8], ask: &Ask) -> Result<Key, PresenceError>;
    fn forget_reader(&self, line: &[u8]) -> Result<(), PresenceError>;

    /// On the drive of this folder. An error means that nobody can tell.
    fn free_space(&self, folder: &Path) -> io::Result<u64>;
}

/// What the question of the system says, and the window it belongs to.
#[derive(Clone, Debug, Default)]
pub struct Ask {
    pub reason: String,
    pub window: Option<NonZeroIsize>,
}

pub struct System;

impl Keeper for System {
    #[cfg(any(windows, target_os = "macos"))]
    fn keep_for_login(&self, key: &[u8]) -> io::Result<Vec<u8>> {
        hoardling_sys::guard::guard(key, &new_name())
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn login_key(&self, line: &[u8]) -> io::Result<Key> {
        hoardling_sys::guard::unguard(line)
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn forget_login(&self, line: &[u8]) -> io::Result<()> {
        hoardling_sys::guard::forget(line)
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    fn keep_for_login(&self, _: &[u8]) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    fn login_key(&self, _: &[u8]) -> io::Result<Key> {
        Err(io::ErrorKind::Unsupported.into())
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    fn forget_login(&self, _: &[u8]) -> io::Result<()> {
        Ok(())
    }

    fn reader(&self) -> (Option<Reader>, bool) {
        let reader = presence::available().map(|kind| match kind {
            Kind::TouchId => Reader::TouchId,
            Kind::WindowsHello => Reader::WindowsHello,
        });
        (reader, presence::weak_on_this_pc())
    }

    fn keep_for_reader(&self, key: &[u8], ask: &Ask) -> Result<Vec<u8>, PresenceError> {
        presence::guard(key, &new_name(), &ask.reason, ask.window)
    }

    fn reader_key(&self, line: &[u8], ask: &Ask) -> Result<Key, PresenceError> {
        presence::unguard(line, &ask.reason, ask.window)
    }

    fn forget_reader(&self, line: &[u8]) -> Result<(), PresenceError> {
        presence::forget(line)
    }

    fn free_space(&self, folder: &Path) -> io::Result<u64> {
        volume::free_space(folder)
    }
}

/// Another one every time: under the same name, a new key takes the place of the old one. It is no
/// secret.
fn new_name() -> String {
    use std::hash::{BuildHasher, RandomState};
    let number = RandomState::new().hash_one(std::time::SystemTime::now());
    format!("{:016}", number % 10_000_000_000_000_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kept_key_has_a_name_of_its_own_with_sixteen_digits() {
        let (one, other) = (new_name(), new_name());
        assert!(one.len() == 16 && one.bytes().all(|b| b.is_ascii_digit()));
        assert_ne!(one, other);
    }
}
