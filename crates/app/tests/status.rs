//! What the status screen says and does in the app itself.

mod desk;

use desk::*;
use hoardling::health::OpenFolder;
use hoardling::settings::{Loaded, PatternRule, Settings};
use hoardling::startup::LoginEntry;
use hoardling::worker::Job;
use hoardling::{Condition, Frame, Screen};
use hoardling_core::Store;
use hoardling_sys::fake::Fake;
use hoardling_sys::{Blocked, Event};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, mock_elapsed_time};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Model};
use std::fs;
use std::time::Duration;

const WELL: &str = "Everything works.";

/// Until a second Enter or click counts again.
fn pause() {
    mock_elapsed_time(Duration::from_millis(501));
}

impl App {
    fn arrived(&self, at: Screen) {
        self.until(&format!("the screen {at:?}"), |app| {
            let window = app.window();
            app.view.shown() == at && window.global::<Frame>().get_shown() == at
        });
        let event = WindowEvent::WindowActiveChanged(true);
        self.window().window().dispatch_event(event);
        settle();
        pause();
    }

    /// Opens the status screen and waits until the drive and the system have answered.
    fn see(&self) {
        self.view.go(Screen::Status, "");
        self.arrived(Screen::Status);
        let asking = |app: &App| {
            app.headline() == "Hoardling is still starting."
                || ["history", "backup"]
                    .map(|id| app.fact(id))
                    .contains(&"being looked up".into())
        };
        self.until("every answer", |app| !asking(app));
        pause();
    }

    fn headline(&self) -> String {
        let window = self.window();
        window.global::<Condition>().get_headline().into()
    }

    fn points(&self) -> Vec<String> {
        let window = self.window();
        let points = window.global::<Condition>().get_points();
        points.iter().map(|point| point.id.into()).collect()
    }

    /// Empty if there is no such fact.
    fn fact(&self, id: &str) -> String {
        let window = self.window();
        let facts = window.global::<Condition>().get_facts();
        let found = facts.iter().find(|fact| fact.id == id);
        found.map_or(String::new(), |fact| fact.value.into())
    }

    fn notice(&self) -> String {
        self.window().get_notice().into()
    }

    fn footer(&self) -> Vec<(String, String)> {
        let keys = self.window().get_keys();
        keys.iter()
            .map(|k| (k.key.into(), k.action.into()))
            .collect()
    }

    fn click(&self, label: &str) {
        self.resize(720, 1200);
        let window = self.window();
        let screen = ElementHandle::find_by_element_type_name(&window, "StatusScreen").next();
        let buttons = screen.expect("the status screen").query_descendants();
        let buttons = buttons
            .match_accessible_role(AccessibleRole::Button)
            .find_all();
        let mut buttons = buttons.into_iter();
        let is_it = |part: &ElementHandle| part.accessible_label().is_some_and(|l| l == label);
        let button = buttons
            .find(is_it)
            .unwrap_or_else(|| panic!("no button {label}"));
        pause();
        let (at, size) = (button.absolute_position(), button.size());
        let position = LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0);
        let button = PointerEventButton::Left;
        for event in [
            WindowEvent::PointerMoved { position },
            WindowEvent::PointerPressed { position, button },
            WindowEvent::PointerReleased { position, button },
        ] {
            window.window().dispatch_event(event);
        }
        mock_elapsed_time(Duration::from_millis(5));
    }
}

fn app(settings: Settings) -> App {
    App::with(Store::in_memory().unwrap(), settings)
}

fn damaged_settings(text: &str) -> Loaded {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("settings.toml"), text).unwrap();
    Settings::load(dir.path())
}

#[test]
fn everything_works_and_the_facts_are_those_of_this_app() {
    let app = App::open_with(&["one", "two"]);
    app.see();
    assert_eq!(app.headline(), WELL);
    assert_eq!(app.points(), [""; 0]);
    assert_eq!(app.fact("recording"), "on");
    assert!(app.fact("history").starts_with("2 clips, "));
    app.copy("three");
    app.until("the new number", |app| {
        app.fact("history").starts_with("3 clips, ")
    });
    // Esc goes back to the clips.
    app.press(Key::Escape);
    app.arrived(Screen::Clips);
    app.until("the new clip", |app| app.lines() == ["three", "two", "one"]);
}

