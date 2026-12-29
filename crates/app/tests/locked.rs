//! The app with a history that is encrypted.

mod clip_screens;
mod desk;

use desk::keeper::Keep;
use desk::*;
use hoardling::backups;
use hoardling::cli::Command;
use hoardling::cli_output::{self, LOCKED};
use hoardling::commands::Here;
use hoardling::data_folder::HISTORY;
use hoardling::health::Problem;
use hoardling::keeper::Keeper;
use hoardling::lock_run;
use hoardling::lock_work::{LockWork, Tried};
use hoardling::picture_files::PictureFiles;
use hoardling::settings::{CommandHotkey, Every, ScheduledBackup, Settings};
use hoardling::startup::open_history;
use hoardling::worker::Job;
use hoardling::{
    Clips, Commands, Condition, Editor, EditorAct, Frame, KeyList, Screen, Sight, Transfer,
    TransferAction, TransferPage, Unlock, UnlockPage,
};
use hoardling_core::{Capture, ClipId, Format, HotkeyTarget, Origin, Rescue, Source, Store, lock};
use hoardling_sys::drag::{Dropped, Ended, Over};
use hoardling_sys::fake::Fake;
use hoardling_sys::presence::PresenceError;
use hoardling_sys::{Event, Platform, notice};
use i_slint_backend_testing::mock_elapsed_time;
use rusqlite::Connection;
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, Model};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime};
use std::{fs, io};
use tempfile::TempDir;

const PASSWORD: &str = "correct horse battery";
const ANOTHER: &str = "a new horse";

/// A data folder with an encrypted history that holds these clips.
fn encrypted(texts: &[&str]) -> TempDir {
    let dir = readable(texts);
    lock::encrypt(&dir.path().join(HISTORY), PASSWORD).unwrap();
    dir
}

fn readable(texts: &[&str]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(&dir.path().join(HISTORY)).unwrap().store;
    for text in texts {
        store.add(&capture(text)).unwrap();
    }
    dir
}

/// The start of the app in this folder.
fn start(dir: TempDir) -> App {
    start_with(dir, sheet(), Arc::default())
}

fn start_with(dir: TempDir, settings: Settings, keep: Arc<Keep>) -> App {
    let began = SystemTime::now();
    let (vault, went) = open_history(&dir.path().join(HISTORY), Instant::now(), keep.clone());
    let mut loaded = Settings::load(Path::new("no such folder"));
    loaded.settings = settings;
    let app = App::in_dir(dir, Fake::default(), vault, loaded);
    lock_run::set_keeper(&app.view, keep);
    lock_run::came(&app.view, went, began);
    app
}

/// Ends Hoardling, and starts it again in the same folder.
fn restart(app: App, keep: &Arc<Keep>) -> App {
    let settings = app.view.settings();
    app.view.finish();
    let App { view, dir, .. } = app;
    drop(view);
    start_with(dir, settings, keep.clone())
}

/// The files under this folder that hold these words.
fn holding(folder: &Path, words: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(holding(&path, words));
        } else if let Ok(bytes) = fs::read(&path)
            && bytes
                .windows(words.len())
                .any(|part| part == words.as_bytes())
        {
            found.push(path);
        }
    }
    found
}

/// What the small notice of the system has said last. Only the stand-in on Linux remembers it.
fn last_notice() -> Option<String> {
    #[cfg(any(windows, target_os = "macos"))]
    let said = None;
    #[cfg(not(any(windows, target_os = "macos")))]
    let said = Some(notice::last());
    said
}

fn is_readable(history: &Path) -> bool {
    fs::read(history).unwrap().starts_with(b"SQLite format 3")
}

impl App {
    /// Opens the window, which waits for the page that was there before to be left.
    fn opens(&self) {
        self.view.on_event(HOTKEY);
        self.wait();
        self.pause();
    }

    /// Until a new page takes an Enter.
    fn pause(&self) {
        let event = WindowEvent::WindowActiveChanged(true);
        self.window().window().dispatch_event(event);
        settle();
        mock_elapsed_time(Duration::from_millis(501));
    }

    fn shows(&self, page: UnlockPage) -> bool {
        let window = self.window();
        window.global::<Frame>().get_shown() == Screen::Unlock
            && window.global::<Unlock>().get_page() == page
    }

    fn line(&self, n: usize) -> String {
        let lines = self.window().global::<Unlock>().get_lines();
        lines.row_data(n).unwrap_or_default().into()
    }

    fn say(&self, key: &str) -> String {
        self.view.lang().say(key, &[])
    }

    fn wrong(&self) -> String {
        self.window().global::<Unlock>().get_wrong().into()
    }

    /// Types it on the page and waits for the answer.
    fn enter(&self, password: &str) {
        self.type_text(password);
        self.press(Key::Return);
        self.until("the answer to a password", |app| {
            !app.view.is_open() || !app.window().global::<Unlock>().get_checking()
        });
        self.wait();
    }

    /// The clips, once it is unlocked.
    fn unlock(&self) -> Vec<String> {
        if !self.view.is_open() {
            self.opens();
        }
        self.enter(PASSWORD);
        assert_eq!(self.view.shown(), Screen::Clips);
        self.catch_up();
        self.lines()
    }

    fn lock(&self) {
        assert!(self.view.run("lock-history", false));
        self.until("the lock", |app| app.fake.tray_lock().is_none());
        self.catch_up();
    }

    fn history(&self) -> PathBuf {
        self.dir.path().join(HISTORY)
    }

    fn page<T>(&self, ask: impl FnOnce(Unlock<'_>) -> T) -> T {
        ask(self.window().global::<Unlock>())
    }

    /// This page is there, and nothing runs that a click would have to wait for.
    fn comes_to(&self, page: UnlockPage) {
        self.until(&format!("{page:?}"), |app| {
            app.view.is_open() && app.shows(page) && !app.page(|data| data.get_checking())
        });
        self.pause();
    }

    /// Opens the page for the encryption.
    fn goes_to(&self, page: UnlockPage) {
        self.view.go(Screen::Unlock, "");
        self.comes_to(page);
    }

    fn encrypt(&self) {
        self.goes_to(UnlockPage::On);
        assert_eq!(self.page(|data| data.invoke_encrypt(PASSWORD.into())), "");
        self.comes_to(UnlockPage::Message);
    }

    /// From the page of the encrypted history.
    fn change_password(&self, present: &str, new: &str) {
        self.page(|data| data.invoke_open(UnlockPage::Change));
        self.comes_to(UnlockPage::Change);
        assert_eq!(
            self.page(|data| data.invoke_change(present.into(), new.into())),
            ""
        );
    }

    fn arrives(&self, at: Screen) {
        self.until(&format!("the screen {at:?}"), |app| {
            app.view.is_open()
                && app.view.shown() == at
                && app.window().global::<Frame>().get_shown() == at
        });
        self.pause();
    }

    fn lists(&self, clips: &[&str]) {
        self.until(&format!("{clips:?}"), |app| app.lines() == clips);
    }
}

#[test]
fn a_start_with_a_locked_history_shows_its_page_and_records_nothing() {
    let app = start(encrypted(&["one"]));
    app.view.start_hidden(|text| {
        let why = "The history is locked. Nothing is recorded until you unlock it.";
        assert_eq!(text, why);
        Ok(())
    });
    assert!(app.view.is_paused() && !app.view.is_open());
    app.copy("a password");

    // The second time from a window that was closed a moment ago.
    for _ in 0..2 {
        app.opens();
        assert!(app.shows(UnlockPage::Locked));
        assert_eq!(app.line(0), app.say("unlock.locked"));
        // The list that is not there has nothing to complain about.
        assert_eq!(app.window().get_notice(), "");
        app.press(Key::Escape);
        assert!(!app.view.is_open());
        app.wait();
    }
    assert_eq!(app.fake.reads(), 0);
}

/// Also while the icon is hidden and no hotkey works.
#[test]
fn opening_the_app_again_shows_the_window_and_a_locked_history_asks_for_its_password() {
    let settings = Settings {
        tray_icon: false,
        hotkey: String::new(),
        ..sheet()
    };
    let app = start_with(encrypted(&["one"]), settings, Arc::default());
    app.view.on_event(Event::OpenedAgain);
    app.comes_to(UnlockPage::Locked);
    app.enter(PASSWORD);
    app.press(Key::Escape);
    assert!(!app.view.is_open());

    app.view.on_event(Event::OpenedAgain);
    app.arrives(Screen::Clips);
    app.lists(&["one"]);
    // It shows the window and never closes it.
    app.view.on_event(Event::OpenedAgain);
    app.wait();
    assert!(app.view.is_open());
}

#[test]
fn no_way_leads_past_the_page_to_a_screen_with_clips() {
    let app = start(encrypted(&["one"]));
    app.opens();
    for screen in [
        Screen::Clips,
        Screen::Groups,
        Screen::Text,
        Screen::Editor,
        Screen::Compare,
        Screen::Qr,
    ] {
        app.view.go(screen, "");
        app.wait();
        assert!(app.shows(UnlockPage::Locked), "{screen:?}");
    }
    app.view.go(Screen::Settings, "");
    app.wait();
    assert_eq!(app.view.shown(), Screen::Settings);
}

#[test]
fn a_pause_during_the_lock_is_not_ended_by_the_menu() {
    let app = start(encrypted(&["one"]));
    app.view.switch_pause();
    app.wait();
    assert!(app.view.is_paused());
}

#[test]
fn the_password_opens_the_history_and_recording_goes_on_from_there() {
    let app = start(encrypted(&["one"]));
    app.copy("copied to unlock it");
    assert_eq!(app.unlock(), ["one"]);
    assert!(!app.view.is_paused());
    app.copy("two");
    app.until("the copy", |app| app.lines() == ["two", "one"]);
}

#[test]
fn a_wrong_password_is_told_and_opens_nothing() {
    let app = start(encrypted(&["one"]));
    app.opens();
    app.enter("another one");
    assert!(app.shows(UnlockPage::Locked) && app.view.is_paused());
    assert_eq!(app.wrong(), app.say("unlock.wrong"));
    // The field is empty again and has the keyboard.
    app.enter(PASSWORD);
    assert_eq!(app.view.shown(), Screen::Clips);
}

#[test]
fn a_wrong_password_is_told_to_whoever_opens_the_window_after_it() {
    let app = start(encrypted(&["one"]));
    app.opens();
    app.type_text("another one");
    app.press(Key::Return);
    app.view.close();
    app.catch_up();
    app.wait();
    app.opens();
    assert_eq!(app.wrong(), app.say("unlock.wrong"));
}

#[test]
fn what_is_copied_while_the_history_is_locked_is_lost_and_the_person_is_told_once() {
    let app = start(encrypted(&["one"]));
    app.unlock();
    app.lock();
    assert!(!app.view.is_open());
    let locked = app.say("screens.locked");
    assert!(last_notice().is_none_or(|said| said == locked));
    let _ = notice::show("nothing");
    let reads = app.fake.reads();
    for text in ["two", "three"] {
        app.copy(text);
        app.wait();
    }
    assert!(last_notice().is_none_or(|said| said == "nothing"));
    assert_eq!(app.fake.reads(), reads);

    app.opens();
    assert!(app.shows(UnlockPage::Locked));
    assert_eq!(app.unlock(), ["one"]);
    app.copy("four");
    app.until("the copy", |app| app.lines() == ["four", "one"]);
}

/// Nobody may have to wait for a lock, or find that it was not there.
#[test]
fn a_history_that_only_this_hoardling_can_open_is_not_locked() {
    let app = start(encrypted(&["one"]));
    app.unlock();
    let mut key = app.dir.path().join(HISTORY).into_os_string();
    key.push(".key");
    std::fs::rename(&key, app.dir.path().join("elsewhere")).unwrap();
    app.view.run("lock-history", false);
    app.until("the page", |app| {
        app.view.is_open() && app.shows(UnlockPage::KeyLost)
    });
    assert!(!app.view.is_paused());

    // Nothing that was copied meanwhile is lost, and it can be locked once the file is back.
    app.copy("two");
    app.catch_up();
    std::fs::rename(app.dir.path().join("elsewhere"), &key).unwrap();
    app.lock();
    assert_eq!(app.unlock(), ["two", "one"]);
}

// What stays as it is.

#[test]
fn nothing_locks_when_the_computer_sleeps() {
    let app = start(encrypted(&["one"]));
    app.unlock();
    app.view.on_woke();
    app.catch_up();
    app.wait();
    assert!(!app.view.is_paused());
    app.copy("two");
    app.lists(&["two", "one"]);
}

#[test]
fn a_pause_of_the_person_outlives_the_lock() {
    let app = start(encrypted(&["one"]));
    app.unlock();
    app.view.pause(true);
    app.lock();
    assert_eq!(app.unlock(), ["one"]);
    app.copy("two");
    app.wait();
    assert!(app.view.is_paused());
    assert_eq!(app.lines(), ["one"]);
}

#[test]
fn a_locked_history_is_not_cleared_at_quitting_nor_after_that() {
    let settings = Settings {
        clear_on_quit: true,
        ..sheet()
    };
    let keep = Arc::default();
    let app = start_with(encrypted(&["one"]), settings, Arc::clone(&keep));
    app.unlock();
    app.lock();
    app.view.quit();
    app.wait();
    let app = restart(app, &keep);
    assert_eq!(app.unlock(), ["one"]);
}

/// Files of the version before are on the computers of other people.
#[test]
fn a_history_of_the_first_version_opens_as_before_and_stays_readable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(HISTORY);
    let history = include_bytes!("../../core/tests/fixtures/first-version.sqlite");
    let log = include_bytes!("../../core/tests/fixtures/first-version-log.bin");
    fs::write(&path, history).unwrap();
    fs::write(dir.path().join(format!("{HISTORY}-wal")), log).unwrap();
    let app = start(dir);
    assert!(!app.view.is_paused());
    assert_eq!(app.fake.tray_lock(), None);
    app.view.on_event(HOTKEY);
    app.until("the clips", |app| app.lines().len() == 18);
    assert_eq!(app.window().get_notice(), "");
    app.copy("new");
    app.until("the copy", |app| app.lines().len() == 19);
    let path = app.history();
    app.view.finish();
    assert!(is_readable(&path) && !path.with_extension("db.key").exists());
}

