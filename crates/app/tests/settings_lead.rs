//! A row of the settings that leads to another screen opens it for its own setting, and there the setting
//! can be changed.

mod desk;

use desk::*;
use hoardling::hotkeys::Press;
use hoardling::lang::Lang;
use hoardling::settings::{Settings, TextChain};
use hoardling::settings_view::{State, Widget, sections};
use hoardling::{Groups, KeyList, Rules, Screen, SettingLine, TextTools};
use hoardling_core::{Capture, Store};
use i_slint_backend_testing::mock_elapsed_time;
use slint::platform::Key;
use slint::{ComponentHandle, Model};
use std::time::Duration;

/// These are not in the settings file. `sync_screen` and `locked` change them.
const ELSEWHERE: [(&str, Screen); 6] = [
    ("peer-send", Screen::Sync),
    ("peer-receive", Screen::Sync),
    ("sync-every-copy", Screen::Sync),
    ("encrypted-database", Screen::Unlock),
    ("login-unlock", Screen::Unlock),
    ("presence-unlock", Screen::Unlock),
];

const NIGHT: &str = "tests/themes/night.toml";

fn app_with(store: Store) -> App {
    let app = App::with(store, sheet());
    app.view.on_event(HOTKEY);
    app
}

/// The store has the group "Work" and these clips, the last one newest.
fn store(texts: &[&str]) -> Store {
    let mut store = Store::in_memory().unwrap();
    store.add_group(None, "Work").unwrap();
    for text in texts {
        store.add(&capture(text)).unwrap();
    }
    store
}

/// What the settings show for this one.
fn row(app: &App, id: &str) -> SettingLine {
    app.view.go(Screen::Settings, id);
    app.until("the settings", |app| app.view.shown() == Screen::Settings);
    app.wait();
    line(app, id)
}

fn line(app: &App, id: &str) -> SettingLine {
    let window = app.window();
    let settings = window.global::<hoardling::Settings>();
    let rows = settings.get_rows();
    let row = rows.iter().find(|row| row.line.id == id);
    row.map(|row| row.line)
        .unwrap_or_else(|| panic!("{id} has no row"))
}

/// Does what Enter on the row of this setting does.
fn follow(app: &App, id: &str) {
    let row = row(app, id);
    let window = app.window();
    let settings = window.global::<hoardling::Settings>();
    settings.invoke_opened(row.id, row.screen);
    app.until("the other screen", |app| {
        app.view.shown() != Screen::Settings
    });
    app.wait();
}

fn choose_group(app: &App, name: &str) {
    app.until("the groups", |app| {
        app.window().global::<Groups>().get_rows().row_count() > 0
    });
    // The screen does nothing for half a second after it opens.
    mock_elapsed_time(Duration::from_millis(510));
    app.type_text(name);
    app.press(Key::Return);
}

fn pick(tools: &TextTools, id: &str) {
    let at = tools.get_tools().iter().position(|row| row.id == id);
    tools.invoke_pick(at.unwrap() as i32);
}

/// Takes the outer blanks away, and then writes everything in capital letters.
fn name_two_steps(app: &App, name: &str) {
    let window = app.window();
    let tools = window.global::<TextTools>();
    app.until("the text", |app| {
        app.window().global::<TextTools>().get_empty().is_empty()
    });
    pick(&tools, "trim");
    tools.invoke_step_added();
    pick(&tools, "upper");
    app.until("the result", |app| {
        app.window().global::<TextTools>().get_usable()
    });
    assert!(tools.get_nameable());
    assert!(tools.invoke_named(name.into()));
}

fn press_new_keys(app: &App) {
    let window = app.window();
    let list = window.global::<KeyList>();
    let row = list.get_marked();
    list.invoke_record(row.id);
    let press = Press {
        code: "F9",
        ctrl: true,
        alt: true,
        ..Press::default()
    };
    assert!(app.view.on_press(press, false));
    app.view.on_release("F9");
}

