use hoardling_core::{Format, Source, Wanted};
use std::fmt;

pub mod autostart;
mod clipboard;
pub mod contrast;
#[cfg(not(any(windows, target_os = "macos")))]
pub mod fake;
pub mod front;
#[cfg(any(windows, target_os = "macos"))]
pub mod guard;

#[cfg(any(windows, target_os = "macos"))]
pub mod http;
pub mod keep;
// Only the Windows and macOS code sends the steps.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub mod keystroke;
pub mod language;
pub mod machine;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod network;
pub mod notice;
pub mod ocr;
mod origin;
pub mod place;
pub mod presence;
pub mod session_end;
#[cfg(any(windows, target_os = "macos"))]
pub mod shell;
#[cfg(any(windows, test))]
mod strips;
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub mod type_text;
pub mod volume;
pub mod wake;
pub mod window;
#[cfg(windows)]
pub mod windows;

pub use clipboard::{Copied, Fields, TooLarge};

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
    /// The keys as the user wrote them, and why they cannot be used. Only the
    /// problem may go into a log, not the keys.
    Hotkey(String, HotkeyProblem),
    /// These keys cannot be sent to another program, and none of them was.
    Keys(String),
    Os(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyProblem {
    /// Another program has it, or another hotkey of our own.
    Taken,
    /// The system keeps it for itself. On Windows this can also be another
    /// program that holds a shortcut with the Windows key.
    Reserved,
    /// Not a key we know, or one that needs Ctrl, Alt or the system key with
    /// it. Only the F keys do not.
    NotAKey,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Busy => write!(f, "another program is using the clipboard"),
            Error::Hotkey(keys, HotkeyProblem::Taken) => {
                write!(f, "{keys} is already used by another program or hotkey")
            }
            Error::Hotkey(keys, HotkeyProblem::Reserved) => {
                write!(f, "{keys} is reserved by the system")
            }
            Error::Hotkey(keys, HotkeyProblem::NotAKey) => {
                write!(f, "{keys} cannot be used as a hotkey")
            }
            Error::Keys(message) | Error::Os(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for Error {}

pub trait Platform {
    /// `None` when there is nothing to save and nothing to say about it: the
    /// clipboard is empty or was last written by us, the copy is marked private or
    /// not wanted, it only says that its data is still being fetched, or a newer
    /// copy has taken its place, for which the next event comes. On macOS also when
    /// the listener does not see the copy within 0.4 seconds, since its event is then
    /// still to come. A copy of which we keep nothing is left out silently too, such as
    /// an attachment out of Outlook, a file out of a zip folder or a drawing that is
    /// only there as a metafile. A copy that is wanted and cannot be read is an error,
    /// with a sentence for the person.
    ///
    /// `want` stands for `Rules::before_reading`. It is asked before any data is, for
    /// every app that can have made the copy, and it can be asked again. The address
    /// of the page is only known afterwards, so `Copied` still has to be judged.
    fn read_clipboard(
        &self,
        want: &dyn Fn(&Source) -> Wanted,
        with: Fields,
    ) -> Result<Option<Copied>, Error>;
    /// Without any formats it empties the clipboard.
    fn write_clipboard(&self, formats: &[Format]) -> Result<(), Error>;
    /// The system's count of clipboard changes, or 0 if it cannot be asked. It
    /// belongs to whatever is there at this moment, so for a copy that was read use
    /// `Copied::number`. After a write, take it first, and use it only if
    /// `holds_own_copy` still says yes afterwards.
    fn clipboard_number(&self) -> i64;
    /// Empties the clipboard, but only if it still holds the copy it held at that
    /// number. Says whether it did.
    fn clear_clipboard(&self, number: i64) -> Result<bool, Error>;
    /// Whether the clipboard still holds what `write_clipboard` put there last. It
    /// goes by the number after that write, so our own clip copied back by another
    /// program does not count. In doubt it says no.
    fn holds_own_copy(&self) -> bool;
    fn remember_target(&self);
    fn paste(&self) -> Result<Pasted, Error>;
    fn set_hotkey(&self, id: u32, keys: &str) -> Result<(), Error>;
    fn set_autostart(&self, on: bool) -> Result<(), Error>;
}