// Turning it on and off.

/// The copy from before an update holds the same clips as the history.
#[test]
fn encrypting_leaves_no_clip_behind_that_anybody_can_read() {
    let dir = tempfile::tempdir().unwrap();
    let old = Connection::open(dir.path().join(HISTORY)).unwrap();
    old.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; PRAGMA journal_mode = WAL;")
        .unwrap();
    old.execute_batch(include_str!("../../core/tests/fixtures/layout-1.sql"))
        .unwrap();
    drop(old);
    let app = start(dir);
    app.opens();
    app.copy("a word of mine");
    app.until("the copy", |app| app.lines().len() == 4);
    let words = ["the yearly numbers", "a word of mine"];
    let before = words.map(|words| holding(app.dir.path(), words).len());
    assert!(before[0] >= 2 && before[1] >= 1, "{before:?}");

    app.encrypt();
    assert_eq!(app.line(0), app.say("unlock.message.encrypted"));
    app.page(|data| data.invoke_back());
    app.comes_to(UnlockPage::Home);
    app.view.go(Screen::Clips, "");
    app.arrives(Screen::Clips);
    app.copy("and one more of mine");
    app.until("the copy", |app| app.lines().len() == 5);
    app.lock();
    for words in [words[0], words[1], "one more of mine"] {
        let left = holding(app.dir.path(), words);
        assert!(left.is_empty(), "{left:?}");
    }
    assert_eq!(app.unlock().len(), 5);
}

#[test]
fn a_changed_password_is_the_only_one_that_opens_the_history() {
    let app = start(encrypted(&["one"]));
    app.unlock();
    app.pause();
    assert!(app.view.run("change-password", false));
    app.comes_to(UnlockPage::Change);
    app.change_password("another one", ANOTHER);
    app.comes_to(UnlockPage::Change);
    assert_eq!(app.wrong(), app.say("unlock.wrong"));
    app.change_password(PASSWORD, ANOTHER);
    app.comes_to(UnlockPage::Message);
    app.lock();
    app.opens();
    app.enter(PASSWORD);
    assert_eq!(app.wrong(), app.say("unlock.wrong"));
    app.enter(ANOTHER);
    assert_eq!(app.view.shown(), Screen::Clips);
}

#[test]
fn the_encryption_goes_only_with_the_password_and_takes_the_login_along() {
    let keep = Arc::new(Keep::default());
    let app = start_with(encrypted(&["one"]), sheet(), keep.clone());
    app.unlock();
    app.goes_to(UnlockPage::Home);
    app.page(|data| data.invoke_login(true));
    app.comes_to(UnlockPage::Home);
    assert_eq!(keep.kept(), (1, 0));
    app.page(|data| data.invoke_open(UnlockPage::Off));
    app.comes_to(UnlockPage::Off);
    app.page(|data| data.invoke_decrypt("another one".into()));
    app.comes_to(UnlockPage::Off);
    assert_eq!(app.wrong(), app.say("unlock.wrong"));
    assert!(!is_readable(&app.history()));

    app.page(|data| data.invoke_decrypt(PASSWORD.into()));
    app.comes_to(UnlockPage::Message);
    assert_eq!(keep.kept(), (0, 0));
    assert_eq!(app.fake.tray_lock(), None);
    app.page(|data| data.invoke_back());
    app.arrives(Screen::Clips);
    app.copy("two");
    app.lists(&["two", "one"]);
    let app = restart(app, &keep);
    assert!(is_readable(&app.history()) && !app.view.is_paused());
}

// The login and the reader.

#[test]
fn the_login_opens_the_history_at_the_start_and_not_after_the_lock() {
    let keep = Arc::new(Keep::default());
    let app = start_with(encrypted(&["one"]), sheet(), keep.clone());
    app.unlock();
    app.goes_to(UnlockPage::Home);
    app.page(|data| data.invoke_login(true));
    app.comes_to(UnlockPage::Home);
    assert!(app.page(|data| data.get_login_on()));
    app.lock();
    app.opens();
    assert!(app.shows(UnlockPage::Locked));

    let app = restart(app, &keep);
    assert!(!app.view.is_paused());
    app.view.on_event(HOTKEY);
    app.lists(&["one"]);

    // As after a reset of the password of the system.
    keep.login_fails(true);
    let app = restart(app, &keep);
    app.opens();
    assert!(app.shows(UnlockPage::Locked));
    assert_eq!(app.unlock(), ["one"]);
}

#[test]
fn nobody_is_asked_for_a_finger_before_that_is_turned_on_and_the_password_goes_on_after_it() {
    let keep = Arc::new(Keep::default());
    let app = start_with(readable(&["one"]), sheet(), keep.clone());
    app.opens();
    app.encrypt();
    app.lock();
    app.unlock();
    app.goes_to(UnlockPage::Home);
    assert!(!app.page(|data| data.get_presence_on()));
    assert_eq!((keep.asked(), keep.kept()), (0, (0, 0)));

    app.page(|data| data.invoke_presence(true));
    app.until("the reader", |app| app.page(|data| data.get_presence_on()));
    app.comes_to(UnlockPage::Home);
    app.lock();

    // Not now.
    let asked = keep.asked();
    keep.answers(PresenceError::Cancelled);
    app.opens();
    app.until("the question", |_| keep.asked() == asked + 1);
    app.wait();
    assert!(app.shows(UnlockPage::Locked));
    assert_eq!(app.unlock(), ["one"]);

    app.lock();
    app.view.on_event(HOTKEY);
    app.lists(&["one"]);

    // Another finger was added, and the system gives the key to nobody.
    app.lock();
    keep.forget_all();
    let asked = keep.asked();
    app.opens();
    app.until("the question", |_| keep.asked() == asked + 1);
    app.wait();
    assert!(app.shows(UnlockPage::Locked) && app.view.is_paused());
    assert_eq!(app.unlock(), ["one"]);
}

/// The line of the password in the key file, so that only its other lines can open the history.
fn damage_password(history: &Path) {
    let mut file = history.as_os_str().to_owned();
    file.push(".key");
    let whole = fs::read_to_string(&file).unwrap();
    let lines = whole.lines().map(|line| {
        let damage = if line.starts_with("password ") {
            "0"
        } else {
            ""
        };
        format!("{line}{damage}\n")
    });
    fs::write(&file, lines.collect::<String>()).unwrap();
    assert!(lock::check_key_file(history).is_err());
}

impl App {
    /// The person wants to lock the history, and only this Hoardling can open it.
    fn stays_open(&self) {
        self.view.run("lock-history", false);
        self.until("the page", |app| {
            app.view.is_open() && app.shows(UnlockPage::Home) && app.line(0).contains("is damaged")
        });
        self.pause();
        assert!(!self.view.is_paused());
    }

    /// The switches for the login and the reader.
    fn ways(&self) -> (bool, bool) {
        self.view.go(Screen::Clips, "");
        self.arrives(Screen::Clips);
        self.goes_to(UnlockPage::Home);
        self.page(|data| (data.get_login_on(), data.get_presence_on()))
    }

    fn turns_the_reader_on(&self) {
        self.goes_to(UnlockPage::Home);
        self.page(|data| data.invoke_presence(true));
        self.until("the reader", |app| app.page(|data| data.get_presence_on()));
        self.comes_to(UnlockPage::Home);
    }
}

#[test]
fn a_reader_that_was_not_asked_is_no_second_key() {
    let keep = Arc::new(Keep::default());
    let app = start_with(encrypted(&["one"]), sheet(), keep.clone());
    app.unlock();
    app.turns_the_reader_on();

    // Its fingers can have changed since the last time.
    let app = restart(app, &keep);
    keep.answers(PresenceError::Cancelled);
    app.opens();
    app.until("the question", |_| keep.asked() == 3);
    app.wait();
    app.unlock();
    damage_password(&app.history());
    app.stays_open();

    // It gives the key back now, so it can do so again.
    let app = restart(app, &keep);
    app.view.on_event(HOTKEY);
    app.lists(&["one"]);
    app.lock();
    app.view.on_event(HOTKEY);
    app.lists(&["one"]);
}