/// The one setting is changed on the screen that its row leads to, in the way of that screen.
fn change_there(app: &App, id: &str) {
    match id {
        "skip-patterns" | "app-formats" | "file-rules" | "clean-replace" => {
            let window = app.window();
            let rules = window.global::<Rules>();
            let shown = rules.get_lists();
            let is_there = shown.iter().any(|list| list.id == id);
            assert!(is_there, "{id} is not in view");
            let rule = rules.invoke_added(id.into());
            rules.invoke_opened(rule);
            // A rule with an empty field can be one that is not used and not kept.
            for field in 0..rules.get_fields().row_count() {
                assert!(rules.invoke_edited(rule, field as i32, "x".into()));
            }
            rules.invoke_closed(rule);
        }
        "text-chain" => name_two_steps(app, "Mine"),
        "active-group" => choose_group(app, "Work"),
        "app-keystrokes" => {
            let window = app.window();
            let keys = window.global::<KeyList>();
            assert!(keys.invoke_named(keys.get_marked().id, "term".into()));
        }
        "keys" | "command-hotkeys" | "hotkey" => press_new_keys(app),
        _ => panic!("{id} leads to a screen that this test cannot work yet"),
    }
    app.wait();
}

#[test]
fn every_setting_with_a_screen_of_its_own_can_be_changed_there() {
    let lang = Lang::new("en", &[]);
    let all = sections(&Settings::default(), State::default(), &lang);
    let items = all.iter().flat_map(|s| &s.groups).flat_map(|g| &g.items);
    let lead = |widget: &Widget| matches!(widget, Widget::Screen { .. } | Widget::Key { .. });
    let leading = items.filter(|item| lead(&item.widget));
    let leading: Vec<&str> = leading.map(|item| item.entry.id).collect();
    assert!(leading.len() > 8, "{leading:?}");
    for id in leading {
        let app = app_with(store(&["  abc  "]));
        let value = |app: &App| app.view.settings().get(id).map(|value| value.to_string());
        let before = value(&app);
        follow(&app, id);
        if let Some((_, screen)) = ELSEWHERE.iter().find(|(one, _)| *one == id) {
            assert_eq!(app.view.shown(), *screen, "{id}");
            continue;
        }
        change_there(&app, id);
        assert_ne!(value(&app), before, "{id}");
        assert_eq!(app.view.settings(), Settings::load(app.dir.path()).settings);
    }
}

#[test]
fn a_rule_setting_opens_the_section_that_has_it() {
    let app = app_with(store(&[]));
    for (id, section) in [
        ("skip-patterns", 1),
        ("app-formats", 2),
        ("file-rules", 3),
        ("clean-replace", 4),
    ] {
        follow(&app, id);
        assert_eq!(app.window().global::<Rules>().get_kind(), section, "{id}");
    }
}

#[test]
fn the_group_for_new_clips_is_chosen_from_the_settings() {
    let app = app_with(store(&["abc"]));
    let nobody = row(&app, "active-group").text;
    follow(&app, "active-group");
    choose_group(&app, "Work");
    app.until("the settings again", |app| {
        app.view.shown() == Screen::Settings
    });
    assert_eq!(app.view.settings().active_group, ["Work"]);
    app.wait();
    let chosen = line(&app, "active-group").text;
    assert_eq!(chosen, "Work");
    assert_ne!(chosen, nobody);

    // Whoever leaves without a choice comes back too, and the group stays.
    follow(&app, "active-group");
    app.press(Key::Escape);
    app.until("the settings again", |app| {
        app.view.shown() == Screen::Settings
    });
    assert_eq!(app.view.settings().active_group, ["Work"]);
}

#[test]
fn a_group_that_a_command_asks_for_still_leads_to_the_clips() {
    let app = app_with(store(&["abc"]));
    app.until("the clip", |app| app.lines() == ["abc"]);
    assert!(app.view.run_on("active-group", &app.view.marked()));
    app.until("the groups", |app| app.view.shown() == Screen::Groups);
    app.wait();
    choose_group(&app, "Work");
    app.until("the clips", |app| app.view.shown() == Screen::Clips);
    assert_eq!(app.view.settings().active_group, ["Work"]);
}

#[test]
fn steps_from_the_settings_work_on_the_marked_clip() {
    let app = app_with(store(&["  old  ", "  new  "]));
    app.until("the clips", |app| app.lines().len() == 2);
    app.select(1);
    follow(&app, "text-chain");
    name_two_steps(&app, "Mine");
    let window = app.window();
    let tools = window.global::<TextTools>();
    assert_eq!(tools.get_original().text, "  old  ");
    assert_eq!(tools.get_result().text, "OLD");
    let expected = TextChain {
        name: "Mine".into(),
        steps: vec!["trim".into(), "upper".into()],
    };
    assert_eq!(app.view.settings().text_chain, [expected]);
}

