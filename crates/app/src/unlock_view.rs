//! What the screen for unlocking and encryption shows, without a window.

use std::path::{Path, PathBuf};

use hoardling_core::Error;
use hoardling_core::lock::{self, Found, LockError};

use crate::lang::Lang;

/// The same as `UnlockPage` in the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Locked,
    Shut,
    Readable,
    Aside,
    Home,
    KeyLost,
    On,
    Change,
    Off,
    Running,
    Message,
}

/// What asks for the person instead of the password.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    TouchId,
    WindowsHello,
}

impl Reader {
    /// How the system calls it, in every language.
    pub fn name(self) -> &'static str {
        match self {
            Reader::TouchId => "Touch ID",
            Reader::WindowsHello => "Windows Hello",
        }
    }

    fn say(self, lang: &Lang, key: &str) -> String {
        let part = match self {
            Reader::TouchId => "touch-id",
            Reader::WindowsHello => "windows-hello",
        };
        lang.say(&format!("unlock.presence.{part}.{key}"), &[])
    }
}

/// Why it did not work without the password. If the person said no, there is nothing to tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    Login,
    ReaderNotNow,
    /// What it kept does not open the history any more.
    ReaderGone,
    Reader,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenedBy {
    Password,
    Login,
    Reader,
}

/// Why no password opens the history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shut {
    KeyMissing,
    KeyDamaged,
    KeyDoesNotFit,
    Newer,
    InUse,
    Full,
    Damaged,
    Unreadable,
}

impl Shut {
    /// `None` if only the password or the kept key was wrong, so that the page stays. No arm for all
    /// the others, here and below: a new error cannot go without words.
    pub fn after(error: &LockError) -> Option<Self> {
        Some(match error {
            LockError::WrongPassword | LockError::WrongKey => return None,
            LockError::KeyDoesNotFit => Self::KeyDoesNotFit,
            LockError::KeyFileMissing => Self::KeyMissing,
            LockError::KeyFileDamaged => Self::KeyDamaged,
            LockError::InUse | LockError::Busy => Self::InUse,
            LockError::DriveFull => Self::Full,
            LockError::Damaged => Self::Damaged,
            LockError::Db(_) | LockError::Io(_) | LockError::CopyFailed | LockError::OnlyALink => {
                Self::Unreadable
            }
        })
    }

    /// After `Store::open` and its kin.
    pub fn after_opening(error: Error) -> Self {
        match error {
            Error::NewerSchema { .. } => Self::Newer,
            Error::Db(e) => Self::after(&e.into()).unwrap_or(Self::Unreadable),
            Error::Io(e) => Self::after(&e.into()).unwrap_or(Self::Unreadable),
            Error::NotPlain => Self::Damaged,
            Error::Query(_)
            | Error::Missing
            | Error::EmptyName
            | Error::GroupLoop
            | Error::HotkeyTaken(_)
            | Error::TooLarge
            | Error::NoSuchBuffer(_)
            | Error::EmptyText
            | Error::NotSetAside => Self::Unreadable,
        }
    }

    /// Never one that offers a new history. The only copy of the old one may still wait under another
    /// name, and beside a new one the next `clean_up` would delete it.
    fn after_clean_up(error: &LockError) -> Self {
        match error {
            LockError::InUse | LockError::Busy => Self::InUse,
            LockError::DriveFull => Self::Full,
            _ => Self::Unreadable,
        }
    }

    /// Only where the history itself or its key is broken. An error while reading proves neither.
    pub fn offers_new(self) -> bool {
        matches!(
            self,
            Self::KeyMissing | Self::KeyDamaged | Self::KeyDoesNotFit | Self::Damaged
        )
    }

    fn key(self) -> &'static str {
        match self {
            Self::KeyMissing => "shut.key-missing",
            Self::KeyDamaged => "shut.key-damaged",
            Self::KeyDoesNotFit => "shut.key-does-not-fit",
            Self::Newer => "shut.newer",
            Self::InUse => "shut.in-use",
            Self::Full => "shut.full",
            Self::Damaged => "shut.damaged",
            Self::Unreadable => "shut.unreadable",
        }
    }
}

/// What is known about a history that a new one would replace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Old {
    Unknown,
    Readable,
    /// It is encrypted and its key is at hand, so the new one is encrypted with it too.
    SameKey,
}

/// Why the encryption or the password was not changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failed {
    InUse,
    /// The drive has no room for a second history.
    NoRoom,
    /// The drive has no room for anything.
    Full,
    Damaged(Old),
    Copy,
    Link,
    Unexpected,
}