#[test]
fn a_login_that_gives_nothing_back_is_shown_as_off_and_is_no_second_key() {
    let keep = Arc::new(Keep::default());
    let app = start_with(encrypted(&["one"]), sheet(), keep.clone());
    app.unlock();
    app.goes_to(UnlockPage::Home);
    app.page(|data| data.invoke_login(true));
    app.comes_to(UnlockPage::Home);
    assert_eq!(app.ways(), (true, false));

    keep.login_fails(true);
    let app = restart(app, &keep);
    app.unlock();
    assert_eq!(app.ways(), (false, false));
    damage_password(&app.history());
    app.stays_open();

    keep.login_fails(false);
    assert_eq!(app.ways(), (true, false));
    app.lock();
}

/// It is the second key that lets the history be locked although its password is damaged.
#[test]
fn a_login_opens_a_locked_history_with_a_damaged_password_once_the_person_tries_again() {
    let keep = Arc::new(Keep::default());
    let app = start_with(encrypted(&["one"]), sheet(), keep.clone());
    app.unlock();
    app.goes_to(UnlockPage::Home);
    app.page(|data| data.invoke_login(true));
    app.comes_to(UnlockPage::Home);
    damage_password(&app.history());
    app.lock();

    app.opens();
    app.pause();
    assert!(app.shows(UnlockPage::Locked) && app.view.is_paused());
    app.enter(PASSWORD);
    app.comes_to(UnlockPage::Shut);
    assert!(app.view.is_paused());
    let names_login = app.say("unlock.shut.login-may-open");
    let lines = app.page(|data| data.get_lines());
    assert!(lines.iter().any(|line| line == names_login));

    app.page(|data| data.invoke_again());
    app.lists(&["one"]);
    assert!(!app.view.is_paused());
}

#[test]
fn a_reader_that_is_gone_is_shown_as_off_until_it_gives_the_key_back() {
    let keep = Arc::new(Keep::default());
    let app = start_with(encrypted(&["one"]), sheet(), keep.clone());
    app.unlock();
    app.turns_the_reader_on();
    app.lock();
    keep.forget_all();
    let asked = keep.asked();
    app.opens();
    app.until("the question", |_| keep.asked() == asked + 1);
    app.wait();
    app.unlock();
    assert_eq!(app.ways(), (false, false));

    keep.answers(PresenceError::Cancelled);
    app.page(|data| data.invoke_presence(true));
    app.until("the question", |_| keep.asked() == asked + 2);
    app.wait();
    assert_eq!(app.ways(), (false, false));
    app.turns_the_reader_on();
}

/// The key file of a backup can be from another computer.
#[test]
fn a_restored_key_file_keeps_only_what_opens_the_history_here() {
    let dir = encrypted(&["one"]);
    let history = dir.path().join(HISTORY);
    let key = lock::unlock(&history, PASSWORD).unwrap();
    let keep = Arc::new(Keep::default());
    let lock = LockWork {
        history: history.clone(),
        keeper: keep.clone(),
        tried: Tried::default(),
    };
    let here = Keeper::keep_for_login(&*keep, key.bytes()).unwrap();
    let (there, reader) = (b"of another".as_slice(), b"a reader".as_slice());
    let here = here.as_slice();
    for (login, before, left) in [
        (here, [Some(here), Some(reader)], (true, true)),
        // The login was off, and Windows gives the key back for an old line all the same.
        (here, [None, Some(reader)], (false, true)),
        (there, [Some(here), Some(there)], (false, false)),
        (there, [None, None], (false, false)),
    ] {
        lock::set_login_blob(&history, Some(login)).unwrap();
        lock::set_presence_blob(&history, Some(reader)).unwrap();
        lock.drop_foreign_ways(before.map(|line| line.map(<[u8]>::to_vec)));
        let ways = [lock::login_blob(&history), lock::presence_blob(&history)];
        let [login, reader] = ways.map(|line| line.unwrap().is_some());
        assert_eq!((login, reader), left);
    }
    // Another history here can still need it.
    assert_eq!(keep.kept().0, 1);
    assert!(lock::unlock(&history, PASSWORD).is_ok());
}

/// The login would open it for anybody who sits at the computer.
#[test]
fn the_reader_goes_before_a_login_that_a_crash_has_left() {
    let keep = Arc::new(Keep::default());
    let app = start_with(encrypted(&["one"]), sheet(), keep.clone());
    app.unlock();
    app.goes_to(UnlockPage::Home);
    app.page(|data| data.invoke_presence(true));
    app.until("the reader", |app| app.page(|data| data.get_presence_on()));
    app.comes_to(UnlockPage::Home);
    let path = app.history();
    let key = lock::unlock(&path, PASSWORD).unwrap();
    let line = hoardling::keeper::Keeper::keep_for_login(&*keep, key.bytes()).unwrap();
    app.lock();
    lock::set_login_blob(&path, Some(&line)).unwrap();

    let app = restart(app, &keep);
    assert!(app.view.is_paused());
    assert!(lock::login_blob(&path).unwrap().is_some());
    app.view.on_event(HOTKEY);
    app.lists(&["one"]);
    assert_eq!(lock::login_blob(&path).unwrap(), None);
    assert_eq!(keep.kept(), (0, 1));
}

// Quitting.

#[test]
fn quitting_waits_for_a_change_of_the_encryption_and_says_so() {
    let app = start(readable(&["one"]));
    app.opens();
    app.goes_to(UnlockPage::On);
    let (go, wait) = mpsc::channel::<()>();
    app.view.send(Job::With(Box::new(move |_| {
        let _ = wait.recv_timeout(PATIENCE);
        Box::new(|_| {})
    })));
    app.page(|data| data.invoke_encrypt(PASSWORD.into()));
    let answer = app.answer(Command::Quit).unwrap_err();
    assert!(answer.contains("does not end yet: it changes the encryption"));
    assert!(app.view.is_open() && app.shows(UnlockPage::Running));
    let quits = app.say("unlock.running.quits");
    let lines = app.page(|data| data.get_lines());
    assert!(lines.iter().any(|line| line == quits));

    go.send(()).unwrap();
    app.until("the end", |app| !app.view.is_open());
    app.view.finish();
    assert!(!is_readable(&app.history()));
    assert!(lock::unlock(&app.history(), PASSWORD).is_ok());
}

/// The file with the key is gone, so after the end nobody could open the history again.
#[test]
fn hoardling_asks_before_it_ends_with_the_only_key() {
    let app = start(encrypted(&["one"]));
    app.unlock();
    fs::rename(
        app.dir.path().join(format!("{HISTORY}.key")),
        app.dir.path().join("elsewhere"),
    )
    .unwrap();
    let answer = app.answer(Command::Quit).unwrap_err();
    assert!(answer.contains("does not end yet: it asks something"));
    app.arrives(Screen::Commands);
    // The first answer stays.
    app.press(Key::Return);
    app.comes_to(UnlockPage::KeyLost);
    assert!(!app.view.is_paused());

    app.view.quit();
    app.arrives(Screen::Commands);
    let rows = app.window().global::<Commands>().get_rows();
    assert_eq!(rows.row_count(), 2);
    app.press(Key::DownArrow);
    app.pause();
    app.press(Key::Return);
    app.until("the end", |app| !app.view.is_open());
}

/// An import, an export or a backup has the history on a thread of its own.
#[test]
fn hoardling_asks_before_it_ends_with_the_only_key_also_when_other_work_has_it() {
    let app = start(encrypted(&["one"]));
    app.unlock();
    let has_begun = |app: &App, work: Box<dyn FnOnce() + Send>| {
        let (tell, told) = mpsc::channel();
        app.view.send(Job::Reopen(Box::new(move |vault| {
            tell.send(()).unwrap();
            work();
            (vault, Box::new(|_| {}))
        })));
        told.recv_timeout(PATIENCE).unwrap();
    };
    let until = |wait: mpsc::Receiver<()>| -> Box<dyn FnOnce() + Send> {
        Box::new(move || {
            let _ = wait.recv_timeout(PATIENCE);
        })
    };

    damage_password(&app.history());
    let (go, wait) = mpsc::channel();
    has_begun(&app, until(wait));
    app.view.quit();
    app.pause();
    assert!(app.view.is_open() && app.view.shown() != Screen::Commands);
    go.send(()).unwrap();
    app.arrives(Screen::Commands);
    app.press(Key::Return);
    app.comes_to(UnlockPage::Home);
    assert!(app.line(0).contains("is damaged"));

    // A history that its password opens brings no question.
    app.change_password("", PASSWORD);
    app.comes_to(UnlockPage::Message);
    let (go, wait) = mpsc::channel();
    has_begun(&app, until(wait));
    app.view.quit();
    app.pause();
    go.send(()).unwrap();
    app.until("the end", |app| !app.view.is_open());
}

#[test]
fn hoardling_asks_before_it_ends_if_nobody_can_tell_who_opens_the_history() {
    let app = start(encrypted(&["one"]));
    app.unlock();
    // It never comes back, and nothing says so.
    app.view
        .send(Job::Reopen(Box::new(|_| panic!("on purpose"))));
    app.view.quit();
    app.arrives(Screen::Commands);
}

/// Such as after the file with the settings was lost. The first page still comes then.
#[test]
fn a_password_and_a_question_go_before_the_first_page_that_has_no_answer_yet() {
    let app = start(encrypted(&["one"]));
    app.view.first_start();
    app.view.open();
    app.arrives(Screen::Start);
    app.view.go(Screen::Unlock, "");
    app.comes_to(UnlockPage::Locked);
    app.enter(PASSWORD);
    app.arrives(Screen::Start);

    let key = app.dir.path().join(format!("{HISTORY}.key"));
    fs::rename(key, app.dir.path().join("elsewhere")).unwrap();
    app.view.quit();
    app.arrives(Screen::Commands);
}

// What is closed together with the history.

#[test]
fn the_menu_of_the_icon_locks_the_history_as_long_as_it_is_open() {
    let app = start(encrypted(&["one"]));
    assert_eq!(app.fake.tray_lock(), None);
    app.unlock();
    assert!(app.fake.tray_lock().is_some());
    app.view.on_event(Event::TrayLock);
    app.until("the lock", |app| app.fake.tray_lock().is_none());
    assert!(app.view.is_paused());
    app.opens();
    assert!(app.shows(UnlockPage::Locked));
}

/// Windows takes the focus from a window that hides, and the command list closes it once more then.
#[test]
fn a_lock_from_the_command_list_holds_although_the_window_loses_the_focus() {
    let app = start(encrypted(&["one"]));
    app.unlock();
    app.pause();
    assert!(app.view.run("commands", false));
    app.arrives(Screen::Commands);
    let window = app.window();
    assert!(app.view.run("lock-history", false));
    let gone = WindowEvent::WindowActiveChanged(false);
    window.window().dispatch_event(gone);
    slint::platform::update_timers_and_animations();
    app.until("the lock", |app| app.fake.tray_lock().is_none());
}

#[test]
fn a_lock_from_a_page_holds_although_the_window_is_told_to_close_again() {
    let app = start(encrypted(&["one"]));
    app.unlock();
    // The second time nothing comes in between.
    for closes_again in [true, false] {
        app.view.go(Screen::Settings, "");
        app.arrives(Screen::Settings);
        app.view.on_event(Event::TrayLock);
        if closes_again {
            app.view.close();
        }
        app.until("the lock", |app| app.fake.tray_lock().is_none());
        app.unlock();
    }
}