#[test]
fn a_pause_is_said_and_ends_with_its_button() {
    let app = app(Settings::default());
    app.view.pause(true);
    app.see();
    assert_eq!(app.headline(), "Recording is paused.");
    assert_eq!(
        (app.points(), app.fact("recording")),
        (vec!["paused".into()], String::new())
    );
    let window = app.window();
    let point = window
        .global::<Condition>()
        .get_points()
        .row_data(0)
        .unwrap();
    assert!(
        point.sentence.contains("paused since"),
        "{}",
        point.sentence
    );

    app.click("Resume recording");
    app.until("the end of the pause", |app| app.headline() == WELL);
    assert_eq!(app.fact("recording"), "on");
    app.view.on_event(Event::TrayPause);
    app.until("the next pause", |app| {
        app.headline() == "Recording is paused."
    });
}

#[test]
fn a_pause_that_does_not_end_is_still_one() {
    let app = app(Settings::default());
    app.view.pause(true);
    app.see();
    app.fake.refuse("resume");
    app.click("Resume recording");
    app.until("the reason", |app| {
        app.notice().contains("still not recorded")
    });
    app.until("both", |app| app.points() == ["not-started", "paused"]);
    assert_eq!(app.fact("recording"), "");
    app.fake.refuse_nothing();
    app.click("Resume recording");
    app.until("the end of the pause", |app| app.headline() == WELL);
}

#[test]
fn only_record_anyway_goes_on_without_the_settings() {
    let loaded = damaged_settings("skip_apps = ['Vault', 7]");
    let app = App::loaded(Fake::default(), Store::in_memory().unwrap(), loaded);
    app.see();
    assert_eq!(app.points()[0], "settings");
    assert_eq!(app.fact("recording"), "");
    // A pause and its end change nothing about it.
    app.view.pause(true);
    app.view.pause(false);
    app.wait();
    assert!(app.view.is_paused());
    assert_eq!(
        (app.points()[0].as_str(), app.fact("recording").as_str()),
        ("settings", "")
    );

    app.fake.refuse("resume");
    app.click("Record anyway");
    app.until("the listener", |app| {
        app.points().contains(&"not-started".into())
    });
    assert_eq!(app.points()[0], "settings");
    assert!(app.view.is_paused());
    app.fake.refuse_nothing();
    app.click("Record anyway");
    app.until("the way without them", |app| {
        app.points()[0] == "records-without"
    });
    assert!(!app.view.is_paused());
    assert_ne!(app.headline(), WELL);
    assert_eq!(app.fact("recording"), "");
}

/// The person has paused it after they had chosen to record anyway, and before that was done.
#[test]
fn a_pause_that_comes_after_record_anyway_is_one_of_the_person() {
    let loaded = damaged_settings("skip_apps = ['Vault', 7]");
    let app = App::loaded(Fake::default(), Store::in_memory().unwrap(), loaded);
    app.view.record_anyway();
    app.view.pause(true);
    app.see();
    assert!(
        app.headline().starts_with("Recording is paused, and"),
        "{}",
        app.headline()
    );
}

#[test]
fn broken_rules_lead_to_their_setting_and_back() {
    let app = app(Settings {
        skip_patterns: vec![PatternRule {
            pattern: "(".into(),
            app: None,
        }],
        ..Settings::default()
    });
    app.see();
    assert_eq!(app.points(), ["rules"]);
    assert_eq!(app.fact("recording"), "");
    app.click("Open the setting");
    app.arrived(Screen::Settings);
    let window = app.window();
    assert_eq!(window.global::<Frame>().get_at(), "skip-patterns");
    drop(window);
    app.view.change_settings(Settings::default());
    app.press(Key::Escape);
    app.arrived(Screen::Status);
    app.until("the end of the pause", |app| app.headline() == WELL);
}

#[test]
fn a_hotkey_that_is_taken_leads_to_the_keys() {
    let app = app(Settings::default());
    app.fake.refuse("set_hotkey");
    app.view.change_settings(Settings {
        hotkey: "Ctrl+Alt+H".into(),
        ..Settings::default()
    });
    app.see();
    assert_eq!(app.points(), ["hotkey hotkey"]);
    app.click("Choose other keys");
    app.arrived(Screen::Keys);
    assert_eq!(app.window().global::<Frame>().get_at(), "hotkey");
}

