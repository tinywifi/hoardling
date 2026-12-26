//! The hotkeys that work in every app, in the app itself.

mod desk;

use desk::{App, HOTKEY};
use hoardling::settings::{CommandHotkey, Settings};
use hoardling_core::Store;
use hoardling_sys::Event;
use hoardling_sys::fake::Fake;
use std::collections::BTreeMap;

fn command(id: &str, keys: &str) -> CommandHotkey {
    CommandHotkey {
        command: id.into(),
        keys: keys.into(),
    }
}

fn with_commands(hotkeys: &[(&str, &str)]) -> Settings {
    Settings {
        command_hotkeys: hotkeys.iter().map(|(id, keys)| command(id, keys)).collect(),
        ..Settings::default()
    }
}

/// The keys that the system holds for Hoardling.
fn held(app: &App) -> Vec<String> {
    app.fake.hotkeys().into_values().collect()
}

/// What the window says when it opens.
fn said(app: &App) -> String {
    app.view.open();
    let notice = app.window().get_notice();
    app.view.close();
    notice.into()
}

/// What the status calls the hotkeys that do not work.
fn broken(app: &App) -> Vec<String> {
    let health = app.view.health.borrow();
    let faults = health.status().hotkeys.iter();
    faults
        .map(|problem| match problem {
            hoardling::health::Problem::Hotkey(fault) => fault.command.clone(),
            _ => panic!("no hotkey"),
        })
        .collect()
}

#[test]
fn a_new_hotkey_that_is_refused_leaves_the_old_one_and_is_told() {
    let app = App::new();
    let old = held(&app);
    app.fake.refuse("set_hotkey");
    app.view.change_settings(Settings {
        hotkey: "Ctrl+Alt+H".into(),
        ..Settings::default()
    });
    assert_eq!(held(&app), old);
    assert_eq!(broken(&app), ["hotkey"]);
    let notice = said(&app);
    assert!(notice.contains("Hotkey for the window"), "{notice}");
    app.view.on_event(HOTKEY);
    assert!(app.view.is_open());
    app.view.close();

    app.fake.refuse_nothing();
    assert_eq!(said(&app), "");
    assert_eq!(held(&app), ["Ctrl+Alt+H"]);
    assert_eq!(broken(&app), [""; 0]);
}

#[test]
fn no_hotkey_at_all_is_a_choice() {
    let app = App::new();
    app.view.change_settings(Settings {
        hotkey: "".into(),
        ..Settings::default()
    });
    assert_eq!(held(&app), [""; 0]);
    assert_eq!(said(&app), "");
    assert_eq!(broken(&app), [""; 0]);
}

#[test]
fn every_hotkey_of_the_settings_is_registered() {
    let app = App::new();
    app.view
        .change_settings(with_commands(&[("pause", "Ctrl+Alt+F1")]));
    let window = Settings::default().hotkey;
    let hotkeys = [(1, window.clone()), (100, "Ctrl+Alt+F1".into())];
    assert_eq!(app.fake.hotkeys(), BTreeMap::from(hotkeys));
    app.view.change_settings(Settings::default());
    assert_eq!(app.fake.hotkeys(), BTreeMap::from([(1, window)]));
}

#[test]
fn the_status_knows_each_hotkey_that_is_lost_in_sleep() {
    let settings = with_commands(&[("pause", "Ctrl+Alt+F1")]);
    let app = App::with(Store::in_memory().unwrap(), settings);
    assert_eq!(broken(&app), [""; 0]);
    app.fake.refuse("set_hotkey");
    app.view.on_woke();
    assert_eq!(broken(&app), ["hotkey", "pause"]);
    app.fake.refuse_nothing();
    app.view.on_woke();
    assert_eq!(broken(&app), [""; 0]);
}

#[test]
fn two_hotkeys_on_the_same_keys_are_told_at_the_start() {
    let settings = with_commands(&[("pause", "Ctrl+Alt+F1"), ("skip-next", "Ctrl+Alt+F1")]);
    let app = App::with(Store::in_memory().unwrap(), settings);
    assert_eq!(broken(&app), ["skip-next"]);
    assert!(said(&app).contains("Skip the next copy"));
    // It has been said.
    assert_eq!(said(&app), "");
}