impl App {
    /// The history comes to nothing until the sender says so or goes.
    fn held_up(&self) -> mpsc::Sender<()> {
        let (go, wait) = mpsc::channel::<()>();
        self.view.send(Job::With(Box::new(move |_| {
            let _ = wait.recv_timeout(PATIENCE);
            Box::new(|_| {})
        })));
        go
    }

    /// Asks for the lock while something else is at work on it.
    fn locks_after(&self, go: mpsc::Sender<()>) {
        let _ = notice::show("nothing");
        self.view.on_event(Event::TrayLock);
        assert!(self.view.is_paused() && !self.view.is_open());
        assert!(self.fake.tray_lock().is_some());
        drop(go);
        self.until("the lock", |app| app.fake.tray_lock().is_none());
        self.catch_up();
        let locked = self.say("screens.locked");
        assert!(last_notice().is_none_or(|said| said == locked));
    }
}

#[test]
fn a_lock_that_comes_during_other_work_on_the_encryption_is_done_after_it() {
    let app = start(encrypted(&["one"]));
    app.unlock();
    // The page asks what stands in the key file.
    let go = app.held_up();
    app.view.go(Screen::Unlock, "");
    app.until("the page", |app| {
        app.view.is_open() && app.shows(UnlockPage::Home)
    });
    app.locks_after(go);

    // Work that fails.
    app.unlock();
    app.goes_to(UnlockPage::Home);
    app.page(|data| data.invoke_open(UnlockPage::Change));
    app.comes_to(UnlockPage::Change);
    let go = app.held_up();
    app.page(|data| data.invoke_change("not this one".into(), ANOTHER.into()));
    app.locks_after(go);
    assert_eq!(app.unlock(), ["one"]);
}

/// What is copied in that moment cannot get into the history any more.
#[test]
fn nothing_ends_the_pause_while_the_history_is_being_locked() {
    let app = start(encrypted(&["one"]));
    app.unlock();
    let go = app.held_up();
    app.view.on_event(Event::TrayLock);
    let reads = app.fake.reads();
    app.view.on_event(Event::TrayPause);
    app.wait();
    assert_eq!(app.answer(Command::Resume), Err(LOCKED.into()));
    app.copy("two");
    app.wait();
    assert!(app.view.is_paused());
    assert_eq!(app.fake.reads(), reads);
    drop(go);
    app.until("the lock", |app| app.fake.tray_lock().is_none());
    app.opens();
    let lang = app.view.lang();
    let why = Problem::NoHistory;
    let said = format!("{} {}", why.sentence(&lang), why.todo(&lang));
    assert_eq!(app.window().get_notice(), said);
    assert_eq!(app.unlock(), ["one"]);
    app.copy("three");
    app.lists(&["three", "one"]);
}

#[test]
fn a_pause_that_ends_during_a_lock_that_fails_is_over_and_what_was_copied_in_it_stays_out() {
    let app = start(encrypted(&["one"]));
    app.unlock();
    app.view.pause(true);
    app.copy("secret");
    let key = app.dir.path().join(format!("{HISTORY}.key"));
    fs::rename(key, app.dir.path().join("elsewhere")).unwrap();
    let go = app.held_up();
    app.view.on_event(Event::TrayLock);
    app.view.on_event(Event::TrayPause);
    app.wait();
    assert!(app.view.is_paused());
    drop(go);
    app.comes_to(UnlockPage::KeyLost);
    assert!(!app.view.is_paused());
    app.copy("two");
    app.view.go(Screen::Clips, "");
    app.lists(&["two", "one"]);
}

/// The person has asked for both, and there is nothing to lock after the first.
#[test]
fn a_lock_that_comes_while_the_encryption_is_turned_off_leaves_the_history_open() {
    let app = start(encrypted(&["one"]));
    app.unlock();
    app.goes_to(UnlockPage::Home);
    app.page(|data| data.invoke_open(UnlockPage::Off));
    app.comes_to(UnlockPage::Off);
    let go = app.held_up();
    app.page(|data| data.invoke_decrypt(PASSWORD.into()));
    let _ = notice::show("nothing");
    app.view.on_event(Event::TrayLock);
    assert!(app.view.is_paused());
    drop(go);
    app.comes_to(UnlockPage::Message);
    assert!(!app.view.is_paused() && is_readable(&app.history()));
    assert!(last_notice().is_none_or(|said| said == "nothing"));
}

#[test]
fn the_command_line_tells_a_locked_history_from_a_clip_that_is_not_there() {
    let app = start(encrypted(&["one"]));
    let code = |command: Command| {
        let (mut said, mut why) = (Vec::new(), Vec::new());
        let code = cli_output::report(app.answer(command), false, &mut said, &mut why);
        assert!(said.is_empty());
        (code, String::from_utf8(why).unwrap())
    };
    let id = ClipId(1);
    app.unlock();
    app.lock();
    for command in [
        Command::List,
        Command::Search("one".into()),
        Command::Copy(id),
        Command::Paste(id),
        Command::Print(id),
        Command::Add("two".into()),
        Command::Resume,
    ] {
        let (code, why) = code(command);
        assert_eq!(code, 3, "{why}");
        assert!(why.contains(LOCKED), "{why}");
    }
    assert!(app.fake.written().is_empty() && app.view.is_paused());

    app.unlock();
    let (code, why) = code(Command::Copy(ClipId(99)));
    assert_eq!(code, 1, "{why}");
}

#[test]
fn a_regular_backup_waits_for_the_password_and_is_encrypted_with_its_key_beside_it() {
    let folder = tempfile::tempdir().unwrap();
    let settings = Settings {
        scheduled_backup: ScheduledBackup {
            every: Every::Week,
            folder: folder.path().to_str().unwrap().into(),
            keep: 5,
        },
        ..sheet()
    };
    let app = start_with(encrypted(&["a word of mine"]), settings, Arc::default());
    let files = || {
        let files = fs::read_dir(folder.path()).unwrap().flatten();
        let mut files: Vec<PathBuf> = files.map(|file| file.path()).collect();
        files.sort();
        files
    };
    app.opens();
    // Where a sentence about the closed history would be seen.
    app.view.go(Screen::Settings, "");
    app.arrives(Screen::Settings);
    let said = app.window().get_notice();
    for _ in 0..3 {
        backups::look(&app.view);
        app.wait();
    }
    assert!(files().is_empty());
    assert_eq!(app.view.backups.state.borrow().trouble, None);
    assert_eq!(app.window().get_notice(), said);

    app.view.go(Screen::Unlock, "");
    app.comes_to(UnlockPage::Locked);
    app.unlock();
    app.until("the backup", |app| {
        backups::look(&app.view);
        app.view.backups.state.borrow().last.flatten().is_some()
    });
    let files = files();
    assert_eq!(files.len(), 2, "{files:?}");
    let key = format!("{}.key", files[0].display());
    assert_eq!(files[1].to_str().unwrap(), key);
    assert!(holding(folder.path(), "a word of mine").is_empty());
    let key = lock::unlock(&files[0], PASSWORD).unwrap();
    let store = Store::open_with(&files[0], &key).unwrap().store;
    assert_eq!(store.clips().unwrap(), 1);
}

#[test]
fn no_script_runs_on_a_copy_while_the_history_is_locked() {
    let dir = encrypted(&["one"]);
    fs::create_dir(dir.path().join("scripts")).unwrap();
    let script = "// use: copy\nclip.text += \" seen\";\n";
    fs::write(dir.path().join("scripts/mark.rhai"), script).unwrap();
    say_yes(dir.path());
    let settings = Settings {
        scripts: true,
        ..sheet()
    };
    let app = start_with(dir, settings, Arc::default());
    app.unlock();
    app.copy("two");
    app.lists(&["two seen", "one"]);
    app.lock();
    let reads = app.fake.reads();
    app.copy("three");
    app.wait();
    assert_eq!(app.fake.reads(), reads);
    assert_eq!(app.unlock(), ["two seen", "one"]);
}

/// Its text goes to the program only 1.5 seconds after the copy, so the lock comes while it runs.
#[cfg(unix)]
#[test]
fn a_program_that_a_script_runs_ends_with_the_lock_and_its_answer_is_not_saved() {
    let dir = encrypted(&["one"]);
    fs::create_dir(dir.path().join("scripts")).unwrap();
    let script = "// use: copy\nclip.text = run(\"slow\", clip.text);\n";
    fs::write(dir.path().join("scripts/ask.rhai"), script).unwrap();
    say_yes(dir.path());
    let [started, ended] = ["started", "ended"].map(|name| dir.path().join(name));
    let steps = "touch \"$0\"; sleep 3; touch \"$1\"; echo answer";
    let mut args = vec!["-c".to_string(), steps.into()];
    args.extend([&started, &ended].map(|path| path.to_string_lossy().into_owned()));
    let settings = Settings {
        scripts: true,
        outside_programs: true,
        programs: vec![hoardling::settings::Program {
            name: "slow".into(),
            path: "/bin/sh".into(),
            args,
        }],
        ..sheet()
    };
    let app = start_with(dir, settings, Arc::default());
    app.unlock();
    app.copy("two");
    app.until("the program", |_| started.exists());
    app.lock();
    let end = Instant::now() + Duration::from_secs(4);
    app.until("some time", |_| Instant::now() > end);
    assert!(!ended.exists());
    assert_eq!(app.unlock(), ["two", "one"]);
}

/// The history is still open while the window is put away.
#[test]
fn a_copy_right_after_the_person_locks_is_not_read() {
    let app = start(encrypted(&["one"]));
    app.unlock();
    let reads = app.fake.reads();
    assert!(app.view.run("lock-history", false));
    app.copy("a word of mine");
    app.until("the lock", |app| app.fake.tray_lock().is_none());
    app.wait();
    assert_eq!(app.fake.reads(), reads);
}

/// A program can mark its copy up to half a second after it. The mark is there before the history is
/// closed, so the listener could not have missed it.
#[test]
fn a_copy_that_is_marked_private_right_after_the_person_locks_is_gone_after_unlocking() {
    type Way = fn(&App);
    let ways: [Way; 3] = [
        |app| assert!(app.view.run("lock-history", false)),
        |app| app.view.on_event(Event::TrayLock),
        // Its hotkey was pressed.
        |app| {
            let mut keys = app.fake.hotkeys().into_iter();
            let (id, _) = keys.rfind(|(_, keys)| keys == "Ctrl+Alt+F4").unwrap();
            app.view.on_event(Event::Hotkey(id));
        },
    ];
    let mut settings = sheet();
    settings.command_hotkeys = vec![CommandHotkey {
        command: "lock-history".into(),
        keys: "Ctrl+Alt+F4".into(),
    }];
    let app = start_with(encrypted(&["one"]), settings, Arc::default());
    app.unlock();
    for lock in ways {
        assert!((0..10).any(|number| {
            let start = Instant::now();
            let secret = app.copy_secret(number);
            lock(&app);
            app.fake.mark_private(vec![source("notepad.exe")]);
            app.view.on_event(Event::ClipboardChanged);
            let in_time = start.elapsed() < Duration::from_millis(250);
            app.until("the lock", |app| app.fake.tray_lock().is_none());
            app.catch_up();
            let clips = app.unlock();
            assert!(!in_time || !clips.contains(&secret), "{clips:?}");
            in_time
        }));
    }
}

