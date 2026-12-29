mod desk;
use desk::*;
use hoardling::settings::{Look, Settings};
use hoardling::{Screen, Start, hotkeys::Press};
use hoardling_sys::Event;
use slint::{ComponentHandle, platform::Key};

fn setup() -> App {
    let app = App::with(
        hoardling_core::Store::in_memory().unwrap(),
        Settings {
            hotkey: String::new(),
            ..Default::default()
        },
    );
    app.view.first_start();
    app.view.open();
    assert_eq!(app.view.shown(), Screen::Start);
    assert!(app.fake.hotkeys().is_empty());
    app
}

#[test]
fn two_enters_accept_the_suggestion() {
    let app = setup();
    app.press(Key::Return);
    assert!(app.window().global::<Start>().get_choosing());
    app.press(Key::Return);
    assert_eq!(
        Settings::load(app.dir.path()).settings.hotkey,
        "Alt+Shift+V"
    );
    assert_eq!(app.fake.hotkeys().len(), 1);
    let (loaded, first) = Settings::for_start(app.dir.path());
    assert!(!first);
    let reopened = App::loaded(
        Default::default(),
        hoardling_core::Store::in_memory().unwrap(),
        loaded,
    );
    reopened.view.open();
    assert_eq!(reopened.view.shown(), Screen::Clips);
    assert_eq!(reopened.fake.hotkeys().len(), 1);
}

#[test]
fn a_trial_is_released_and_nothing_is_saved_when_closed() {
    let app = setup();
    let w = app.window();
    let start = w.global::<Start>();
    start.invoke_use_shortcut(false);
    assert_eq!(app.fake.hotkeys().len(), 1);
    start.invoke_back();
    assert!(!start.get_choosing());
    assert!(app.fake.hotkeys().is_empty());
    start.invoke_use_shortcut(false);
    app.view.close();
    assert!(app.fake.hotkeys().is_empty());
    assert!(!app.dir.path().join("settings.toml").exists());
    assert_eq!(start.get_front().size().width, 0);
    app.view.open();
    app.until("setup again", |a| {
        a.view.is_open() && a.view.shown() == Screen::Start
    });
    app.window().global::<Start>().invoke_no_shortcut();
    app.window().global::<Start>().invoke_start();
    assert!(Settings::load(app.dir.path()).settings.hotkey.is_empty());
}

/// Goes to the import. While it is open, no key is taken and nothing is on the disk.
fn import(app: &App) {
    app.window().global::<Start>().invoke_import_ditto();
    app.until("the import", |a| a.view.shown() == Screen::Transfer);
    app.wait();
    assert!(app.fake.hotkeys().is_empty());
    assert!(!is_saved(app));
}

fn leave_the_import(app: &App) {
    app.press(Key::Escape);
    app.until("the first page", |a| a.view.shown() == Screen::Start);
    app.wait();
    assert!(!is_saved(app));
}

fn is_saved(app: &App) -> bool {
    app.dir.path().join("settings.toml").exists()
}

#[test]
fn the_import_keeps_what_was_chosen_before_it() {
    let app = setup();
    let w = app.window();
    let start = w.global::<Start>();
    start.invoke_use_shortcut(false);
    start.invoke_choose_look(5);
    start.invoke_choose_slips(true);
    start.invoke_set_login(true);
    import(&app);
    leave_the_import(&app);
    assert!(start.get_choosing());
    assert_eq!(start.get_look(), 5);
    assert!(start.get_slips() && start.get_login());
    assert_eq!(app.fake.hotkeys().len(), 1);

    start.invoke_start();
    app.until("the clips", |a| a.view.shown() == Screen::Clips);
    let saved = || Settings::load(app.dir.path()).settings;
    assert_eq!(saved().hotkey, "Alt+Shift+V");
    assert_eq!(saved().look, Look::Workbench);
    assert!(saved().paper_slips && saved().autostart);
    assert_eq!(app.fake.hotkeys().len(), 1);
    // From now on a change is saved at once.
    let mut settings = app.view.settings();
    settings.stay_open = true;
    assert!(app.view.change_settings(settings));
    assert!(saved().stay_open && saved().paper_slips);
}

#[test]
fn whoever_wants_no_shortcut_is_not_asked_again_after_the_import() {
    let app = setup();
    let w = app.window();
    let start = w.global::<Start>();
    start.invoke_no_shortcut();
    import(&app);
    leave_the_import(&app);
    assert!(start.get_choosing());
    start.invoke_start();
    assert!(app.view.settings().hotkey.is_empty() && app.fake.hotkeys().is_empty());
    assert!(is_saved(&app));
}

#[test]
fn keys_that_are_taken_during_the_import_are_chosen_again() {
    let app = setup();
    let w = app.window();
    let start = w.global::<Start>();
    start.invoke_use_shortcut(false);
    start.invoke_choose_look(5);
    import(&app);
    app.fake.refuse("set_hotkey");
    leave_the_import(&app);
    assert!(!start.get_choosing());
    assert!(!start.get_error().is_empty());
    app.fake.refuse_nothing();
    chord(&app, false);
    assert!(start.get_choosing());
    assert_eq!(start.get_look(), 5);
    start.invoke_start();
    let saved = Settings::load(app.dir.path()).settings;
    assert_eq!(
        (saved.look, &*saved.hotkey),
        (Look::Workbench, "Ctrl+Alt+V")
    );
}

