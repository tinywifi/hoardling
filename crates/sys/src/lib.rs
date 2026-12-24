use hoardling_core::{Capture, Format};
use std::fmt;

mod clock;
pub mod fake;

#[cfg(any(windows, target_os = "macos"))]
pub mod http;
// Only the Windows and macOS code sends the steps.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub mod keystroke;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod ocr;
pub mod origin;
pub mod place;
#[cfg(any(windows, target_os = "macos"))]
pub mod shell;
#[cfg(any(windows, test))]
mod strips;
pub mod volume;
#[cfg(windows)]
pub mod windows;

pub use clock::utc_offset_minutes;
#[cfg(not(any(windows, target_os = "macos")))]
pub use fake::start;
#[cfg(target_os = "macos")]
pub use macos::platform::start;
#[cfg(windows)]
pub use windows::platform::start;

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

/// Belongs to the UI thread.
pub trait Platform {
    fn clipboard(&self) -> Box<dyn Clipboard>;
    /// Keeps the app in front as the one to paste into. Comes before our window opens.
    fn remember_target(&self);
    /// Hands the front back to that app. Comes after our window is hidden.
    fn give_way(&self);
    /// Makes our app the active one. Comes after our window is shown.
    fn come_forward(&self);
    /// Shows the system's own question where pasting needs a permission.
    fn ask_to_paste(&self);
    /// Asks Windows for Win+V. `false` while something still holds it, which ends when the person
    /// signs in the next time. Comes before the key is registered.
    fn take_win_v(&self) -> Result<bool, Error>;
    /// Replaces the hotkey with the same id.
    fn set_hotkey(&self, id: u32, keys: &str) -> Result<(), Error>;
    /// Shows in the tray whether copies are being recorded.
    fn set_paused(&self, on: bool);
    fn set_autostart(&self, on: bool) -> Result<(), Error>;
}

/// Each call can block for seconds while another program is slow, so this never goes on the UI
/// thread.
pub trait Clipboard: Send {
    /// `None` when the clipboard is empty, marked private, or was last written by us.
    fn read(&self) -> Result<Option<Capture>, Error>;
    fn write(&self, formats: &[Format]) -> Result<(), Error>;
    /// Sends the paste keys to the remembered app.
    fn paste(&self) -> Result<Pasted, Error>;
}