#[test]
fn a_cleaned_text_does_not_reach_the_clipboard_after_the_lock() {
    let settings = Settings {
        clean_links: true,
        clean_clipboard: true,
        ..sheet()
    };
    let app = start_with(encrypted(&[]), settings, Arc::default());
    app.unlock();
    app.copy("https://example.com/?utm_source=mail&id=7");
    app.lists(&["https://example.com/?id=7"]);
    app.lock();
    // On a slow computer it was there before the lock.
    let written = app.fake.written();
    // Also not when the recording goes on, although the copy is still there.
    app.unlock();
    let end = Instant::now() + Duration::from_secs(2);
    app.until("some time", |_| Instant::now() > end);
    assert!(app.fake.written() == written);
}

#[test]
fn a_picture_is_not_read_any_further_once_the_history_is_locked() {
    let dir = readable(&["one"]);
    let path = dir.path().join(HISTORY);
    let mut store = Store::open(&path).unwrap().store;
    let picture = Capture {
        formats: vec![Format {
            name: "image/png".into(),
            data: b"\x89PNG\r\n\x1a\n not a real one".to_vec(),
        }],
        source_app: None,
        at: 1_798_209_005_250,
        origin: Origin::default(),
    };
    store.add(&picture).unwrap();
    drop(store);
    lock::encrypt(&path, PASSWORD).unwrap();
    let app = start(dir);
    assert_eq!(app.unlock().len(), 2);
    app.select(0);
    let (tell, text) = mpsc::channel::<&str>();
    let (say, cancelled) = mpsc::channel();
    let (began, begins) = mpsc::channel();
    app.view
        .read_picture(&app.view.marked(), move |_, cancel: &AtomicBool| {
            began.send(()).unwrap();
            let text = text.recv_timeout(PATIENCE).unwrap_or_default();
            let _ = say.send(cancel.load(Ordering::Relaxed));
            Ok(text.to_string())
        });
    app.until("the reading", |_| begins.try_recv().is_ok());
    app.lock();
    tell.send("words in the picture").unwrap();
    assert!(cancelled.recv_timeout(PATIENCE).unwrap());
    app.wait();
    assert!(!last_notice().is_some_and(|said| said.contains("picture")));
    assert_eq!(app.unlock().len(), 2);
}

#[test]
fn neither_the_system_nor_the_page_shows_a_clip_once_the_history_is_locked() {
    let app = start(encrypted(&["a word of mine"]));
    app.unlock();
    app.copy("another word of mine");
    app.lists(&["another word of mine", "a word of mine"]);
    app.select(0);
    app.lock();
    let mut shown = app.fake.tray_words();
    shown.extend(last_notice());
    app.opens();
    let window = app.window();
    shown.extend([window.get_notice(), window.get_preview().text].map(String::from));
    shown.extend(app.page(|data| {
        data.get_lines()
            .iter()
            .map(String::from)
            .collect::<Vec<_>>()
    }));
    assert!(!shown.join("\n").contains("mine"), "{shown:?}");
    assert!(app.lines().is_empty());
}

/// Both screens work without a history, too.
#[test]
fn the_keys_and_the_footer_forget_the_clips_once_the_history_is_locked() {
    let dir = readable(&["one", "two"]);
    let path = dir.path().join(HISTORY);
    let mut store = Store::open(&path).unwrap().store;
    let clip = HotkeyTarget::Clip(ClipId(1));
    store.set_title(ClipId(1), Some("a title of mine")).unwrap();
    store.set_hotkey(clip, Some("Ctrl+Alt+K")).unwrap();
    drop(store);
    lock::encrypt(&path, PASSWORD).unwrap();
    let app = start(dir);
    app.unlock();
    let names_it = |app: &App| {
        let rows = app.window().global::<KeyList>().get_rows();
        rows.iter().any(|row| row.help.label.contains("of mine"))
    };
    app.view.go(Screen::Keys, "");
    app.arrives(Screen::Keys);
    app.until("the title", names_it);
    app.view.go(Screen::Clips, "");
    app.arrives(Screen::Clips);
    app.until("the clips", |app| app.lines().len() == 2);
    app.select(0);
    assert!(app.view.run_on("delete", &app.view.marked()));
    app.until("the offer to undo it", |app| {
        !app.window().get_notice().is_empty()
    });

    app.lock();
    app.opens();
    assert_eq!(app.window().get_notice(), "");
    app.view.go(Screen::Keys, "");
    app.arrives(Screen::Keys);
    assert!(!names_it(&app));
}

// The editor.

impl App {
    fn edit(&self, command: &str) {
        let here = Here {
            clips: self.view.marked().clips,
            ..Here::default()
        };
        assert!(self.view.run_on(command, &here));
        self.arrives(Screen::Editor);
    }

    fn edited(&self) -> String {
        let window = self.window();
        let part = window.global::<Editor>();
        part.invoke_act(EditorAct::Show, 1000).text.into()
    }
}

#[test]
fn what_was_typed_before_the_lock_is_there_after_it() {
    let app = start(encrypted(&["one"]));
    app.unlock();
    app.select(0);
    app.edit("edit");
    app.type_text("not ");
    app.lock();
    assert_eq!(app.unlock(), ["not one"]);
}

/// It is only in memory, and the page of the lock does not show it.
#[test]
fn a_draft_that_cannot_be_saved_waits_until_the_history_is_open_again() {
    let settings = Settings {
        max_clip_mb: 1,
        ..sheet()
    };
    let app = start_with(encrypted(&["one"]), settings, Arc::default());
    app.unlock();
    app.select(0);
    app.edit("edit");
    let long = "word ".repeat((1 << 20) / 5);
    app.fake.copy(capture(&long), vec![source("notepad.exe")]);
    let window = app.window();
    let ctrl = slint::SharedString::from(Key::Control);
    window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: ctrl.clone() });
    app.press('v');
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text: ctrl });
    app.until("the paste", |app| app.edited().len() > 100);
    app.type_text("more ");
    app.lock();
    app.opens();
    assert!(app.shows(UnlockPage::Locked) && app.lines().is_empty());
    assert_eq!(app.unlock(), ["one"]);
    app.select(0);
    app.edit("edit");
    assert!(app.edited().contains("word word"));
}

/// The clip is open in a program that has saved "outside" in its file. That program is in the folder.
#[cfg(unix)]
fn edited_outside() -> (App, TempDir) {
    use std::os::unix::fs::PermissionsExt;
    let programs = tempfile::tempdir().unwrap();
    let pencil = programs.path().join("pencil");
    fs::write(
        &pencil,
        "#!/bin/sh\nprintf outside > \"$1\"\nexec sleep 5\n",
    )
    .unwrap();
    fs::set_permissions(&pencil, PermissionsExt::from_mode(0o700)).unwrap();
    let mut settings = sheet();
    settings.outside_editor.text = Some(pencil.to_str().unwrap().into());
    let app = start_with(encrypted(&["one"]), settings, Arc::default());
    app.unlock();
    app.select(0);
    app.edit("edit-outside");
    app.until("the file", |app| {
        holding(app.dir.path(), "outside").len() == 1
    });
    (app, programs)
}

/// The file is looked at once a second, and what it holds counts once two looks have found the same.
#[cfg(unix)]
#[test]
fn what_another_program_has_saved_between_two_looks_is_taken_over_at_the_lock() {
    let (app, _programs) = edited_outside();
    mock_elapsed_time(Duration::from_secs(1));
    app.catch_up();
    assert_ne!(app.edited(), "outside");
    std::thread::sleep(Duration::from_millis(600));
    app.lock();
    assert!(holding(app.dir.path(), "outside").is_empty());
    assert_eq!(app.unlock(), ["outside"]);
}

#[cfg(unix)]
#[test]
fn a_clip_that_is_open_in_another_program_is_taken_over_and_its_file_goes() {
    let (app, _programs) = edited_outside();
    app.until("the change", |app| {
        mock_elapsed_time(Duration::from_millis(100));
        app.edited() == "outside"
    });
    app.lock();
    assert!(holding(app.dir.path(), "outside").is_empty());
    let told = app.say("external.at-lock");
    assert!(last_notice().is_none_or(|said| said.contains(&told)));
    assert_eq!(app.unlock(), ["outside"]);
}

// The copy buffers, which are in the history.

/// An app can answer the keys for copying late, and then it is the person who has copied.
#[test]
fn a_buffer_that_waits_for_its_text_is_forgotten_when_the_history_locks() {
    let app = start(encrypted(&["one"]));
    app.unlock();
    app.copy("two");
    app.lists(&["two", "one"]);
    app.view.close();
    app.fake.set_app(hoardling_core::App {
        program: Some("notepad.exe".into()),
        path: Some("notepad.exe".into()),
    });
    assert!(app.view.run_on("buffer-copy:1", &Here::default()));
    app.until("the keys", |app| !app.fake.sent().is_empty());
    app.lock();
    app.wait();
    let late = Source {
        path: Some("notepad.exe".into()),
        ..source("notepad.exe")
    };
    app.fake.copy(capture("a word of mine"), vec![late]);
    app.view.on_event(Event::ClipboardChanged);
    app.wait();
    let there = app.fake.clipboard().text(1000).unwrap();
    assert!(there.is_some_and(|there| there == "a word of mine"));

    assert_eq!(app.unlock(), ["two", "one"]);
    let (tell, told) = mpsc::channel();
    app.view.send(Job::With(Box::new(move |store| {
        let _ = tell.send(store.buffer(1).unwrap().len());
        Box::new(|_| {})
    })));
    assert_eq!(told.recv_timeout(PATIENCE), Ok(0));
}

#[test]
fn the_keys_of_the_buffers_do_nothing_while_the_history_is_locked() {
    let app = start(encrypted(&["one"]));
    let selected = capture("a word of mine");
    app.fake.select(selected, vec![source("notepad.exe")]);
    for id in ["buffer-copy:1", "buffer-paste:1"] {
        let _ = notice::show("nothing");
        assert!(app.view.run_on(id, &Here::default()));
        app.wait();
        assert!(app.fake.sent().is_empty(), "{id}");
        let locked = app.say("screens.locked");
        assert!(last_notice().is_none_or(|said| said == locked), "{id}");
    }
}

// The files of pictures that were pasted as a path. Any program can read them.

/// A data folder with an encrypted history that holds these pictures.
fn painted(pictures: &[&str]) -> TempDir {
    let dir = readable(&[]);
    let history = dir.path().join(HISTORY);
    let mut store = Store::open(&history).unwrap().store;
    for png in pictures {
        let picture = Capture {
            formats: vec![format("image/png", png)],
            ..capture("")
        };
        store.add(&picture).unwrap();
    }
    drop(store);
    lock::encrypt(&history, PASSWORD).unwrap();
    dir
}