impl Failed {
    fn after(error: &LockError, old: Old) -> Self {
        match error {
            LockError::InUse | LockError::Busy => Self::InUse,
            LockError::DriveFull => Self::NoRoom,
            LockError::Damaged => Self::Damaged(old),
            LockError::CopyFailed => Self::Copy,
            LockError::OnlyALink => Self::Link,
            LockError::Db(_)
            | LockError::Io(_)
            | LockError::WrongPassword
            | LockError::WrongKey
            | LockError::KeyDoesNotFit
            | LockError::KeyFileMissing
            | LockError::KeyFileDamaged => Self::Unexpected,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::InUse => "fail.in-use",
            Self::NoRoom => "fail.full",
            Self::Full => "shut.full",
            Self::Damaged(_) => "fail.damaged",
            Self::Copy => "fail.copy",
            Self::Link => "fail.link",
            Self::Unexpected => "fail.unexpected",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Locked,
    /// The history is lost, and its key file is there.
    Gone,
    Shut(Shut),
    /// Not encrypted although its key file is there, as after a backup was put back.
    Readable,
    /// The question before a new history.
    Aside(Old),
    AsideFailed {
        /// The old one is open again.
        open: bool,
    },
    Home,
    /// The history is open, and after the program quits nobody can open it again.
    KeyLost,
    On,
    Change,
    Off,
    Encrypting,
    Decrypting,
    Encrypted,
    Decrypted {
        has_backups: bool,
    },
    PasswordChanged,
    PasswordUnsure,
    BackupsDeleted,
    /// How many could not be deleted.
    BackupsKept(u64),
    Failed(Failed),
}

impl State {
    /// The question that a click on "Start a new history" leads to from here.
    pub fn question(self) -> Self {
        Self::Aside(match self {
            Self::Shut(Shut::KeyDoesNotFit) => Old::SameKey,
            Self::Failed(Failed::Damaged(old)) => old,
            _ => Old::Unknown,
        })
    }
}

pub fn key_file(history: &Path) -> PathBuf {
    let mut name = history.as_os_str().to_owned();
    name.push(".key");
    name.into()
}

/// What there is to open now, and the error for the log if there was one. `None`: nothing has to be
/// asked, open the history. For the start, for "Try again", and before anything that a click on the
/// page of a locked or lost history does, because a backup can be back by then. This program must
/// not have the history open.
pub fn look(history: &Path) -> (Option<State>, Option<LockError>) {
    let found = match lock::clean_up(history) {
        Ok(found) => found,
        Err(e) => return (Some(State::Shut(Shut::after_clean_up(&e))), Some(e)),
    };
    let state = match found {
        // If nobody can tell, better one question too many than clips that anyone can read.
        Found::Plain if key_file(history).try_exists().unwrap_or(true) => State::Readable,
        Found::Plain => return (None, None),
        Found::Encrypted => State::Locked,
        Found::KeyOnly => State::Gone,
    };
    if state != State::Readable
        && let Err(e) = lock::login_blob(history)
    {
        // There is no password to ask for.
        let why = Shut::after(&e).unwrap_or(Shut::Unreadable);
        return (Some(State::Shut(why)), Some(e));
    }
    (Some(state), None)
}

/// If `lock::unlock` fails on the pages for changing the password and for turning the encryption off.
/// `None`: the password was wrong.
pub fn after_check(error: &LockError) -> Option<State> {
    match error {
        LockError::WrongPassword | LockError::WrongKey => None,
        LockError::KeyFileMissing | LockError::KeyFileDamaged => Some(State::KeyLost),
        error => Some(State::Failed(Failed::after(error, Old::SameKey))),
    }
}

/// After `encrypt` or `decrypt`. `None` if the history did not open again: then nothing is recorded,
/// whatever became of the change, and `look` tells what comes next.
pub fn after_switch(
    encrypts: bool,
    refused: Option<&LockError>,
    is_open: bool,
    has_backups: bool,
) -> Option<State> {
    let old = if encrypts {
        Old::Readable
    } else {
        Old::SameKey
    };
    is_open.then_some(match refused {
        Some(error) => State::Failed(Failed::after(error, old)),
        None if encrypts => State::Encrypted,
        None => State::Decrypted { has_backups },
    })
}

/// After `change_password` failed. Trying the new password tells which one holds.
pub fn after_failed_change<T>(error: &LockError, new: &Result<T, LockError>) -> State {
    match new {
        Ok(_) => State::PasswordChanged,
        Err(LockError::WrongPassword) => State::Failed(match error {
            // No second history is needed here.
            LockError::DriveFull => Failed::Full,
            error => Failed::after(error, Old::SameKey),
        }),
        Err(LockError::KeyFileMissing | LockError::KeyFileDamaged) => State::KeyLost,
        Err(_) => State::PasswordUnsure,
    }
}

/// What the sentences name, and what is turned on.
#[derive(Clone, Copy, Debug)]
pub struct Facts<'a> {
    pub history: &'a Path,
    /// From `lock::plain_copy`.
    pub plain_copy: Option<&'a Path>,
    /// How many can be read without a password.
    pub backups: u64,
    pub backup_folder: &'a Path,
    /// How many histories were set aside as damaged. They go when the history is encrypted.
    pub damaged: u64,
    pub opened_by: OpenedBy,
    pub login_on: bool,
    /// The one of this computer, also while it cannot be used, if it is turned on.
    pub reader: Option<Reader>,
    /// False after `Refused::ReaderGone` until the program starts again, although what it kept is still
    /// there: on a stick that two computers share, it can be right for the other one.
    pub reader_on: bool,
    /// A PC without the part that limits how often somebody can guess the PIN.
    pub no_tpm: bool,
    /// What the login or the reader said on this page. Nobody asked yet on a page that is new.
    pub refused: Option<Refused>,
}

/// A control. Without a label it is not there.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Words {
    pub label: String,
    pub about: String,
}