#[test]
fn win_v_that_waits_for_a_sign_in_is_not_yet_all() {
    let fake = Fake::default();
    fake.hold_win_v();
    let settings = Settings {
        win_v: true,
        ..Settings::default()
    };
    let app = App::on(fake, Store::in_memory().unwrap(), settings);
    app.see();
    assert!(app.headline().starts_with("Everything works, but Win+V"));
    app.view.change_settings(Settings::default());
    app.until("the news", |app| app.headline() == WELL);
}

#[test]
fn settings_that_are_not_saved_can_be_saved_again() {
    let app = app(Settings::default());
    app.see();
    // Nothing can be read or written there.
    let file = app.dir.path().join("settings.toml");
    fs::create_dir(&file).unwrap();
    let changed = Settings {
        max_clips: Some(7),
        ..Settings::default()
    };
    app.view.change_settings(changed);
    app.until("the news", |app| app.points() == ["settings-not-saved"]);
    app.click("Try again");
    app.wait();
    assert_eq!(app.points(), ["settings-not-saved"]);
    fs::remove_dir(&file).unwrap();
    app.click("Try again");
    app.until("the end of it", |app| app.headline() == WELL);
    assert!(fs::read_to_string(&file).unwrap().contains("max_clips = 7"));
}

#[test]
fn a_data_folder_that_takes_nothing_is_said_until_a_copy_was_saved() {
    let app = app(Settings::default());
    let dir = app.dir.path();
    fs::remove_dir_all(dir).unwrap();
    fs::write(dir, "in its place").unwrap();
    app.see();
    app.until("the answer", |app| app.points() == ["data-folder"]);
    assert_eq!(app.fact("recording"), "");
    assert_eq!(app.fact("backup"), "could not be looked up");
    fs::remove_file(dir).unwrap();
    app.copy("one");
    app.until("the end of it", |app| app.headline() == WELL);
}

#[test]
fn a_copy_that_nobody_told_of_is_read_when_the_window_opens() {
    let app = app(Settings::default());
    app.copy("one");
    app.wait();
    app.fake.copy(capture("two"), vec![source("notepad.exe")]);
    app.view.on_event(HOTKEY);
    app.until("the copy", |app| app.lines() == ["two", "one"]);
    app.see();
    assert_eq!(app.headline(), WELL);
}

#[test]
fn a_copy_from_a_pause_is_neither_read_nor_missed() {
    let app = App::open_with(&["one"]);
    let reads = app.fake.reads();
    app.view.pause(true);
    app.fake
        .copy(capture("secret"), vec![source("notepad.exe")]);
    for _ in 0..2 {
        app.view.close();
        app.wait();
        app.view.on_event(HOTKEY);
        app.wait();
        app.view.pause(false);
    }
    assert_eq!((app.lines(), app.fake.reads()), (vec!["one".into()], reads));
    app.see();
    assert_eq!(app.headline(), WELL);
}

/// It can still be one from the pause, so it is not read.
#[test]
fn a_copy_that_nobody_told_of_after_a_pause_is_said() {
    let app = app(Settings::default());
    let copy = |text| app.fake.copy(capture(text), vec![source("notepad.exe")]);
    app.view.pause(true);
    copy("secret");
    app.resume();
    copy("two");
    app.view.on_event(HOTKEY);
    app.wait();
    assert_eq!((app.lines(), app.fake.reads()), (Vec::new(), 0));
    app.see();
    assert_eq!(app.points(), ["missed-copy"]);
}

#[test]
fn the_facts_go_to_the_clipboard_and_not_into_the_history() {
    let app = App::open_with(&["one"]);
    app.see();
    app.click("Copy the facts");
    app.until("the answer", |app| app.notice() == "Copied.");
    let written = app.fake.written();
    let text = String::from_utf8_lossy(&written[0].data).into_owned();
    assert!(text.starts_with("Hoardling "), "{text}");
    assert!(
        text.contains("History: 1 clip, ") && text.contains("Faults: none"),
        "{text}"
    );
    app.view.close();
    app.wait();
    app.view.on_event(HOTKEY);
    app.until("the list", |app| app.lines() == ["one"]);
    app.see();
    assert_eq!(app.headline(), WELL);
}

#[test]
fn a_paste_that_was_kept_out_is_said_until_the_next_copy() {
    let app = App::open_with(&["one"]);
    app.fake.block(Blocked::ElevatedTarget);
    app.press(Key::Return);
    app.until("the paste", |app| !app.fake.written().is_empty());
    app.wait();
    app.see();
    assert_eq!(app.points(), ["elevated-target"]);
    app.copy("two");
    app.until("the next copy", |app| app.headline() == WELL);
}