impl App {
    /// The file whose path is pasted in place of this picture.
    fn picture_file(&self, png: &str) -> io::Result<PathBuf> {
        let (to, made) = mpsc::channel();
        self.view.send(Job::PictureFile {
            png: png.into(),
            dragged: false,
            to,
        });
        made.recv_timeout(PATIENCE).unwrap()
    }
}

#[test]
fn the_files_of_pictures_go_when_the_history_locks_and_when_hoardling_ends() {
    let app = start(painted(&["ours", "theirs", "late"]));
    app.unlock();
    let [ours, theirs] = ["ours", "theirs"].map(|png| app.picture_file(png).unwrap());
    fs::write(&theirs, "an hour of drawing").unwrap();
    let files = || fs::read_dir(theirs.parent().unwrap()).unwrap().count();
    app.lock();
    assert!(!ours.exists());
    assert!(theirs.exists(), "somebody has changed it");
    // As from a paste that had its picture before the lock.
    assert!(app.picture_file("late").is_err());
    assert_eq!(files(), 1);

    app.unlock();
    app.picture_file("ours").unwrap();
    assert_eq!(files(), 2);
    app.view.finish();
    assert_eq!(files(), 1);
    assert!(theirs.exists());
}

#[test]
fn a_start_with_a_locked_history_removes_the_files_of_pictures_that_a_crash_has_left() {
    let dir = painted(&["one"]);
    let mut files = PictureFiles::new(dir.path().join("pasted"));
    let left = files.write("one".into(), SystemTime::now()).unwrap();
    let app = start(dir);
    app.until("the file is gone", |_| !left.exists());
    assert!(app.view.is_paused());
}

// Files with another password.

impl App {
    fn transfer<T>(&self, ask: impl FnOnce(Transfer<'_>) -> T) -> T {
        ask(self.window().global::<Transfer>())
    }

    fn transfers(&self, page: TransferPage) {
        self.arrives(Screen::Transfer);
        self.until(&format!("{page:?}"), |app| {
            let now = app.transfer(|data| data.get_page());
            // It says why the work has ended.
            assert!(
                now == page || now != TransferPage::Message,
                "{}",
                app.said()
            );
            now == page
        });
    }

    fn said(&self) -> String {
        let lines = self.transfer(|data| data.get_lines());
        lines.iter().collect::<Vec<_>>().join(" ")
    }

    /// What the page of the transfer says at the end.
    fn outcome(&self) -> String {
        self.transfers(TransferPage::Message);
        self.said()
    }

    /// Picks this backup and gets to the question about it.
    fn asks_to_restore(&self, backup: PathBuf) {
        self.transfer(|data| data.invoke_open(TransferAction::Restore));
        self.transfers(TransferPage::Restore);
        self.until("the folder was looked at", |app| {
            app.transfer(|data| data.get_why()) != app.say("transfer.screen.looking")
        });
        self.fake.choose(Some(backup));
        self.transfer(|data| data.invoke_other_file());
        self.transfers(TransferPage::Confirm);
    }

    /// "Back up now" into this file. Gives what the page says after it.
    fn backs_up(&self, to: &Path) -> String {
        self.view.go(Screen::Transfer, "");
        self.transfers(TransferPage::Home);
        self.fake.choose(Some(to.into()));
        self.transfer(|data| data.invoke_open(TransferAction::BackupNow));
        self.outcome()
    }

    /// Goes from "Restore a backup" to the end of it, with this file and its password.
    fn restores(&self, backup: &Path, password: &str) -> String {
        self.view.go(Screen::Transfer, "");
        self.transfers(TransferPage::Home);
        self.asks_to_restore(backup.into());
        let asked = self.transfer(|data| data.get_asked());
        self.transfer(|data| data.invoke_restore(asked, "".into()));
        self.gives(password);
        self.outcome()
    }

    /// Answers the page that asks for the password of a file, first with a wrong one.
    fn gives(&self, password: &str) {
        self.comes_to(UnlockPage::Off);
        self.page(|data| data.invoke_decrypt("not this one".into()));
        self.comes_to(UnlockPage::Off);
        assert_eq!(self.wrong(), self.say("unlock.wrong"));
        self.page(|data| data.invoke_decrypt(password.into()));
    }
}

/// The whole way of somebody who is left with the two files of the backup and the password.
#[test]
fn an_encrypted_backup_brings_the_clips_back_after_the_folder_is_lost() {
    let stick = tempfile::tempdir().unwrap();
    let backup = stick.path().join("mine.db");
    let old_computer = Arc::new(Keep::default());
    let app = start_with(readable(&["one", "two"]), sheet(), old_computer.clone());
    app.opens();
    app.encrypt();
    app.lock();
    app.unlock();
    app.turns_the_reader_on();
    let said = app.backs_up(&backup);
    assert!(said.starts_with("The backup was made."), "{said}");
    assert!(said.contains("mine.db.key"), "{said}");
    assert!(!is_readable(&backup));
    let lost = app.dir.path().to_path_buf();
    app.view.finish();
    drop(app);
    assert!(!lost.exists());

    for keep in [old_computer, Arc::default()] {
        let app = start_with(tempfile::tempdir().unwrap(), sheet(), keep.clone());
        app.view.first_start();
        app.view.open();
        app.arrives(Screen::Start);
        app.press(Key::Return);
        app.press(Key::Return);
        app.arrives(Screen::Clips);
        app.copy("made here");
        app.catch_up();
        let said = app.restores(&backup, PASSWORD);
        assert!(said.starts_with("The history was restored."), "{said}");
        assert!(!is_readable(&app.history()));

        let app = restart(app, &keep);
        app.opens();
        assert!(app.shows(UnlockPage::Locked));
        assert_eq!(app.unlock(), ["two", "one"]);
        app.copy("three");
        app.lists(&["three", "two", "one"]);
        assert_eq!(app.ways(), (false, false));
    }
}

impl App {
    /// The history that the last restore has put beside the new one.
    fn kept(&self) -> Option<PathBuf> {
        let files = fs::read_dir(self.dir.path()).unwrap().flatten();
        let is_kept = |path: &PathBuf| {
            let name = path.file_name().unwrap().to_string_lossy();
            let time = name.split_once(".kept-").map(|(_, time)| time);
            time.is_some_and(|time| time.bytes().all(|b| b.is_ascii_digit()))
        };
        files.map(|file| file.path()).find(is_kept)
    }
}

/// Whoever has forgotten the new password still opens the old history with the finger.
#[test]
fn a_restore_leaves_the_reader_to_the_history_that_was_kept() {
    let folder = tempfile::tempdir().unwrap();
    let backup = folder.path().join("mine.db");
    let app = start(encrypted(&["old"]));
    app.unlock();
    app.turns_the_reader_on();
    app.backs_up(&backup);
    // Such as after one more finger was added.
    app.goes_to(UnlockPage::Home);
    app.page(|data| data.invoke_presence(false));
    app.until("no reader", |app| !app.page(|data| data.get_presence_on()));
    app.turns_the_reader_on();
    let line = lock::presence_blob(&app.history()).unwrap();
    assert!(line.is_some());

    let said = app.restores(&backup, PASSWORD);
    assert!(said.starts_with("The history was restored."), "{said}");
    assert_eq!(lock::presence_blob(&app.history()).unwrap(), None);
    assert_eq!(lock::presence_blob(&app.kept().unwrap()).unwrap(), line);
}

/// On Windows the login still knows a line that Hoardling has given up, see `forget` in guard.rs.
#[test]
fn a_restore_does_not_turn_the_login_on_again() {
    let other = encrypted(&["other"]);
    let backup = other.path().join(HISTORY);
    let keep = Arc::new(Keep::default());
    let key = lock::unlock(&backup, PASSWORD).unwrap();
    let line = Keeper::keep_for_login(&*keep, key.bytes()).unwrap();
    lock::set_login_blob(&backup, Some(&line)).unwrap();
    let app = start_with(encrypted(&["mine"]), sheet(), keep.clone());
    app.unlock();

    let said = app.restores(&backup, PASSWORD);
    assert!(said.starts_with("The history was restored."), "{said}");
    assert_eq!(app.ways(), (false, false));
    let app = restart(app, &keep);
    app.opens();
    assert!(app.shows(UnlockPage::Locked));
}

#[test]
fn a_restore_asks_before_it_gives_up_the_only_key() {
    let other = encrypted(&["other"]);
    let backup = other.path().join(HISTORY);
    let app = start(encrypted(&["mine"]));
    app.unlock();
    damage_password(&app.history());
    let is_asked = |app: &App| {
        app.view.go(Screen::Transfer, "");
        app.transfers(TransferPage::Home);
        app.asks_to_restore(backup.clone());
        let asked = app.transfer(|data| data.get_asked());
        app.transfer(|data| data.invoke_restore(asked, "".into()));
        app.gives(PASSWORD);
        app.transfers(TransferPage::Ask);
        assert_eq!(app.said(), app.say("transfer.screen.lose-key"));
    };

    is_asked(&app);
    app.transfer(|data| data.invoke_no());
    app.comes_to(UnlockPage::Home);
    assert!(app.line(0).contains("is damaged"));
    assert_eq!(app.kept(), None);
    assert!(!app.view.is_paused());
    app.view.go(Screen::Clips, "");
    app.lists(&["mine"]);

    is_asked(&app);
    app.transfer(|data| data.invoke_yes());
    let said = app.outcome();
    assert!(said.starts_with("The history was restored."), "{said}");
    assert!(app.kept().is_some());
    app.view.go(Screen::Clips, "");
    app.lists(&["other"]);
}

/// They close the history, and another program can hold its file then for longer than they wait.
#[test]
fn an_export_and_an_import_ask_before_they_risk_the_only_key() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("clips.hoard");
    let app = start(encrypted(&["mine"]));
    app.unlock();
    damage_password(&app.history());
    let is_asked = |app: &App| {
        app.transfers(TransferPage::Ask);
        assert_eq!(app.said(), app.say("transfer.screen.risk-key"));
    };
    let export = |app: &App| {
        app.view.go(Screen::Transfer, "");
        app.transfers(TransferPage::Home);
        app.fake.choose(Some(file.clone()));
        app.transfer(|data| data.invoke_open(TransferAction::ExportFile));
        app.transfers(TransferPage::Export);
        app.transfer(|data| data.invoke_write());
        is_asked(app);
    };

    export(&app);
    app.transfer(|data| data.invoke_no());
    app.comes_to(UnlockPage::Home);
    assert!(app.line(0).contains("is damaged"));
    assert!(!file.exists() && !app.view.is_paused());

    export(&app);
    app.transfer(|data| data.invoke_yes());
    app.outcome();
    assert!(file.exists());

    app.transfer(|data| data.invoke_back());
    app.transfers(TransferPage::Home);
    app.transfer(|data| data.invoke_open(TransferAction::ImportFile));
    app.transfers(TransferPage::Ask);
    app.transfer(|data| data.invoke_yes());
    is_asked(&app);
    app.transfer(|data| data.invoke_yes());
    app.outcome();
    app.view.go(Screen::Clips, "");
    app.lists(&["mine"]);
}

