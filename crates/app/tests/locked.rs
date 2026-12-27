//! The app with a history that is encrypted.

mod desk;

use desk::keeper::Keep;
use desk::*;
use hoardling::data_folder::HISTORY;
use hoardling::lock_run;
use hoardling::settings::Settings;
use hoardling::startup::open_history;
use hoardling::{Frame, Screen, Unlock, UnlockPage};
use hoardling_core::{Store, lock};
use hoardling_sys::fake::Fake;
use hoardling_sys::notice;
use i_slint_backend_testing::mock_elapsed_time;
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, Model};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tempfile::TempDir;

const PASSWORD: &str = "correct horse battery";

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
        self.opens();
        self.enter(PASSWORD);
        assert_eq!(self.view.shown(), Screen::Clips);
        self.catch_up();
        self.lines()
    }

    fn lock(&self) {
        assert!(self.view.run("lock-history", false));
        self.until("the lock", |app| app.view.is_paused());
        self.catch_up();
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
    assert_eq!(notice::last(), app.say("screens.locked"));
    let _ = notice::show("nothing");
    let reads = app.fake.reads();
    for text in ["two", "three"] {
        app.copy(text);
        app.wait();
    }
    assert_eq!(notice::last(), "nothing");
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