#[test]
fn a_permission_that_is_missing_can_be_asked_for() {
    let fake = Fake::default();
    fake.let_use_apps(false);
    let app = App::on(fake, Store::in_memory().unwrap(), Settings::default());
    app.see();
    assert_eq!(app.points(), ["needs-permission"]);
    let before = app.fake.calls().len();
    app.click("Ask for permission");
    assert_eq!(app.fake.calls()[before..], ["ask_to_paste"]);
    app.fake.let_use_apps(true);
    app.press(Key::Escape);
    app.arrived(Screen::Clips);
    app.see();
    assert_eq!(app.headline(), WELL);
}

#[test]
fn a_login_entry_that_could_not_be_written_is_said_with_the_reason() {
    let app = app(Settings {
        autostart: true,
        ..Settings::default()
    });
    app.fake.refuse("start at login");
    app.view.on_login_entry(Ok(LoginEntry::Missing));
    app.see();
    assert_eq!(app.points(), ["login-not-set"]);
    app.click("Open the setting");
    app.arrived(Screen::Settings);
    assert_eq!(app.window().global::<Frame>().get_at(), "autostart");
}

#[test]
fn a_data_folder_that_was_open_stays_said() {
    let app = app(Settings::default());
    app.view.on_start(Some(OpenFolder::WasOpen), None);
    assert!(!app.view.is_open());
    app.see();
    assert_eq!(app.points(), ["folder-was-open"]);
}

#[cfg(not(any(windows, target_os = "macos")))]
#[test]
fn saved_copies_are_counted_in_a_notice_if_the_person_wants_that() {
    let app = app(Settings::default());
    app.view.open();
    for (n, shows) in [(1, false), (2, true), (3, true)] {
        app.view.change_settings(Settings {
            notice_on_copy: shows,
            ..Settings::default()
        });
        app.copy(&n.to_string());
        app.until("the copy", |app| app.lines().len() == n);
    }
    assert_eq!(hoardling_sys::notice::last(), "2 clips saved");
}

/// The mark on the icon asks for a look, and this is where the answer stands.
#[test]
fn a_click_on_the_marked_icon_opens_the_status_screen() {
    let loaded = damaged_settings("theme = [");
    let app = App::loaded(Fake::default(), Store::in_memory().unwrap(), loaded);
    app.view.on_event(Event::TrayOpen);
    app.arrived(Screen::Status);
}

#[test]
fn a_click_on_the_icon_opens_the_clips_as_long_as_only_the_person_has_paused() {
    let app = app(Settings::default());
    app.view.pause(true);
    app.view.on_event(Event::TrayOpen);
    app.arrived(Screen::Clips);
}

#[test]
fn a_history_that_is_gone_marks_the_icon_and_is_not_recorded_into() {
    let app = app(Settings::default());
    app.view
        .send(Job::Reopen(Box::new(|| (None, Box::new(|_| {})))));
    app.copy("one");
    app.until("the mark", |app| app.fake.calls().ends_with(&["pause"]));
    assert!(!app.view.is_open());
    #[cfg(not(any(windows, target_os = "macos")))]
    assert_eq!(
        hoardling_sys::notice::last(),
        "Nothing is recorded. The Hoardling icon says why."
    );
    // Nothing would be saved, so the menu cannot take the mark away.
    app.view.on_event(Event::TrayPause);
    app.wait();
    assert!(app.view.is_paused());
    // It is left out as in a pause, and nobody missed it.
    app.copy("two");
    app.view.on_event(Event::TrayOpen);
    app.arrived(Screen::Status);
    app.wait();
    assert_eq!(app.points(), ["not-saved"]);
    assert_eq!(app.fact("recording"), "");
    assert_eq!(app.fact("history"), "could not be looked up");
}

#[test]
fn the_footer_names_the_button_in_focus() {
    let app = App::open_with(&["one"]);
    app.see();
    let next = ("Tab".to_string(), "next".to_string());
    assert_eq!(app.footer()[0], next);
    app.press(Key::Tab);
    let keys = app.footer();
    assert_eq!(keys[0], ("Enter".into(), "Copy the facts".into()));
    assert_eq!((&keys[1], keys[2].1.as_str()), (&next, "back"));
}