/// The lock has left the page for that. The history stays open for its only key.
#[test]
fn a_restore_that_cannot_ask_any_more_is_not_done_and_says_so() {
    let theirs = encrypted(&["of the backup"]);
    let app = start(encrypted(&["mine"]));
    app.unlock();
    damage_password(&app.history());
    app.view.go(Screen::Transfer, "");
    app.transfers(TransferPage::Home);
    app.asks_to_restore(theirs.path().join(HISTORY));
    let go = app.held_up();
    let asked = app.transfer(|data| data.get_asked());
    app.transfer(|data| data.invoke_restore(asked, "".into()));
    app.gives(PASSWORD);
    app.arrives(Screen::Transfer);
    app.until("the restore", |app| {
        app.transfer(|data| data.get_restoring())
    });
    app.view.on_event(Event::TrayLock);
    app.wait();
    drop(go);
    app.comes_to(UnlockPage::Home);
    assert!(app.line(0).contains("is damaged"));
    let why = ["lose-key", "restore-cancelled"];
    let why = why.map(|key| app.say(&format!("transfer.screen.{key}")));
    app.until("the reason", |app| {
        app.window().get_notice().as_str() == why.join(" ")
    });
    app.view.go(Screen::Clips, "");
    app.lists(&["mine"]);
    assert_eq!(app.kept(), None);
}

#[test]
fn no_backup_is_made_that_no_password_would_open() {
    let folder = tempfile::tempdir().unwrap();
    let backup = folder.path().join("mine.db");
    let app = start(encrypted(&["one"]));
    app.unlock();
    damage_password(&app.history());
    assert_eq!(app.backs_up(&backup), app.say("transfer.fail.no-password"));
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);

    app.goes_to(UnlockPage::Home);
    app.change_password("", PASSWORD);
    app.comes_to(UnlockPage::Message);
    app.backs_up(&backup);
    assert!(lock::unlock(&backup, PASSWORD).is_ok());
}

/// Somebody has forgotten a new password and still knows the one of an earlier backup.
#[test]
fn an_encrypted_backup_is_restored_while_the_history_is_locked() {
    let folder = tempfile::tempdir().unwrap();
    let backup = folder.path().join("mine.db");
    let app = start(encrypted(&["old"]));
    app.unlock();
    app.backs_up(&backup);
    app.goes_to(UnlockPage::Home);
    app.change_password(PASSWORD, ANOTHER);
    app.comes_to(UnlockPage::Message);
    app.lock();

    app.opens();
    assert!(app.shows(UnlockPage::Locked));
    let said = app.restores(&backup, PASSWORD);
    assert!(said.starts_with("The history was restored."), "{said}");
    app.view.go(Screen::Clips, "");
    app.lists(&["old"]);
    app.lock();
    assert_eq!(app.unlock(), ["old"]);
}

#[test]
fn after_a_restore_the_password_of_the_backup_opens_the_history() {
    let folder = tempfile::tempdir().unwrap();
    let backup = folder.path().join("mine.db");
    let app = start(encrypted(&["old"]));
    app.unlock();
    app.backs_up(&backup);
    assert!(!is_readable(&backup) && folder.path().join("mine.db.key").exists());
    app.goes_to(UnlockPage::Home);
    app.change_password(PASSWORD, ANOTHER);
    app.comes_to(UnlockPage::Message);
    app.copy("new");
    app.catch_up();

    let said = app.restores(&backup, PASSWORD);
    assert!(said.starts_with("The history was restored."), "{said}");
    assert!(said.contains(&app.say("transfer.screen.restored-password")));

    app.lock();
    app.opens();
    app.enter(ANOTHER);
    assert_eq!(app.wrong(), app.say("unlock.wrong"));
    assert_eq!(app.unlock(), ["old"]);
}

#[test]
fn a_regular_backup_is_chosen_from_the_list_and_opened_with_its_password() {
    let folder = tempfile::tempdir().unwrap();
    let name = |seconds| {
        let name = format!("hoardling-backup-abc-000001-{seconds}.db");
        folder.path().join(name)
    };
    let back_up = |store: &Store, of: &Path, seconds| {
        store.backup(&name(seconds)).unwrap();
        let key_of = |history: &Path| history.with_extension("db.key");
        fs::copy(key_of(&of.join(HISTORY)), key_of(&name(seconds))).unwrap();
    };
    let settings = Settings {
        scheduled_backup: ScheduledBackup {
            every: Every::Off,
            folder: folder.path().to_str().unwrap().into(),
            keep: 5,
        },
        ..sheet()
    };
    // One of the same history, one with a password of another time, and one that anybody can read.
    let dir = encrypted(&["mine"]);
    let key = lock::unlock(&dir.path().join(HISTORY), PASSWORD).unwrap();
    let own = Store::open_with(&dir.path().join(HISTORY), &key).unwrap();
    back_up(&own.store, dir.path(), 1_700_000_300);
    drop(own);
    let earlier = readable(&["earlier"]);
    let key = lock::encrypt(&earlier.path().join(HISTORY), ANOTHER).unwrap();
    let store = Store::open_with(&earlier.path().join(HISTORY), &key).unwrap();
    back_up(&store.store, earlier.path(), 1_700_000_200);
    let plain = readable(&["plain"]);
    let plain = Store::open(&plain.path().join(HISTORY)).unwrap();
    plain.store.backup(&name(1_700_000_400)).unwrap();

    let app = start_with(dir, settings, Arc::default());
    app.unlock();
    app.view.go(Screen::Transfer, "");
    app.transfers(TransferPage::Home);
    assert_eq!(app.transfer(|data| data.get_open_warning()), "");
    app.transfer(|data| data.invoke_open(TransferAction::Restore));
    let rows = |app: &App| app.transfer(|data| data.get_backups().iter().collect::<Vec<_>>());
    app.until("the backups", |app| rows(app).len() == 3);
    let found = rows(&app);
    let opens: Vec<bool> = found.iter().map(|row| row.opens).collect();
    assert_eq!(opens, [false, true, true]);
    assert_eq!(found[0].note, app.say("transfer.screen.not-encrypted"));
    assert!(found[1].note.starts_with("1 clip"), "{}", found[1].note);
    assert_eq!(found[2].note, app.say("transfer.screen.needs-password"));
    assert_eq!(app.transfer(|data| data.get_proposed()), 1);

    app.transfer(|data| data.invoke_ask_restore(found[2].id.clone()));
    app.transfers(TransferPage::Confirm);
    let asked = app.transfer(|data| data.get_asked());
    app.transfer(|data| data.invoke_restore(asked, "".into()));
    app.gives(ANOTHER);
    let said = app.outcome();
    assert!(said.starts_with("The history was restored."), "{said}");
    app.view.go(Screen::Clips, "");
    app.lists(&["earlier"]);
}

#[test]
fn a_readable_backup_gives_its_clips_back_when_the_encrypted_history_is_gone() {
    let backup = readable(&["one"]);
    let backup = backup.path().join(HISTORY);
    let dir = encrypted(&["one", "two"]);
    fs::remove_file(dir.path().join(HISTORY)).unwrap();
    let app = start(dir);
    app.opens();
    app.comes_to(UnlockPage::Locked);
    app.page(|data| data.invoke_choose_backup());
    app.transfers(TransferPage::Restore);
    app.until("the folder was looked at", |app| {
        app.transfer(|data| data.get_why()) != app.say("transfer.screen.looking")
    });
    app.fake.choose(Some(backup.clone()));
    app.transfer(|data| data.invoke_other_file());
    app.transfers(TransferPage::Confirm);
    let asked = app.transfer(|data| data.get_asked());
    app.transfer(|data| data.invoke_restore(asked, "".into()));
    app.arrives(Screen::Transfer);
    app.until("the end", |app| {
        app.transfer(|data| data.get_page()) == TransferPage::Message
    });
    let said = app.said();
    let way_out = app.say("transfer.fail.not-encrypted-closed");
    assert!(said.starts_with(&way_out), "{said}");

    // The key file is still there, so the new one has the same password.
    app.goes_to(UnlockPage::Locked);
    app.enter(PASSWORD);
    app.arrives(Screen::Clips);
    app.view.go(Screen::Transfer, "");
    app.transfers(TransferPage::Home);
    app.transfer(|data| data.invoke_open(TransferAction::ImportFile));
    app.transfers(TransferPage::Ask);
    app.transfer(|data| data.invoke_yes());
    app.outcome();
    app.view.go(Screen::Clips, "");
    app.lists(&["one"]);
    assert!(!is_readable(&app.history()));
}

#[test]
fn a_file_with_a_password_is_imported_once_that_is_typed() {
    let theirs = encrypted(&["theirs"]);
    let app = start(readable(&["mine"]));
    app.opens();
    app.view.go(Screen::Transfer, "");
    app.transfers(TransferPage::Home);
    let warning = app.say("transfer.screen.readable");
    assert_eq!(app.transfer(|data| data.get_open_warning()), warning);
    app.fake.choose(Some(theirs.path().join(HISTORY)));
    app.transfer(|data| data.invoke_open(TransferAction::ImportFile));
    // Whoever does not know it goes back, and nothing has happened.
    app.comes_to(UnlockPage::Off);
    app.page(|data| data.invoke_back());
    app.transfers(TransferPage::Home);

    app.transfer(|data| data.invoke_open(TransferAction::ImportFile));
    app.gives(PASSWORD);
    app.transfers(TransferPage::Ask);
    app.transfer(|data| data.invoke_yes());
    app.outcome();
    app.view.go(Screen::Clips, "");
    app.arrives(Screen::Clips);
    app.until("both", |app| app.lines().len() == 2);
    assert!(app.lines().contains(&"theirs".to_string()));
    assert!(is_readable(&app.history()));
}

/// A program that writes to the history holds the import up until the lock is on its way.
#[test]
fn a_lock_stops_a_running_import_and_says_so() {
    let theirs = readable(&["theirs"]);
    let app = start(encrypted(&["mine"]));
    app.unlock();
    app.view.go(Screen::Transfer, "");
    app.transfers(TransferPage::Home);
    app.fake.choose(Some(theirs.path().join(HISTORY)));
    app.transfer(|data| data.invoke_open(TransferAction::ImportFile));
    app.transfers(TransferPage::Ask);
    let path = app.history();
    let other = Connection::open(&path).unwrap();
    lock::unlock(&path, PASSWORD)
        .unwrap()
        .apply(&other)
        .unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    app.transfer(|data| data.invoke_yes());
    app.until("the start of the import", |app| {
        let (tell, told) = mpsc::channel();
        app.view.send(Job::Read(Box::new(move |store| {
            let _ = tell.send(store.is_none());
            Box::new(|_| {})
        })));
        told.recv_timeout(PATIENCE).unwrap()
    });
    app.view.on_event(Event::TrayLock);
    assert!(app.fake.tray_lock().is_some());
    other.execute_batch("ROLLBACK").unwrap();
    drop(other);
    app.until("the lock", |app| app.fake.tray_lock().is_none());
    app.catch_up();
    let said = ["screens.locked", "transfer.cancelled"].map(|key| app.say(key));
    assert!(last_notice().is_none_or(|last| last == said.join(" ")));
    assert_eq!(app.unlock(), ["mine"]);
}