#[test]
fn nothing_is_left_when_hoardling_ends_during_the_import() {
    let app = setup();
    let w = app.window();
    let start = w.global::<Start>();
    start.invoke_use_shortcut(false);
    start.invoke_choose_look(5);
    start.invoke_choose_slips(true);
    import(&app);
    // What a new start finds in the folder.
    let (loaded, first) = Settings::for_start(app.dir.path());
    assert!(first);
    let untouched = Settings {
        hotkey: String::new(),
        ..Settings::default()
    };
    assert_eq!(loaded.settings, untouched);
}

#[test]
fn until_start_no_other_screen_opens() {
    let app = setup();
    for screen in [Screen::Settings, Screen::Clips, Screen::Keys, Screen::Look] {
        app.view.go(screen, "");
        app.wait();
        assert_eq!(app.view.shown(), Screen::Start, "{screen:?}");
    }
    import(&app);
    app.view.go(Screen::Settings, "");
    app.wait();
    assert_eq!(app.view.shown(), Screen::Transfer);
    // Closed there, it opens on the first page.
    app.view.close();
    app.view.open();
    app.until("the first page", |a| {
        a.view.is_open() && a.view.shown() == Screen::Start
    });
}

#[test]
fn opening_the_app_again_leads_to_the_first_page_until_start() {
    let app = setup();
    import(&app);
    app.view.close();
    app.view.on_event(Event::OpenedAgain);
    app.until("the first page", |a| {
        a.view.is_open() && a.view.shown() == Screen::Start
    });
    assert!(!is_saved(&app));
}

fn chord(app: &App, win: bool) {
    let press = Press {
        code: "KeyV",
        typed: "v",
        virtual_key: None,
        meta: win,
        alt: !win,
        ctrl: !win,
        shift: false,
    };
    assert!(app.view.on_press(press, false));
    app.view.on_release("KeyV");
}

#[test]
fn taken_keys_can_be_retried() {
    let app = setup();
    app.fake.refuse("set_hotkey");
    chord(&app, false);
    let w = app.window();
    let start = w.global::<Start>();
    assert!(!start.get_error().is_empty());
    assert!(!start.get_choosing());
    app.fake.refuse_nothing();
    chord(&app, false);
    assert!(start.get_choosing());
    start.invoke_start();
    assert_eq!(app.view.settings().hotkey, "Ctrl+Alt+V");
}

#[cfg(not(target_os = "macos"))]
#[test]
fn win_v_requires_confirmation_and_success() {
    let app = setup();
    let w = app.window();
    let start = w.global::<Start>();
    chord(&app, true);
    assert!(start.get_takeover());
    assert!(app.fake.hotkeys().is_empty());
    app.fake.refuse("set_hotkey");
    start.invoke_use_shortcut(false);
    assert!(!start.get_choosing());
    app.fake.refuse_nothing();
    chord(&app, true);
    start.invoke_use_shortcut(false);
    assert!(start.get_choosing());
    start.invoke_start();
    assert!(app.view.settings().win_v);
}

/// While the import is open, Windows has its key back. So it does after a first start that ended there.
#[cfg(not(target_os = "macos"))]
#[test]
fn win_v_is_given_back_during_the_import() {
    let app = setup();
    let given_back = || {
        let calls = app.fake.calls();
        calls
            .iter()
            .filter(|call| **call == "give_back_win_v")
            .count()
    };
    assert_eq!(given_back(), 1);
    let w = app.window();
    let start = w.global::<Start>();
    chord(&app, true);
    start.invoke_use_shortcut(false);
    assert!(start.get_choosing());
    import(&app);
    assert_eq!(given_back(), 2);
    leave_the_import(&app);
    assert!(start.get_choosing());
    assert!(app.fake.hotkeys().values().eq(["Win+V"]));
    start.invoke_start();
    let saved = Settings::load(app.dir.path()).settings;
    assert!(saved.win_v && saved.hotkey.is_empty());
}

#[test]
fn a_mouse_can_finish_without_a_shortcut() {
    use slint::platform::{PointerEventButton, WindowEvent};
    let app = setup();
    let w = app.window();
    let click = |x, y| {
        let position = slint::LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        for e in [
            WindowEvent::PointerMoved { position },
            WindowEvent::PointerPressed { position, button },
            WindowEvent::PointerReleased { position, button },
        ] {
            w.window().dispatch_event(e);
        }
        settle();
    };
    app.resize(800, 550);
    click(400., 478.);
    assert!(w.global::<Start>().get_choosing());
    app.resize(1120, 686);
    click(1000., 620.);
    assert!(app.dir.path().join("settings.toml").is_file());
    assert!(app.fake.hotkeys().is_empty());
}

#[test]
fn look_writes_immediately_and_escape_restores_the_accent() {
    let app = App::new();
    app.view.go(Screen::Look, "");
    let w = app.window();
    let start = w.global::<Start>();
    start.invoke_choose_look(4);
    start.invoke_choose_slips(true);
    start.invoke_remember_accent();
    start.invoke_choose_accent(2);
    let read = || Settings::load(app.dir.path()).settings;
    assert!(read().paper_slips);
    assert_eq!(
        read().accent,
        hoardling::settings::Accent::Colour("teal".into())
    );
    start.invoke_restore_accent();
    assert_eq!(read().accent, hoardling::settings::Accent::Default);
    app.view.close();
    assert_eq!(start.get_front().size().width, 0);
}
