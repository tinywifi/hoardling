use hoardling_core::{Capture, Format};
use std::fmt;

mod clock;
#[cfg(not(any(windows, target_os = "macos")))]
pub mod fake;

#[cfg(target_os = "macos")]
pub mod macos;
pub mod ocr;
#[cfg(any(windows, target_os = "macos"))]
pub mod shell;
#[cfg(any(windows, test))]
mod strips;
#[cfg(windows)]
pub mod windows;

pub use clock::utc_offset_minutes;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    ClipboardChanged,
    Hotkey(u32),
    TrayOpen,
    TrayPause,
    TrayQuit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pasted {
    Sent,
    /// The clip is on the clipboard but the keystroke was not sent.
    OnlyCopied(Blocked),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocked {
    NeedsPermission,
    ElevatedTarget,
    NoTarget,
    /// The target is still open but the system would not bring it forward.
    NotInFront,
}

#[derive(Debug)]
pub enum Error {
    /// Another program kept the clipboard open.
    Busy,
    Hotkey(String),
    Os(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Busy => write!(f, "another program is using the clipboard"),
            Error::Hotkey(keys) => write!(f, "cannot use {keys} as a hotkey"),
            Error::Os(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for Error {}

pub trait Platform {
    /// `None` when the clipboard is empty, marked private, or was last written by us.
    fn read_clipboard(&self) -> Result<Option<Capture>, Error>;
    fn write_clipboard(&self, formats: &[Format]) -> Result<(), Error>;
    fn remember_target(&self);
    fn paste(&self) -> Result<Pasted, Error>;
    fn set_hotkey(&self, id: u32, keys: &str) -> Result<(), Error>;
    fn set_autostart(&self, on: bool) -> Result<(), Error>;
}