#[test]
fn a_restore_that_has_not_begun_does_not_open_the_locked_history() {
    let theirs = encrypted(&["of the backup"]);
    let app = start(encrypted(&["mine"]));
    app.unlock();
    app.view.go(Screen::Transfer, "");
    app.transfers(TransferPage::Home);
    app.asks_to_restore(theirs.path().join(HISTORY));
    let go = app.held_up();
    let asked = app.transfer(|data| data.get_asked());
    app.transfer(|data| data.invoke_restore(asked, "".into()));
    app.gives(PASSWORD);
    app.arrives(Screen::Transfer);
    app.until("the restore", |app| {
        app.transfer(|data| data.get_restoring())
    });
    app.view.on_event(Event::TrayLock);
    // The lock is behind the restore by then, and that has not begun.
    app.until("the page to be left", |app| {
        app.view.shown() == Screen::Clips
    });
    app.wait();
    drop(go);
    app.until("the lock", |app| app.fake.tray_lock().is_none());
    app.catch_up();
    let last = last_notice();
    assert!(app.view.is_paused());
    assert_eq!(app.unlock(), ["mine"]);
    let said = ["screens.locked", "transfer.screen.restore-cancelled"].map(|key| app.say(key));
    assert!(last.is_none_or(|last| last == said.join(" ")));
}

/// As after a power cut in the middle of "Begin a new history".
#[test]
fn a_start_with_a_key_and_no_history_asks_and_begins_none_that_anybody_can_read() {
    let dir = encrypted(&["one"]);
    let path = dir.path().join(HISTORY);
    let old = Store::set_aside_but_key(&path).unwrap();
    let app = start(dir);
    app.opens();
    assert_eq!(app.view.shown(), Screen::Unlock);
    assert!(app.view.is_paused() && !path.exists());
    app.enter(PASSWORD);
    app.until("the new history", |app| !app.view.is_paused());
    assert!(!is_readable(&path) && !is_readable(&old));
    assert!(lock::unlock(&old, PASSWORD).is_ok());
}

#[test]
fn a_new_history_in_place_of_a_damaged_one_has_its_password_and_its_clips() {
    let dir = readable(&["one", "two"]);
    let path = dir.path().join(HISTORY);
    // As the store notes it when it meets the damage.
    let other = Connection::open(&path).unwrap();
    other
        .execute_batch("INSERT INTO meta (key, value) VALUES ('damaged', 1)")
        .unwrap();
    drop(other);
    lock::encrypt(&path, PASSWORD).unwrap();
    let app = start(dir);
    app.unlock();
    app.view.go(Screen::Status, "");
    app.arrives(Screen::Status);
    let begins = |app: &App| {
        app.window()
            .global::<Condition>()
            .invoke_act("damaged-in-use".into());
    };
    let has_point = |app: &App| {
        let points = app.window().global::<Condition>().get_points();
        points.iter().any(|point| point.id == "damaged-in-use")
    };
    app.until("the news", has_point);
    #[cfg(unix)]
    let number = || {
        let key = fs::metadata(app.dir.path().join(format!("{HISTORY}.key")));
        std::os::unix::fs::MetadataExt::ino(&key.unwrap())
    };
    #[cfg(unix)]
    let before = number();
    begins(&app);
    app.arrives(Screen::Commands);
    assert!(app.window().get_notice().contains("2 clips"));
    app.press(Key::Return);
    app.arrives(Screen::Status);
    // Without the key file for a moment, a power cut would let the next history be readable.
    #[cfg(unix)]
    assert_eq!(number(), before);
    app.lock();
    assert!(!is_readable(&path));
    assert_eq!(app.unlock(), ["two", "one"]);
}

/// As after "Begin a new history", with another password since then or with none.
#[test]
fn the_clips_of_an_old_history_come_back_with_its_password() {
    let dir = encrypted(&["one", "two"]);
    let path = dir.path().join(HISTORY);
    let old = Store::set_aside(&path).unwrap();
    let store = Store::open(&path).unwrap().store;
    let key = lock::unlock(&old, PASSWORD).unwrap();
    drop(Rescue::open_with(&old, &key, &store).unwrap());
    drop(store);
    let app = start(dir);
    app.opens();
    app.view.go(Screen::Status, "");
    app.arrives(Screen::Status);
    app.window()
        .global::<Condition>()
        .invoke_act("damaged-history".into());
    app.arrives(Screen::Commands);
    app.press(Key::Return);
    app.gives(PASSWORD);
    app.arrives(Screen::Commands);
    assert!(app.window().get_notice().contains("2 clips"));
    assert!(old.exists());
    app.press(Key::Return);
    app.arrives(Screen::Status);
    app.view.go(Screen::Clips, "");
    app.arrives(Screen::Clips);
    app.lists(&["two", "one"]);
}

/// The power went off while the encryption was being turned off, because the key file was gone. What was
/// copied by then is all that anybody can still read.
#[test]
fn an_unfinished_copy_gives_its_clips_back_when_the_key_file_is_gone() {
    let dir = encrypted(&["one", "two"]);
    let path = dir.path().join(HISTORY);
    fs::remove_file(path.with_extension("db.key")).unwrap();
    let half = readable(&["one"]);
    fs::copy(half.path().join(HISTORY), path.with_extension("db.new")).unwrap();
    // The version is set last.
    let other = Connection::open(path.with_extension("db.new")).unwrap();
    other.execute_batch("PRAGMA user_version = 0").unwrap();
    drop(other);
    let app = start(dir);
    app.opens();
    app.comes_to(UnlockPage::Shut);
    assert_eq!(app.page(|data| data.get_use_copy_help().label), "");
    app.page(|data| data.invoke_ask_aside());
    app.comes_to(UnlockPage::Aside);
    app.page(|data| data.invoke_start_new());
    app.arrives(Screen::Clips);
    let said = app.say("screens.locked-out");
    app.until("the notice", |app| app.window().get_notice() == said);
    app.view.go(Screen::Status, "");
    app.arrives(Screen::Status);
    app.window()
        .global::<Condition>()
        .invoke_act("locked-out".into());
    app.arrives(Screen::Commands);
    app.press(Key::Return);
    app.until("the notice", |app| {
        app.window().get_notice().contains("1 clip")
    });
    app.arrives(Screen::Commands);
    app.press(Key::Return);
    app.arrives(Screen::Status);
    app.view.go(Screen::Clips, "");
    app.arrives(Screen::Clips);
    app.lists(&["one"]);
}

#[test]
#[ignore = "draws pictures for a person to look at"]
fn lock_pictures() {
    use hoardling::settings::{Look, Theme};

    let folder = clip_screens::picture_folder();
    let screen = clip_screens::screen();
    desk::has_platform();
    for (look, width, height) in [
        (Look::Sheet, 832, 520),
        (Look::Menu, 380, 460),
        (Look::Workbench, 860, 528),
        (Look::Glide, 680, 580),
        (Look::Still, 492, 426),
        (Look::Inset, 380, 368),
    ] {
        for theme in [Theme::Light, Theme::Dark] {
            for (lang, query) in [
                ("en", "Lock the history now"),
                ("de", "Verlauf jetzt sperren"),
            ] {
                let settings = Settings {
                    language: lang.into(),
                    look,
                    theme,
                    ..sheet()
                };
                let app = start_with(encrypted(&["one"]), settings, Arc::default());
                let draw = |page| {
                    for w in [width, 480] {
                        clip_screens::set_size(&screen, w, height, 1.0);
                        clip_screens::draw(&screen);
                        clip_screens::wait(20);
                        let name = format!("{look:?}-{theme:?}-{lang}-{w}-{page}.png");
                        clip_screens::save(&screen, &folder.join(name));
                    }
                };
                app.opens();
                assert!(app.shows(UnlockPage::Locked));
                draw("window");
                app.unlock();
                app.pause();
                assert!(app.view.run("commands", false));
                app.arrives(Screen::Commands);
                app.type_text(query);
                draw("command");
                app.view.finish();
            }
        }
    }
}

impl App {
    /// The button is down on the clip on top, and the mouse moves on. Gives whether that can be a drag.
    fn pull(&self) -> bool {
        // A click right after a page is for that page.
        mock_elapsed_time(Duration::from_millis(501));
        let window = self.window();
        let clips = window.global::<Clips>();
        clips.invoke_press(0);
        clips.invoke_drag(0, Sight::default())
    }

    fn drops(&self, text: &str) {
        mock_elapsed_time(Duration::from_millis(60));
        self.fake.drag_over(Over::Comes);
        self.fake.drag_over(Over::Dropped(Dropped {
            formats: capture(text).formats,
            private: false,
            from: None,
        }));
        settle();
    }
}

#[test]
fn nothing_is_dropped_into_a_locked_history() {
    let app = start(encrypted(&["one"]));
    app.opens();
    app.drops("two");
    assert!(!app.window().global::<Clips>().get_drop_comes());
    let why = "The history is locked. Nothing is recorded until you unlock it.";
    assert_eq!(app.window().get_notice(), why);
    assert_eq!(app.unlock(), ["one"]);
    app.drops("two");
    app.lists(&["two", "one"]);
}

#[test]
fn a_lock_ends_a_drag_that_has_not_begun_and_no_clip_counts_as_used_after_it() {
    let app = start(encrypted(&["one", "two", "three"]));
    assert_eq!(app.unlock(), ["three", "two", "one"]);
    app.view.send(Job::With(Box::new(|store| {
        store
            .set_wipe_after_paste(&[ClipId(1), ClipId(3)], true)
            .unwrap();
        // The next drags take these.
        store.touch(ClipId(1), i64::MAX / 2).unwrap();
        Box::new(|_| {})
    })));
    app.catch_up();
    app.view.follow(hoardling::screens::News::Clips);
    app.lists(&["one", "three", "two"]);

    let (go, wait) = mpsc::channel::<()>();
    app.view.send(Job::Read(Box::new(move |_| {
        let _ = wait.recv();
        Box::new(|_| {})
    })));
    assert!(app.pull());
    app.view.run("lock-history", false);
    drop(go);
    app.until("the lock", |app| app.fake.tray_lock().is_none());
    app.wait();
    assert!(!app.fake.calls().contains(&"drag"));

    assert_eq!(app.unlock(), ["one", "three", "two"]);
    assert!(app.pull());
    app.until("the drag", |app| app.fake.dragged().is_some());
    app.lock();
    app.fake.end_drag(Ended::Taken { instead: false });
    app.wait();
    assert_eq!(
        app.unlock(),
        ["one", "three", "two"],
        "the clip is still there"
    );
}

#[test]
fn the_help_names_the_file_of_a_dragged_picture_that_stays_readable() {
    let app = start(painted(&["ours"]));
    app.unlock();
    assert!(app.pull());
    app.until("the drag", |app| app.fake.dragged().is_some());
    app.fake.end_drag(Ended::Taken { instead: false });
    app.wait();
    let folder = fs::read_dir(app.dir.path().join("pasted")).unwrap();
    let files: Vec<_> = folder
        .map(|file| fs::read(file.unwrap().path()).unwrap())
        .collect();
    assert_eq!(files, [b"ours"]);
    let said = hoardling::help::entry("encrypted-database").unwrap().text;
    assert!(said.contains("pictures that you dragged"), "{said}");

    app.lock();
    assert!(!app.dir.path().join("pasted").exists());
}
