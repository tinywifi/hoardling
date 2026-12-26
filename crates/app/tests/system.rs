//! What the system has to follow when a setting changes: administrator rights and the tray icon.

mod desk;

use desk::*;
use hoardling::settings::Settings;
use hoardling::startup::{Prompt, Rights, WATCH_NEW};
use hoardling_core::Store;
use hoardling_sys::fake::Fake;
use i_slint_backend_testing::mock_elapsed_time;
use std::fs;
use std::time::Duration;

/// The runners of GitHub have these rights already, so nobody asks for them there.
fn has_rights() -> bool {
    #[cfg(windows)]
    return hoardling_sys::windows::elevate::is_elevated();
    #[cfg(not(windows))]
    false
}

/// Open, on an account whose person gives this answer.
fn app_that_asks(accept: bool) -> App {
    let app = App::new();
    app.fake.offer_rights(accept);
    app.view.on_event(HOTKEY);
    app
}

fn turn_on(app: &App) {
    let settings = Settings {
        elevated_mode: true,
        ..app.view.settings()
    };
    assert!(app.view.change_settings(settings));
}

fn is_on(app: &App) -> bool {
    let saved = Settings::load(app.dir.path()).settings.elevated_mode;
    assert_eq!(app.view.settings().elevated_mode, saved);
    saved
}

fn asked(app: &App) -> bool {
    app.fake.calls().contains(&"start_elevated")
}

#[test]
fn a_no_turns_the_administrator_mode_off_again() {
    if has_rights() {
        return;
    }
    let app = app_that_asks(false);
    turn_on(&app);
    app.until("the answer", |app| !is_on(app));
    assert!(asked(&app));
    let notice = app.window().get_notice();
    assert!(notice.contains("without administrator rights"), "{notice}");
    mock_elapsed_time(WATCH_NEW);
    app.wait();
    assert!(app.view.is_open());
}

#[test]
fn an_account_that_cannot_have_the_rights_is_told_so() {
    if has_rights() {
        return;
    }
    let app = App::new();
    app.view.on_event(HOTKEY);
    turn_on(&app);
    app.until("the answer", |app| !is_on(app));
    assert!(!asked(&app));
    let notice = app.window().get_notice();
    assert!(notice.contains("administrator account"), "{notice}");
}

#[test]
fn the_old_copy_ends_only_after_it_has_watched_the_new_one() {
    if has_rights() {
        return;
    }
    let app = app_that_asks(true);
    turn_on(&app);
    app.until("the question", asked);
    mock_elapsed_time(WATCH_NEW - Duration::from_millis(500));
    app.wait();
    assert!(app.view.is_open() && is_on(&app));
    assert_eq!(app.view.rights(), Rights::default());

    mock_elapsed_time(Duration::from_millis(500));
    app.until("the end", |app| !app.view.is_open());
    assert_eq!(app.view.rights().prompt, Some(Prompt::Running));
    // The new copy finds it in the file.
    assert!(is_on(&app));
}

#[test]
fn the_old_copy_goes_on_when_the_new_one_has_ended() {
    if has_rights() {
        return;
    }
    let app = app_that_asks(true);
    turn_on(&app);
    app.until("the question", asked);
    app.fake.end_new_copy();
    mock_elapsed_time(WATCH_NEW);
    app.until("the setting is off", |app| !is_on(app));
    let notice = app.window().get_notice();
    assert!(notice.contains("closed at once"), "{notice}");
    app.copy("still recorded");
    app.until("the copy", |app| app.lines() == ["still recorded"]);
}

#[test]
fn the_rights_stay_until_the_end() {
    if !has_rights() {
        return;
    }
    let app = App::new();
    app.view.on_event(HOTKEY);
    turn_on(&app);
    let settings = Settings {
        elevated_mode: false,
        ..app.view.settings()
    };
    app.view.change_settings(settings);
    app.until("the sentence", |app| {
        app.window().get_notice().contains("until you quit it")
    });
    assert!(app.view.is_open());
}

#[test]
fn a_mode_that_could_not_be_saved_starts_no_other_copy() {
    let app = app_that_asks(true);
    fs::create_dir(app.dir.path().join("settings.toml")).unwrap();
    let settings = Settings {
        elevated_mode: true,
        ..app.view.settings()
    };
    assert!(!app.view.change_settings(settings));
    app.wait();
    assert!(!asked(&app));
}

#[test]
fn a_change_of_something_else_asks_for_no_rights() {
    let settings = Settings {
        elevated_mode: true,
        ..Settings::default()
    };
    let app = App::with(Store::in_memory().unwrap(), settings);
    app.fake.offer_rights(true);
    let settings = Settings {
        sound_on_copy: !app.view.settings().sound_on_copy,
        ..app.view.settings()
    };
    assert!(app.view.change_settings(settings));
    app.wait();
    assert!(!asked(&app));
}

#[test]
fn a_hidden_icon_is_hidden_from_the_start_and_comes_back() {
    let settings = Settings {
        tray_icon: false,
        ..Settings::default()
    };
    let app = App::with(Store::in_memory().unwrap(), settings.clone());
    assert_eq!(app.fake.calls(), ["hide icon", "set_hotkey"]);

    let shown = Settings {
        tray_icon: true,
        ..settings.clone()
    };
    app.view.change_settings(shown);
    assert_eq!(app.fake.calls().last(), Some(&"show icon"));

    app.view.on_event(HOTKEY);
    app.fake.refuse("hide icon");
    app.view.change_settings(settings);
    let notice = app.window().get_notice();
    assert_eq!(
        notice,
        "The tray icon could not be hidden: refused for a test."
    );
}

#[test]
fn without_the_icon_the_window_says_that_nothing_is_recorded() {
    let settings = Settings {
        tray_icon: false,
        ..Settings::default()
    };
    let app = App::on(Fake::default(), Store::in_memory().unwrap(), settings);
    app.view.pause(true);
    app.view
        .start_hidden(|text| panic!("only the icon could say why: {text}"));
    assert!(app.view.is_open());
}
