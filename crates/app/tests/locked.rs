//! The app with a history that is encrypted.

mod desk;

use desk::*;
use hoardling::data_folder::HISTORY;
use hoardling::lock_run;
use hoardling::settings::Settings;
use hoardling::startup::open_history;
use hoardling::{Frame, Screen, Unlock, UnlockPage};
use hoardling_core::{Store, lock};
use hoardling_sys::fake::Fake;
use slint::platform::Key;
use slint::{ComponentHandle, Model};
use std::path::Path;
use std::time::{Instant, SystemTime};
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
    start_with(dir, sheet())
}

fn start_with(dir: TempDir, settings: Settings) -> App {
    let began = SystemTime::now();
    let (vault, went) = open_history(&dir.path().join(HISTORY), Instant::now());
    let mut loaded = Settings::load(Path::new("no such folder"));
    loaded.settings = settings;
    let app = App::in_dir(dir, Fake::default(), vault, loaded);
    lock_run::came(&app.view, went, began);
    app
}

impl App {
    /// Opens the window, which waits for the page that was there before to be left.
    fn opens(&self) {
        self.view.on_event(HOTKEY);
        self.wait();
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
