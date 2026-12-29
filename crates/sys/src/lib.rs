use hoardling_core::{App, Format, Source, Wanted};
use keystroke::Keystroke;
use place::{Monitor, Native, Point, Rect};
use raw_window_handle::WindowHandle;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;
use type_text::Typed;

pub mod autostart;
mod clipboard;
mod clock;
pub mod contrast;
pub mod drag;
pub mod fake;
pub mod front;
#[cfg(any(windows, target_os = "macos"))]
pub mod guard;

#[cfg(any(windows, target_os = "macos"))]
pub mod http;
pub mod keep;
pub mod keyboard;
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
pub mod open;
mod origin;
pub mod place;
pub mod presence;
pub mod rights;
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

pub use clipboard::{Copied, Fields, TooLarge, source_app};
pub use clock::{double_click_time, utc_offset_minutes};
#[cfg(not(any(windows, target_os = "macos")))]
pub use fake::{Target, start};
#[cfg(target_os = "macos")]
pub use macos::{paste::Target, platform::start};
pub use origin::may_be_same_program;
#[cfg(windows)]
pub use windows::{paste::Target, platform::start};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    ClipboardChanged,
    Hotkey(u32),
    TrayOpen,
    TrayPause,
    TrayLock,
    TrayQuit,
    /// Somebody has opened the app while it runs. Only a Mac tells it so: elsewhere a second copy starts and
    /// sends `show`.
    OpenedAgain,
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
    /// Nothing was typed.
    Blocked(Blocked),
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
            Error::Blocked(blocked) => f.write_str(match blocked {
                Blocked::NeedsPermission => {
                    "allow Accessibility access to type into other programs"
                }
                Blocked::ElevatedTarget => {
                    "the other program runs with more rights, so nothing was typed"
                }
                Blocked::NoTarget => "there is no window to type into",
                Blocked::NotInFront => "the window is not in front, so nothing was typed",
            }),
            Error::Keys(message) | Error::Os(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for Error {}

/// Gets the file that the person picked, or `None` when they picked none. It can run on any thread.
pub type Chosen = Box<dyn FnOnce(Result<Option<PathBuf>, Error>) + Send>;

/// Belongs to the UI thread.
pub trait Platform {
    fn clipboard(&self) -> Box<dyn Clipboard>;
    /// Keeps the app in front as the one to paste into, and forgets the one from before. Comes
    /// before our window opens.
    fn remember_target(&self);
    /// That app. `None` when there was none to paste into.
    fn target(&self) -> Option<Target>;
    /// Hands the front back to that app. Comes after our window is hidden, unless that stays open.
    fn give_way(&self, stays_open: bool);
    /// The monitors that are there now.
    fn monitors(&self) -> Vec<Monitor<Native>>;
    /// Where the pointer of the mouse is.
    fn pointer(&self) -> Option<Point<Native>>;
    /// Where the person types in the app in front. That app has to answer, which can take 20 ms.
    /// Comes before our window is shown.
    fn caret(&self, monitors: &[Monitor<Native>]) -> Option<Rect<Native>>;
    /// Puts our window above the others and gives it the keyboard. Comes after it is shown. There is
    /// no handle in tests.
    fn come_forward(&self, window: Option<WindowHandle<'_>>, on_top: bool) -> Result<(), Error>;
    /// The choice for a window that is open already. The app in front keeps the keyboard.
    fn stay_on_top(&self, window: Option<WindowHandle<'_>>, on: bool) -> Result<(), Error>;
    /// Shows the system's own question where pasting needs a permission.
    fn ask_to_paste(&self);
    /// Whether the system lets us paste into other apps and look at them. Asks the person nothing.
    /// `None` where that takes no permission.
    fn may_use_apps(&self) -> Option<bool> {
        None
    }
    /// Asks Windows for Win+V. `false` while something still holds it, which ends when the person
    /// signs in the next time. Comes before the key is registered.
    fn take_win_v(&self) -> Result<bool, Error>;
    /// Windows uses Win+V itself again from the next time that the person signs in. Comes after the
    /// key is cleared.
    fn give_back_win_v(&self) -> Result<(), Error>;
    /// Replaces the hotkey with the same id. When the new keys are refused, the old ones stay.
    fn set_hotkey(&self, id: u32, keys: &str) -> Result<(), Error>;
    /// Does nothing if there is none with this id.
    fn clear_hotkey(&self, id: u32) -> Result<(), Error>;
    /// For the moments that `wake` tells about, after which the system may have dropped the
    /// hotkeys. Gives those that it did not take back. On Windows it draws the tray icon again too.
    fn register_again(&self) -> Vec<(u32, Error)>;
    /// Stops telling about changes of the clipboard, or starts again with the next one. The tray
    /// shows which it is.
    fn set_paused(&self, on: bool) -> Result<(), Error>;
    /// While the next copy is to be left out, the tray icon looks as in a pause and says this.
    fn set_skipping(&self, text: Option<&str>) -> Result<(), Error>;
    /// Open, pause and quit in the menu of the tray.
    fn set_tray_words(&self, _words: [&str; 3]) {}
    /// The entry that locks the history, under this name. `None` takes it out of the menu.
    fn set_tray_lock(&self, _words: Option<&str>) -> Result<(), Error> {
        Ok(())
    }
    fn set_autostart(&self, on: bool) -> Result<(), Error>;
    /// The hotkeys work without the icon too.
    fn set_tray_visible(&self, on: bool) -> Result<(), Error>;
    /// Whether this account can get administrator rights as itself.
    fn can_elevate(&self) -> bool {
        rights::can_elevate()
    }
    /// As `rights::start_elevated`.
    fn start_elevated(&self, args: &[&str]) -> Result<Option<rights::Ended>, Error> {
        rights::start_elevated(args)
    }
    /// Opens the system's window for a file: for a new one with this name, or for one that is there.
    /// It returns at once. The system asks before an old file is written over. When this fails,
    /// nobody was asked, and `then` never runs.
    fn choose_file(&self, new_name: Option<&str>, then: Chosen) -> Result<(), Error>;
    /// The folders in which other programs keep their data, `%APPDATA%` and `%LOCALAPPDATA%`.
    fn app_data(&self) -> [Option<PathBuf>; 2] {
        [None, None]
    }
    /// `choose_file` for a folder, which the person can also make there.
    fn choose_folder(&self, then: Chosen) -> Result<(), Error>;
    /// Starts to drag out of our window. Comes while the left button is held that was pressed there, and
    /// returns at once. `then` runs on the UI thread when it is over. The release of the button never
    /// reaches the window then. The window can go away meanwhile, as when the history is locked: the drag
    /// goes on, and `then` runs. When this fails, nothing is dragged and `then` never runs.
    fn drag(
        &self,
        _window: Option<WindowHandle<'_>>,
        _load: drag::Load,
        _then: Box<dyn FnOnce(drag::Ended)>,
    ) -> Result<(), Error> {
        Err(Error::Os("not on this system".into()))
    }
    /// Lets other programs drop something on our window, for as long as the window lives. Comes after it
    /// is shown for the first time.
    fn take_drops(
        &self,
        _window: Option<WindowHandle<'_>>,
        _on: drag::OnOver,
    ) -> Result<(), Error> {
        Ok(())
    }
    /// Gives memory back that the program has let go of. Comes after the window is gone, and does
    /// nothing outside Windows.
    fn release_memory(&self);
}

/// Reading, writing, clearing and pasting can block for seconds while another program is slow, so
/// they never go on the UI thread.
pub trait Clipboard: Send {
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
    ///
    /// It also hears of a copy that is marked private, with `Source::private` and
    /// without a title or an address. Its answer does not count then. With `Fields::private` such a
    /// copy is like any other.
    fn read(&self, want: &dyn Fn(&Source) -> Wanted, with: Fields)
    -> Result<Option<Copied>, Error>;
    /// `read` for the end of the session, when the main thread waits for it. On macOS nothing
    /// notices a copy then, so `want` is asked about the apps that were in front since the
    /// last look, and about the one that is there now.
    fn read_last(
        &self,
        want: &dyn Fn(&Source) -> Wanted,
        with: Fields,
    ) -> Result<Option<Copied>, Error> {
        self.read(want, with)
    }
    /// Whether what is there is marked private by now, and by which app: every one that can have made
    /// it, as `want` in `read` hears of them. Nobody if it has no mark, or is what we wrote ourselves.
    /// `None` if that is not known yet, because the clipboard is empty or has changed meanwhile. It
    /// asks for nothing else, no text, picture or name of a file, and also works while nobody listens
    /// for changes.
    ///
    /// On Windows one of the marks can only be read with the clipboard open, and a program that hangs
    /// can hold that up for seconds. Without `waits` such a mark is not known.
    fn marked_by(&self, waits: bool) -> Result<Option<Vec<Source>>, Error>;
    /// The plain text that is there, for a field of ours that somebody pastes into. Unlike `read` it
    /// also gives what we wrote ourselves and what is marked private. `None` when there is no text. One
    /// of more than `most` bytes is an error.
    fn text(&self, most: usize) -> Result<Option<String>, Error>;
    /// Whether the program that copies may still be about to put more there, so that it is better
    /// to wait a moment before reading. In doubt it says yes.
    fn may_be_unfinished(&self) -> bool {
        true
    }
    /// The number before and after, if nothing has happened to the copy but that its program has
    /// delivered what it had only promised, or has ended. The system tells that like a new copy.
    fn delivered(&self) -> Option<(i64, i64)> {
        None
    }
    /// The first number that is known to be about what is there now. It goes further back than
    /// `delivered`, but a change that a program has made to its copy in place can be missed. A mark
    /// as private is not.
    fn same_since(&self) -> i64 {
        self.number()
    }
    /// Without any formats it empties the clipboard.
    fn write(&self, formats: &[Format]) -> Result<(), Error>;
    /// `write` with the marks that keep it out of every history and off the person's other devices.
    fn write_private(&self, formats: &[Format]) -> Result<(), Error>;
    /// The system's count of clipboard changes, or 0 if it cannot be asked. It
    /// belongs to whatever is there at this moment, so for a copy that was read use
    /// `Copied::number`. After a write, take it first, and use it only if
    /// `holds_own_copy` still says yes afterwards.
    fn number(&self) -> i64;
    /// Empties the clipboard, but only if it still holds the copy it held at that
    /// number. Says whether it did.
    fn clear(&self, number: i64) -> Result<bool, Error>;
    /// `write`, but only if the clipboard still holds the copy it held at that number, and nobody
    /// has marked that as private since. Says whether it did.
    fn write_over(&self, number: i64, formats: &[Format]) -> Result<bool, Error>;
    /// Whether the clipboard still holds what `write` put there last. It
    /// goes by the number after that write, so our own clip copied back by another
    /// program does not count. In doubt it says no.
    fn holds_own_copy(&self) -> bool;
    /// Same as `Platform::target`, so it can be another app than a moment ago.
    fn target(&self) -> Option<Target>;
    /// The program behind this target. `None` when the system does not tell.
    fn app_of(&self, target: &Target) -> Option<App>;
    /// Returns once the target is in front.
    fn bring_forward(&self, target: &Target) -> Result<(), Blocked>;
    /// Sends these keys to the target if it is in front, and never brings it there.
    fn paste_if_in_front(&self, target: &Target, keys: &[Keystroke]) -> Result<Pasted, Error>;
    /// Types into the target if it is in front, and never brings it there. Esc ends it, and so does
    /// `stop`, which is asked before each character: it must be quick, or it slows the typing.
    fn type_text(
        &self,
        target: &Target,
        text: &str,
        delay: Duration,
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<Typed, Error>;
    /// Waits until no modifier key is held any more, and says whether that happened in time.
    fn wait_for_modifiers_up(&self, limit: Duration) -> bool;
    /// As `keep::keep`.
    fn keep(&self) -> Result<Option<keep::Whole>, Error>;
    /// As `keep::put_back`.
    fn put_back(&self, kept: &keep::Whole) -> Result<i64, Error>;
    /// As `keep::same`.
    fn same(&self, number: i64) -> bool;
    /// As `keep::take`, after this target was asked to copy. If a program has copied for it that it
    /// has started, as an app with a page in it has the browser of Windows, this names the target's.
    fn take(
        &self,
        target: &Target,
        want: &dyn Fn(&Source) -> Wanted,
        with: Fields,
    ) -> Result<keep::Taken, Error>;
    /// As `keep::copy_from`.
    fn copy_from(&self, target: &Target, keys: &[Keystroke]) -> Result<keystroke::Copied, Error>;
}