#[test]
fn steps_from_the_settings_take_the_newest_text_when_a_picture_is_marked() {
    let mut store = store(&["  old  ", "  new  "]);
    let picture = Capture {
        formats: vec![format("image/png", "not looked at")],
        ..capture("")
    };
    store.add(&picture).unwrap();
    let app = app_with(store);
    app.until("the clips", |app| app.lines().len() == 3);
    follow(&app, "text-chain");
    name_two_steps(&app, "Mine");
    let window = app.window();
    let text = window.global::<TextTools>().get_original().text;
    assert_eq!(text, "  new  ");
}

#[test]
fn steps_from_the_settings_say_when_there_is_no_text() {
    let app = app_with(store(&[]));
    follow(&app, "text-chain");
    app.until("the sentence", |app| {
        let empty = app.window().global::<TextTools>().get_empty();
        empty.starts_with("There is no clip with text yet.")
    });
}

#[test]
fn keys_per_app_open_their_own_list_and_keep_entries_the_file_cannot_read() {
    let dir = tempfile::tempdir().unwrap();
    let by_hand =
        "app_keystrokes = [{ app = 'putty.exe', paste = ['Shift+Insert'] }, { app = 42 }]";
    let path = dir.path().join("settings.toml");
    std::fs::write(&path, by_hand).unwrap();
    let loaded = Settings::load(dir.path());
    let app = App::in_dir(dir, Default::default(), store(&[]), loaded);
    app.view.on_event(HOTKEY);
    follow(&app, "app-keystrokes");
    assert_eq!(app.view.shown(), Screen::AppKeys);
    change_there(&app, "app-keystrokes");
    let saved = Settings::load(app.dir.path()).settings;
    assert!(std::fs::read_to_string(path).unwrap().contains("app = 42"));
    assert_eq!(saved.app_keystrokes[1].app, "term");
    assert_eq!(saved.app_keystrokes[0].app, "putty.exe");
    assert_eq!(saved.app_keystrokes[0].paste, ["Shift+Insert"]);
}

#[test]
fn light_or_dark_and_the_accent_say_that_a_colour_file_is_in_use() {
    let app = app_with(store(&[]));
    let held = |app: &App| ["theme", "accent"].map(|id| row(app, id).held.to_string());
    assert_eq!(held(&app), ["", ""]);
    let name_file = |path: Option<&str>| {
        let mut settings = app.view.settings();
        settings.theme_file = path.map(str::to_string);
        assert!(app.view.change_settings(settings));
        app.wait();
    };
    name_file(Some(NIGHT));
    // The screen was open all the time.
    let note = "Does nothing while “Colours from a file” is in use.";
    assert_eq!(line(&app, "accent").held, note);
    assert_eq!(held(&app), [note, note]);
    // A file that cannot be used takes nothing away.
    name_file(Some("tests/themes/there-is-none.toml"));
    assert_eq!(held(&app), ["", ""]);
}

/// On a Mac nothing on the screen opens the window then.
#[test]
fn the_hotkey_of_the_window_stays_while_the_icon_is_hidden_on_a_mac() {
    let hidden = Settings {
        tray_icon: false,
        ..sheet()
    };
    let app = App::with(store(&[]), hidden);
    app.view.on_event(HOTKEY);
    follow(&app, "hotkey");
    let window = app.window();
    let list = window.global::<KeyList>();
    let (row, before) = (list.get_marked(), app.view.settings().hotkey);
    list.invoke_remove(row.id.clone(), row.key);
    app.wait();
    let refused = window.get_notice();
    if cfg!(target_os = "macos") {
        assert_eq!(app.view.settings().hotkey, before);
        assert!(refused.starts_with("The menu bar icon is hidden"));
        // Another key takes its place at once, so that one is allowed.
        press_new_keys(&app);
        assert_ne!(app.view.settings().hotkey, before);
    } else {
        assert!(app.view.settings().hotkey.is_empty());
        assert!(refused.is_empty());
    }
}

#[test]
fn the_icon_stays_while_no_hotkey_opens_the_window_on_a_mac() {
    let without = Settings {
        hotkey: String::new(),
        ..sheet()
    };
    let app = App::with(store(&[]), without);
    app.view.open();
    let icon = row(&app, "tray-icon");
    assert!(icon.on);
    assert_eq!(icon.locked, cfg!(target_os = "macos"));
    assert_eq!(!icon.held.is_empty(), cfg!(target_os = "macos"));
}