/// One field for each property of `Unlock` that does not change while a page is worked with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub page: Page,
    pub notice: String,
    pub lines: Vec<String>,
    /// The first line says what went wrong.
    pub failed: bool,
    /// Stands for the first line while the reader asks.
    pub waiting: String,

    pub back: Words,
    pub more: Words,
    pub again: Words,
    pub folder: Words,
    pub aside: Words,
    pub aside_yes: Words,

    pub password: Words,
    pub show: Words,
    pub unlock: Words,
    pub forgot: Words,
    pub use_reader: Words,

    pub login: Words,
    pub login_on: bool,
    pub login_problem: String,
    pub reader: Words,
    pub reader_on: bool,
    pub reader_problem: String,
    pub change: Words,
    pub off: Words,

    pub old_needed: bool,
    pub old: Words,
    pub new: Words,
    pub repeat: Words,
    pub encrypt: Words,
    pub change_yes: Words,
    pub off_yes: Words,

    pub checking: String,
    pub empty: String,
    pub differ: String,
    pub forget: String,
}

pub fn view(lang: &Lang, state: State, facts: &Facts) -> View {
    let key_file = key_file(facts.history);
    let key_file = key_file.file_name().unwrap_or_default().to_string_lossy();
    let folder = facts.backup_folder.to_string_lossy();
    let reader = facts.reader.map_or("", Reader::name);
    let values = [("file", &*key_file), ("folder", &*folder), ("name", reader)];
    let say = |key: &str| lang.say(&format!("unlock.{key}"), &values);
    let count = |key: &str, n: u64| lang.count(&format!("unlock.{key}"), n, &values);
    let named = |key: &str, path: &Path| {
        lang.say(
            &format!("unlock.{key}"),
            &[("file", &path.to_string_lossy())],
        )
    };
    let words = |label: &str, about: &str| Words {
        label: say(label),
        about: if about.is_empty() {
            String::new()
        } else {
            say(about)
        },
    };
    let words_if = |is_there: bool, label: &str| {
        if is_there {
            words(label, "")
        } else {
            Words::default()
        }
    };
    // Before a password is asked for: why it is.
    let refused = facts.refused.map(|refused| match (refused, facts.reader) {
        (Refused::ReaderNotNow, _) => say("presence.not-now"),
        (Refused::ReaderGone, Some(reader)) => reader.say(lang, "gone"),
        (Refused::Reader | Refused::ReaderGone, _) => say("presence.failed"),
        (Refused::Login, _) => say("login-refused"),
    });

    let page = match state {
        State::Locked | State::Gone => Page::Locked,
        State::Shut(_) => Page::Shut,
        State::Readable => Page::Readable,
        State::Aside(_) => Page::Aside,
        State::Home => Page::Home,
        State::KeyLost => Page::KeyLost,
        State::On => Page::On,
        State::Change => Page::Change,
        State::Off => Page::Off,
        State::Encrypting | State::Decrypting => Page::Running,
        State::AsideFailed { .. }
        | State::Encrypted
        | State::Decrypted { .. }
        | State::PasswordChanged
        | State::PasswordUnsure
        | State::BackupsDeleted
        | State::BackupsKept(_)
        | State::Failed(_) => Page::Message,
    };

    let lines = match state {
        State::Locked => vec![
            refused.unwrap_or_else(|| say("locked")),
            say("not-recording"),
        ],
        State::Gone => vec![
            say("gone"),
            named("gone-backup", facts.history),
            say("gone-new"),
            say("not-recording"),
        ],
        State::Shut(why) => vec![say(why.key()), say("not-recording")],
        State::Readable => vec![say("readable.about"), say("readable.choose")],
        State::Aside(old) => {
            let (old, new) = match old {
                Old::Unknown => ("aside.needs-password", "aside.plain"),
                Old::Readable => ("aside.readable", "aside.plain"),
                Old::SameKey => ("aside.needs-password", "aside.same-key"),
            };
            vec![say("aside.question"), say(old), say(new)]
        }
        State::AsideFailed { open } => vec![
            say("aside.failed"),
            say(if open {
                "fail.unchanged"
            } else {
                "not-recording"
            }),
        ],
        State::Home => {
            let mut lines = vec![say("home.is-on")];
            if facts.reader.is_some() {
                lines.push(say("home.one-way"));
            }
            lines
        }
        State::KeyLost => vec![say("home.key-lost"), say("home.key-lost-way-out")],
        State::On => {
            let mut lines = vec![say("on.about"), say("on.not-protected")];
            if facts.damaged > 0 {
                lines.push(count("on.damaged", facts.damaged));
            }
            lines
        }
        State::Change => {
            let mut lines: Vec<_> = refused.into_iter().collect();
            match facts.opened_by {
                OpenedBy::Password => {}
                OpenedBy::Login => lines.push(say("change.login-is-enough")),
                OpenedBy::Reader => lines.push(say("change.presence-is-enough")),
            }
            lines.push(say("change.old-copies"));
            lines
        }
        State::Off => {
            let mut lines: Vec<_> = refused.into_iter().collect();
            if facts.opened_by == OpenedBy::Reader {
                lines.push(say("change.presence-is-enough"));
            }
            lines.push(say("off.about"));
            if facts.opened_by == OpenedBy::Login {
                lines.push(say("off.login"));
            }
            lines
        }
        State::Encrypting => vec![say("running.encrypting"), say("running.later")],
        State::Decrypting => vec![say("running.decrypting"), say("running.later")],
        State::Encrypted => {
            let mut lines = vec![say("message.encrypted")];
            if facts.backups > 0 {
                lines.push(count("message.backups", facts.backups));
            }
            lines
        }
        State::Decrypted { has_backups } => {
            let mut lines = vec![say("message.decrypted")];
            if has_backups {
                lines.push(say("message.decrypted-backups"));
            }
            lines
        }
        State::PasswordChanged => vec![say("message.changed")],
        State::PasswordUnsure => vec![say("fail.password-unsure")],
        State::BackupsDeleted => vec![say("message.backups-deleted")],
        State::BackupsKept(kept) => vec![count("message.backups-kept", kept)],
        State::Failed(why) => vec![say(why.key()), say("fail.unchanged")],
    };

    let copy = facts.plain_copy.and_then(|copy| match page {
        // It may be the last thing that opens.
        Page::Shut | Page::KeyLost => Some(named("shut.plain-copy", copy)),
        Page::Locked | Page::Home | Page::Message => Some(named("plain-copy", copy)),
        _ => None,
    });
    let backups = (facts.backups > 0 && matches!(page, Page::Home | Page::On))
        .then(|| count("on.backups", facts.backups));
    let notice = copy.into_iter().chain(backups).collect::<Vec<_>>();

    let failed = matches!(
        state,
        State::KeyLost
            | State::AsideFailed { .. }
            | State::PasswordUnsure
            | State::BackupsKept(_)
            | State::Failed(_)
    );
    let delete = |n: u64| Words {
        label: count("message.delete", n),
        about: String::new(),
    };
    let problem = say("home.login-failed");

    View {
        page,
        notice: notice.join(" "),
        lines,
        failed,
        waiting: say("presence.waiting"),

        back: match state {
            State::Readable => words("readable.go-on", ""),
            State::KeyLost => words("shut.folder", ""),
            _ if page == Page::Message && !failed => words("done", ""),
            _ => words("back", ""),
        },
        more: match state {
            State::Readable => words("readable.encrypt", ""),
            State::KeyLost => words("off.start", ""),
            State::Encrypted if facts.backups > 0 => delete(facts.backups),
            State::BackupsKept(kept) => delete(kept),
            State::Failed(Failed::Damaged(_)) => words("shut.aside", ""),
            _ => Words::default(),
        },
        again: words_if(page == Page::Shut || state == State::Gone, "shut.again"),
        folder: words_if(page == Page::Shut || state == State::Gone, "shut.folder"),
        aside: words_if(
            matches!(state, State::Shut(why) if why.offers_new()),
            "shut.aside",
        ),
        aside_yes: words("aside.yes", ""),

        password: words("password", ""),
        show: words("show", "show-about"),
        unlock: words(
            if state == State::Gone {
                "aside.yes"
            } else {
                "unlock"
            },
            "",
        ),
        forgot: words("forgot", ""),
        // A lost history cannot be opened, and a new one needs the password.
        use_reader: words_if(state == State::Locked && facts.reader_on, "presence.use"),

        login: words("home.login", "home.login-about"),
        login_on: facts.login_on,
        login_problem: if facts.refused == Some(Refused::Login) {
            problem.clone()
        } else {
            String::new()
        },
        reader: facts.reader.map_or_else(Words::default, |reader| {
            let mut about = reader.say(lang, "about");
            if reader == Reader::WindowsHello && facts.no_tpm {
                about = format!("{about} {}", reader.say(lang, "no-tpm"));
            }
            Words {
                label: reader.say(lang, "label"),
                about,
            }
        }),
        reader_on: facts.reader_on,
        reader_problem: match facts.refused {
            Some(Refused::ReaderNotNow) => say("presence.not-now"),
            Some(Refused::ReaderGone | Refused::Reader) => problem,
            Some(Refused::Login) | None => String::new(),
        },
        change: words("change.start", ""),
        off: words("home.off", "home.off-about"),

        old_needed: match facts.opened_by {
            OpenedBy::Password => true,
            // Setting a new password needs none, and that is enough to turn the encryption off.
            OpenedBy::Login => page != Page::Change,
            OpenedBy::Reader => false,
        },
        old: words("change.old", ""),
        new: words(
            if page == Page::Change {
                "change.new"
            } else {
                "password"
            },
            "on.hint",
        ),
        repeat: words("on.repeat", ""),
        encrypt: words("on.start", ""),
        change_yes: words("change.start", ""),
        off_yes: words("off.start", ""),

        checking: say("checking"),
        empty: say("empty"),
        differ: say("differ"),
        forget: say("on.forget"),
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::io;

    use hoardling_core::Store;

    use super::*;

    const PASSWORD: &str = "correct horse battery";
    const OTHER: &str = "something else";

    struct History {
        folder: tempfile::TempDir,
    }

    impl History {
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let history = Self { folder };
            drop(Store::open(&history.path()).unwrap());
            history
        }

        fn encrypted() -> Self {
            let history = Self::new();
            drop(lock::encrypt(&history.path(), PASSWORD).unwrap());
            history
        }

        fn path(&self) -> PathBuf {
            self.folder.path().join("history.db")
        }

        fn key(&self) -> PathBuf {
            key_file(&self.path())
        }

        /// As if another program changed the encryption.
        fn while_in_use<T>(&self, work: impl FnOnce(&Path) -> T) -> T {
            let file = File::create(self.folder.path().join("history.db.lock")).unwrap();
            let _held = lock::hold_lock(file).unwrap();
            work(&self.path())
        }

        fn look(&self) -> Option<State> {
            look(&self.path()).0
        }
    }

    #[track_caller]
    fn error<T, E>(result: Result<T, E>) -> E {
        result.err().expect("it worked")
    }

    fn io(kind: io::ErrorKind) -> io::Error {
        kind.into()
    }

    fn facts() -> Facts<'static> {
        Facts {
            history: Path::new("/data/history.db"),
            plain_copy: None,
            backups: 0,
            backup_folder: Path::new("/backups"),
            damaged: 0,
            opened_by: OpenedBy::Password,
            login_on: false,
            reader: None,
            reader_on: false,
            no_tpm: false,
            refused: None,
        }
    }

    /// A click on the page comes long after the page was filled.
    #[test]
    fn what_was_put_back_meanwhile_is_found_and_a_readable_backup_is_not_opened_unasked() {
        let history = History::encrypted();
        let encrypted_backup = fs::read(history.path()).unwrap();
        assert_eq!(history.look(), Some(State::Locked));

        fs::remove_file(history.path()).unwrap();
        assert_eq!(history.look(), Some(State::Gone));
        fs::write(history.path(), encrypted_backup).unwrap();
        assert_eq!(history.look(), Some(State::Locked));

        fs::copy(History::new().path(), history.path()).unwrap();
        assert_eq!(history.look(), Some(State::Readable));
        // The key file goes when the person wants to go on without encryption.
        fs::remove_file(history.key()).unwrap();
        assert_eq!(history.look(), None);
    }

    #[test]
    fn no_password_is_asked_for_that_nothing_can_check() {
        let history = History::encrypted();
        fs::write(history.key(), "hoardling-key 2\n").unwrap();
        let (state, error) = look(&history.path());
        assert_eq!(state, Some(State::Shut(Shut::KeyDamaged)));
        assert!(matches!(error, Some(LockError::KeyFileDamaged)));
        fs::remove_file(history.key()).unwrap();
        assert_eq!(history.look(), Some(State::Shut(Shut::KeyMissing)));

        fs::write(history.key(), "hoardling-key 2\n").unwrap();
        fs::remove_file(history.path()).unwrap();
        assert_eq!(history.look(), Some(State::Shut(Shut::KeyDamaged)));
    }

    #[test]
    fn every_reason_that_keeps_a_history_shut_is_told_apart() {
        let (history, other) = (History::new(), History::encrypted());
        let path = history.path();
        let key = lock::encrypt(&path, PASSWORD).unwrap();
        for wrong in [
            error(lock::unlock(&path, OTHER)),
            error(lock::unlock_with_login(&other.path(), key.bytes())),
        ] {
            assert_eq!(Shut::after(&wrong), None);
        }
        fs::copy(other.key(), history.key()).unwrap();
        let other_key = lock::unlock(&path, PASSWORD).unwrap();
        let does_not_fit = error(lock::decrypt(&path, &other_key));
        assert_eq!(Shut::after(&does_not_fit), Some(Shut::KeyDoesNotFit));

        let newer = History::new();
        let mut bytes = fs::read(newer.path()).unwrap();
        // Where SQLite keeps `user_version`.
        bytes[60..64].copy_from_slice(&9999u32.to_be_bytes());
        fs::write(newer.path(), bytes).unwrap();
        let newer = error(Store::open(&newer.path()));
        assert_eq!(Shut::after_opening(newer), Shut::Newer);

        for (kind, why) in [
            (io::ErrorKind::PermissionDenied, Shut::Unreadable),
            (io::ErrorKind::NotFound, Shut::Unreadable),
            (io::ErrorKind::StorageFull, Shut::Full),
            (io::ErrorKind::QuotaExceeded, Shut::Full),
            (io::ErrorKind::FileTooLarge, Shut::Full),
        ] {
            assert_eq!(Shut::after(&io(kind).into()), Some(why), "{kind}");
            assert_eq!(Shut::after_opening(Error::Io(io(kind))), why, "{kind}");
        }
        assert_eq!(Shut::after(&LockError::Damaged), Some(Shut::Damaged));
        assert_eq!(Shut::after_opening(Error::NotPlain), Shut::Damaged);
    }

    /// A drive that is full or not connected says nothing about the history on it.
    #[test]
    fn a_new_history_is_offered_only_if_the_old_one_or_its_key_is_broken() {
        for (why, offers) in [
            (Shut::KeyMissing, true),
            (Shut::KeyDamaged, true),
            (Shut::KeyDoesNotFit, true),
            (Shut::Damaged, true),
            (Shut::Newer, false),
            (Shut::InUse, false),
            (Shut::Full, false),
            (Shut::Unreadable, false),
        ] {
            let lang = Lang::new("en", &[]);
            let view = view(&lang, State::Shut(why), &facts());
            assert_eq!(!view.aside.label.is_empty(), offers, "{why:?}");
        }
    }

    /// Beside a new history, the next `clean_up` would delete the old one under its other name.
    #[test]
    fn no_new_history_is_offered_while_the_old_one_waits_under_another_name() {
        let history = History::new();
        // As after a crash on a drive without hard links, and something keeps it from coming back.
        let old = history.folder.path().join("history.db.old");
        fs::rename(history.path(), &old).unwrap();
        fs::create_dir(history.path()).unwrap();
        assert_eq!(history.look(), Some(State::Shut(Shut::Unreadable)));
        assert!(old.exists());
        // Not even if it looked like damage.
        for error in [LockError::Damaged, LockError::KeyFileMissing] {
            assert!(!Shut::after_clean_up(&error).offers_new());
        }

        fs::remove_dir(history.path()).unwrap();
        assert_eq!(history.look(), None);
        assert!(history.path().exists());
        let in_use = history.while_in_use(|path| look(path).0);
        assert_eq!(in_use, Some(State::Shut(Shut::InUse)));
    }

    #[test]
    fn a_change_that_failed_says_why() {
        // Damaged in the middle, where opening it does not look.
        let history = History::new();
        let mut bytes = fs::read(history.path()).unwrap();
        let page = usize::from(u16::from_be_bytes([bytes[16], bytes[17]]));
        bytes[page..].fill(0xff);
        fs::write(history.path(), bytes).unwrap();
        let damaged = error(lock::encrypt(&history.path(), PASSWORD));

        let twice = error(lock::encrypt(&History::encrypted().path(), PASSWORD));

        let open = History::new();
        let store = Store::open(&open.path()).unwrap();
        let open = error(lock::encrypt(&open.path(), PASSWORD));
        drop(store);

        for (error, why) in [
            (damaged, Failed::Damaged(Old::Readable)),
            (twice, Failed::Unexpected),
            (open, Failed::InUse),
            (LockError::InUse, Failed::InUse),
            (LockError::DriveFull, Failed::NoRoom),
            (LockError::CopyFailed, Failed::Copy),
            (LockError::OnlyALink, Failed::Link),
        ] {
            let state = after_switch(true, Some(&error), true, false);
            assert_eq!(state, Some(State::Failed(why)));
        }
    }

    /// Or the page says that all is well while nothing is recorded.
    #[test]
    fn a_history_that_did_not_open_again_is_looked_for_whatever_became_of_the_change() {
        let refused = LockError::DriveFull;
        for encrypts in [true, false] {
            for refused in [None, Some(&refused)] {
                assert_eq!(after_switch(encrypts, refused, false, true), None);
            }
        }
        assert_eq!(after_switch(true, None, true, true), Some(State::Encrypted));
        let has_backups = true;
        assert_eq!(
            after_switch(false, None, true, has_backups),
            Some(State::Decrypted { has_backups })
        );
    }

    /// The person must not have to guess which password holds.
    #[test]
    fn the_new_password_tells_how_a_failed_change_ended() {
        let history = History::new();
        let path = history.path();
        let key = lock::encrypt(&path, PASSWORD).unwrap();
        let after = |error: &LockError| after_failed_change(error, &lock::unlock(&path, OTHER));

        let in_use = history.while_in_use(|path| error(lock::change_password(path, &key, OTHER)));
        assert_eq!(after(&in_use), State::Failed(Failed::InUse));
        assert_eq!(after(&LockError::DriveFull), State::Failed(Failed::Full));

        // The file took its place, and flushing it once more failed.
        lock::change_password(&path, &key, OTHER).unwrap();
        let flush = LockError::Io(io(io::ErrorKind::Other));
        assert_eq!(after(&flush), State::PasswordChanged);

        fs::remove_file(history.key()).unwrap();
        assert_eq!(after(&flush), State::KeyLost);
        fs::create_dir(history.key()).unwrap();
        assert_eq!(after(&flush), State::PasswordUnsure);
    }

    #[test]
    fn a_key_file_that_is_lost_while_the_history_is_open_is_not_taken_for_a_failure() {
        let history = History::new();
        let path = history.path();
        let key = lock::encrypt(&path, PASSWORD).unwrap();
        assert_eq!(after_check(&error(lock::unlock(&path, OTHER))), None);
        let in_use = after_check(&LockError::InUse);
        assert_eq!(in_use, Some(State::Failed(Failed::InUse)));

        fs::write(history.key(), "hoardling-key 2\n").unwrap();
        let damaged = after_check(&error(lock::unlock(&path, PASSWORD)));
        assert_eq!(damaged, Some(State::KeyLost));
        fs::remove_file(history.key()).unwrap();
        let missing = after_check(&error(lock::unlock(&path, PASSWORD)));
        assert_eq!(missing, Some(State::KeyLost));

        // The way out that the page offers.
        lock::decrypt(&path, &key).unwrap();
        assert_eq!(history.look(), None);
    }

    #[test]
    fn the_question_says_what_becomes_of_the_old_history() {
        let question = |state: State| state.question();
        for (state, old) in [
            (State::Locked, Old::Unknown),
            (State::Gone, Old::Unknown),
            (State::Shut(Shut::KeyMissing), Old::Unknown),
            (State::Shut(Shut::KeyDoesNotFit), Old::SameKey),
        ] {
            assert_eq!(question(state), State::Aside(old));
        }
        for (encrypts, old) in [(true, Old::Readable), (false, Old::SameKey)] {
            let damaged = after_switch(encrypts, Some(&LockError::Damaged), true, false);
            assert_eq!(question(damaged.unwrap()), State::Aside(old));
        }
    }

    #[test]
    fn home_names_everything_that_can_be_read_without_a_password() {
        let lang = Lang::new("en", &[]);
        let mut facts = facts();
        assert_eq!(view(&lang, State::Home, &facts).notice, "");
        facts.backups = 2;
        let backups = view(&lang, State::Home, &facts).notice;
        assert!(backups.starts_with("2 earlier backups in /backups can be read"));
        facts.plain_copy = Some(Path::new("/data/history.db.old"));
        let both = view(&lang, State::Home, &facts).notice;
        assert!(both.contains("/data/history.db.old") && both.ends_with(&backups));
        // On these pages it may be the last thing that opens.
        for state in [State::KeyLost, State::Shut(Shut::KeyMissing)] {
            let notice = view(&lang, state, &facts).notice;
            assert!(notice.contains("Do not delete it"), "{state:?}: {notice}");
        }
    }

    #[test]
    fn only_a_pc_without_a_tpm_warns_about_the_pin() {
        let lang = Lang::new("en", &[]);
        for (reader, no_tpm, warns) in [
            (Reader::WindowsHello, true, true),
            (Reader::WindowsHello, false, false),
            (Reader::TouchId, true, false),
        ] {
            let facts = Facts {
                reader: Some(reader),
                no_tpm,
                ..facts()
            };
            let about = view(&lang, State::Home, &facts).reader.about;
            assert_eq!(about.contains("no TPM"), warns, "{reader:?} {no_tpm}");
        }
    }

    #[test]
    fn no_page_has_a_gap_in_its_sentences() {
        let every = [
            State::Locked,
            State::Gone,
            State::Shut(Shut::KeyMissing),
            State::Shut(Shut::KeyDamaged),
            State::Shut(Shut::KeyDoesNotFit),
            State::Shut(Shut::Newer),
            State::Shut(Shut::InUse),
            State::Shut(Shut::Full),
            State::Shut(Shut::Damaged),
            State::Shut(Shut::Unreadable),
            State::Readable,
            State::Aside(Old::Unknown),
            State::Aside(Old::Readable),
            State::Aside(Old::SameKey),
            State::AsideFailed { open: true },
            State::AsideFailed { open: false },
            State::Home,
            State::KeyLost,
            State::On,
            State::Change,
            State::Off,
            State::Encrypting,
            State::Decrypting,
            State::Encrypted,
            State::Decrypted { has_backups: true },
            State::PasswordChanged,
            State::PasswordUnsure,
            State::BackupsDeleted,
            State::BackupsKept(3),
            State::Failed(Failed::InUse),
            State::Failed(Failed::NoRoom),
            State::Failed(Failed::Full),
            State::Failed(Failed::Damaged(Old::Unknown)),
            State::Failed(Failed::Copy),
            State::Failed(Failed::Link),
            State::Failed(Failed::Unexpected),
        ];
        let refusals = [
            None,
            Some(Refused::Login),
            Some(Refused::ReaderNotNow),
            Some(Refused::ReaderGone),
            Some(Refused::Reader),
        ];
        for code in Lang::codes() {
            let lang = Lang::new(code, &[]);
            for state in every {
                for reader in [Reader::TouchId, Reader::WindowsHello] {
                    for (n, refused) in refusals.into_iter().enumerate() {
                        let facts = Facts {
                            plain_copy: Some(Path::new("/data/history.db.old")),
                            backups: n as u64,
                            damaged: 1,
                            opened_by: OpenedBy::Reader,
                            reader: Some(reader),
                            reader_on: true,
                            no_tpm: true,
                            refused,
                            ..facts()
                        };
                        // All of its texts at once.
                        let view = format!("{:?}", view(&lang, state, &facts));
                        assert!(!view.contains("unlock."), "{code} {state:?}: {view}");
                        for name in ["file", "folder", "name", "count"] {
                            let gap = format!("{{{name}}}");
                            assert!(!view.contains(&gap), "{code} {state:?}: {view}");
                        }
                    }
                }
            }
        }
    }
}
