//! Where the window opens and what is kept of its place, on two monitors that are made up, and what
//! happens while it stays open.

mod desk;

use desk::*;
use hoardling::cli::Command;
use hoardling::hotkeys::Press;
use hoardling::opening::FILE;
use hoardling::settings::{HotkeyAgain, Look, OpenAt, Settings};
use hoardling::view::View;
use hoardling::{MainWindow, Screen, Start};
use hoardling_core::Store;
use hoardling_sys::fake::Fake;
use hoardling_sys::place::{Monitor, Native, Point, Rect};
use hoardling_sys::{Blocked, Platform};
use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, Global};
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

const ON_MAIN: (f64, f64) = (500.0, 300.0);
const ON_LEFT: (f64, f64) = (-1500.0, 300.0);

fn monitors() -> Vec<Monitor<Native>> {
    let monitor = |name: &str, x| Monitor {
        name: name.into(),
        area: Rect::new(x, 0.0, 1920.0, 1080.0),
        work: Rect::new(x, 0.0, 1920.0, 1040.0),
        scale: 1.0,
    };
    vec![monitor("main", 0.0), monitor("left", -1920.0)]
}

fn fake() -> Fake {
    let fake = Fake::default();
    fake.plug_in(monitors());
    point_at(&fake, ON_MAIN);
    fake
}

fn point_at(fake: &Fake, (x, y): (f64, f64)) {
    fake.point_at(Point::new(x, y));
}

fn at(open_at: OpenAt) -> Settings {
    Settings { open_at, ..sheet() }
}

fn app(settings: Settings) -> App {
    App::on(fake(), Store::in_memory().unwrap(), settings)
}

fn place(app: &App) -> Rect<Native> {
    app.view.window_place().expect("a place")
}

fn size_of(window: &MainWindow) -> (u32, u32) {
    let size = window.window().size();
    (size.width, size.height)
}

/// The person drags the window there, or one of its edges.
fn drag(app: &App, x: f64, y: f64, width: f64, height: f64) {
    app.view.on_moved_window(Rect::new(x, y, width, height));
}

/// What is written of the place, once that has happened.
fn written(app: &App) -> String {
    mock_elapsed_time(Duration::from_millis(500));
    let file = app.dir.path().join(FILE);
    app.until("the file", |_| file.exists());
    fs::read_to_string(file).unwrap()
}

fn is_written(app: &App) -> bool {
    app.dir.path().join(FILE).exists()
}

fn started_again(dir: &Path, fake: &Fake) -> Rc<View> {
    let mut loaded = Settings::load(Path::new("no such folder"));
    loaded.settings = at(OpenAt::Last);
    let store = Store::in_memory().unwrap();
    View::new(dir, store, loaded, Box::new(fake.clone()), |_| {}).unwrap()
}

#[test]
fn the_window_opens_where_the_setting_says() {
    let app = app(at(OpenAt::Caret));
    app.fake.type_at(Some(Rect::new(100.0, 200.0, 1.0, 20.0)));
    app.view.on_event(HOTKEY);
    assert_eq!(place(&app), Rect::new(100.0, 220.0, 832.0, 520.0));
    assert_eq!(size_of(&app.window()), (832, 520));

    app.view.close();
    app.fake.type_at(None);
    app.view.on_event(HOTKEY);
    assert_eq!(place(&app), Rect::new(500.0, 300.0, 832.0, 520.0));
}

#[test]
fn place_is_kept_per_monitor() {
    let app = app(at(OpenAt::Last));
    app.view.on_event(HOTKEY);
    drag(&app, 50.0, 60.0, 900.0, 600.0);
    assert_eq!(written(&app), "50 60 900 600 main\n");
    app.view.close();

    point_at(&app.fake, ON_LEFT);
    app.view.on_event(HOTKEY);
    assert_eq!(size_of(&app.window()), (832, 520));
    drag(&app, -1900.0, 10.0, 832.0, 520.0);
    app.view.close();
    fs::remove_file(app.dir.path().join(FILE)).unwrap();
    assert_eq!(written(&app), "50 60 900 600 main\n20 10 832 520 left\n");

    let again = started_again(app.dir.path(), &app.fake);
    again.on_event(HOTKEY);
    assert_eq!(
        again.window_place(),
        Some(Rect::new(-1900.0, 10.0, 832.0, 520.0))
    );
    again.close();
    point_at(&app.fake, ON_MAIN);
    again.on_event(HOTKEY);
    assert_eq!(
        again.window_place(),
        Some(Rect::new(50.0, 60.0, 900.0, 600.0))
    );
    assert_eq!(size_of(&again.window().unwrap()), (900, 600));
}

#[test]
fn a_place_on_a_monitor_that_is_gone_is_not_used() {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(FILE), "20 10 900 600 left\n").unwrap();
    let fake = fake();
    fake.plug_in(monitors()[..1].to_vec());
    point_at(&fake, ON_LEFT);
    let view = started_again(dir.path(), &fake);
    view.on_event(HOTKEY);
    assert_eq!(
        view.window_place(),
        Some(Rect::new(544.0, 260.0, 832.0, 520.0))
    );
}

#[test]
fn hiding_writes_no_file() {
    let app = app(at(OpenAt::Last));
    app.view.on_event(HOTKEY);
    app.view.close();
    mock_elapsed_time(Duration::from_secs(1));
    app.wait();
    assert!(!is_written(&app), "nobody has moved it");

    app.view.on_event(HOTKEY);
    drag(&app, 50.0, 60.0, 900.0, 600.0);
    app.view.close();
    app.wait();
    assert!(!is_written(&app));
    // It opens there even before that.
    app.view.on_event(HOTKEY);
    assert_eq!(place(&app), Rect::new(50.0, 60.0, 900.0, 600.0));
    app.view.close();
    assert_eq!(written(&app), "50 60 900 600 main\n");
}

#[test]
fn the_end_does_not_wait_for_the_window_to_rest() {
    let app = app(at(OpenAt::Last));
    app.view.on_event(HOTKEY);
    drag(&app, 50.0, 60.0, 900.0, 600.0);
    app.view.quit();
    app.until("the file", is_written);
}

/// The computer shuts down, or an installer closes the program.
#[test]
fn a_place_is_kept_if_the_session_ends_at_once() {
    for end in [View::finish, View::make_way_at_once] {
        let app = app(at(OpenAt::Last));
        app.view.on_event(HOTKEY);
        drag(&app, 50.0, 60.0, 900.0, 600.0);
        end(&app.view);
        let file = fs::read_to_string(app.dir.path().join(FILE));
        assert_eq!(file.unwrap_or_default(), "50 60 900 600 main\n");
    }
}

#[test]
fn a_paste_that_fails_brings_the_window_back_to_where_it_was() {
    let app = app(at(OpenAt::Caret));
    app.fake.block(Blocked::NoTarget);
    app.view.on_event(HOTKEY);
    app.copy("one");
    app.until("the copy", |app| app.lines() == ["one"]);
    let fail = |app: &App| {
        app.press(Key::Return);
        assert!(!app.view.is_open());
        app.until("the reason", |app| app.view.is_open());
        app.until("the rows", |app| app.lines() == ["one"]);
    };
    let moved = Rect::new(50.0, 60.0, 900.0, 600.0);
    app.view.on_moved_window(moved);
    app.fake.type_at(Some(Rect::new(700.0, 400.0, 1.0, 20.0)));
    fail(&app);
    assert_eq!(place(&app), moved);
    fail(&app);
    assert_eq!(place(&app), moved);

    app.fake.plug_in(monitors()[..1].to_vec());
    fail(&app);
    assert_eq!(place(&app), Rect::new(700.0, 420.0, 900.0, 600.0));
}

#[test]
fn a_size_that_the_app_chose_is_not_kept() {
    let app = app(Settings {
        look: Look::Menu,
        ..at(OpenAt::Last)
    });
    app.view.on_event(HOTKEY);
    app.until("no rows", |app| !app.window().get_loading());
    assert_eq!(size_of(&app.window()), (380, 120), "an empty history");
    drag(&app, 700.0, 200.0, 380.0, 120.0);
    assert_eq!(written(&app), "menu 700 200 380 460 main\n");
}

#[test]
fn a_new_look_stays_at_its_corner_and_on_the_screen() {
    let app = app(at(OpenAt::Last));
    app.view.on_event(HOTKEY);
    drag(&app, 1000.0, 500.0, 832.0, 520.0);
    let look = |look| {
        app.view.change_settings(Settings {
            look,
            ..app.view.settings()
        });
        place(&app)
    };
    assert_eq!(look(Look::Menu), Rect::new(1000.0, 500.0, 380.0, 460.0));
    assert_eq!(
        look(Look::Workbench),
        Rect::new(1000.0, 500.0, 860.0, 528.0)
    );
    drag(&app, 1500.0, 560.0, 380.0, 460.0);
    look(Look::Menu);
    assert_eq!(
        look(Look::Workbench),
        Rect::new(1060.0, 512.0, 860.0, 528.0)
    );
    assert!(written(&app).starts_with("1000 500 832 520 main\n"));
}

#[test]
fn reset_puts_the_window_in_the_middle_and_forgets_its_place() {
    let app = app(at(OpenAt::Last));
    app.view.on_event(HOTKEY);
    drag(&app, 50.0, 60.0, 900.0, 600.0);
    written(&app);
    assert!(app.view.run("reset-place", false));
    let middle = Rect::new(544.0, 260.0, 832.0, 520.0);
    assert_eq!(place(&app), middle);
    assert_eq!(size_of(&app.window()), (832, 520));
    app.until("nothing kept", |app| {
        fs::read_to_string(app.dir.path().join(FILE))
            .unwrap()
            .is_empty()
    });

    // By a hotkey, while it is closed.
    drag(&app, 50.0, 60.0, 900.0, 600.0);
    app.view.close();
    assert!(app.view.run("reset-place", false));
    app.view.on_event(HOTKEY);
    assert_eq!(place(&app), middle);
}

#[test]
fn reset_leaves_the_menu_of_an_empty_history_as_low_as_it_was() {
    let app = app(Settings {
        look: Look::Menu,
        ..at(OpenAt::Last)
    });
    app.view.on_event(HOTKEY);
    app.until("the low menu", |app| size_of(&app.window()).1 < 460);
    let low = size_of(&app.window());
    assert!(app.view.run("reset-place", false));
    assert_eq!(size_of(&app.window()).1, 460);
    app.until("it to be low again", |app| size_of(&app.window()) == low);
    drag(&app, 50.0, 60.0, low.0.into(), low.1.into());
    app.view.close();
    app.view.on_event(HOTKEY);
    assert_eq!(place(&app).height, 460.0, "nobody has chosen the low one");
}

/// The program was started with a double click there.
#[test]
fn the_first_start_fits_on_the_screen_at_every_step_and_leaves_no_size_behind() {
    for look in [Look::Menu, Look::Workbench] {
        let app = app(Settings::default());
        point_at(&app.fake, (1500.0, 900.0));
        app.view.first_start();
        app.view.open();
        let stands = |size: (u32, u32), step: &str| {
            assert_eq!(size_of(&app.window()), size, "{step}");
            let place = place(&app);
            let (width, height) = (f64::from(size.0), f64::from(size.1));
            assert_eq!((place.width, place.height), (width, height), "{step}");
            assert!(place.right() <= 1920.0, "{step}: {place:?}");
            assert!(place.bottom() <= 1040.0, "{step}: {place:?}");
        };
        stands((800, 550), "the keys");
        app.press(Key::Return);
        stands((1120, 686), "the looks");

        drag(&app, 300.0, 200.0, 1120.0, 686.0);
        mock_elapsed_time(Duration::from_millis(500));
        let window = app.window();
        let start = Start::get(&window);
        // As they stand in the page.
        start.invoke_choose_look(if look == Look::Menu { 1 } else { 5 });
        start.invoke_start();
        app.until("the clips", |app| {
            app.view.shown() == Screen::Clips && size_of(&app.window()).0 < 1120
        });
        assert_eq!(app.view.settings().look, look);
        app.view.close();
        mock_elapsed_time(Duration::from_millis(500));
        app.wait();
        assert!(!is_written(&app), "nobody has chosen a size");
    }
}

#[test]
fn a_window_that_is_open_stays_where_it_is() {
    let app = app(at(OpenAt::Pointer));
    app.view.on_event(HOTKEY);
    let there = place(&app);
    point_at(&app.fake, ON_LEFT);
    app.view.on_focus(false);
    app.answer(Command::Show).unwrap();
    assert_eq!(place(&app), there);
}

/// Open on two clips, the newest one on top.
fn with_two_clips(settings: Settings) -> App {
    let app = app(settings);
    app.view.on_event(HOTKEY);
    for (n, text) in ["one", "two"].into_iter().enumerate() {
        app.copy(text);
        app.until("the copy", |app| app.lines().len() == n + 1);
    }
    app.select(0);
    app
}

fn staying() -> App {
    with_two_clips(Settings {
        stay_open: true,
        ..sheet()
    })
}

/// The person clicks into this app.
fn go_to(app: &App, other: u32) {
    app.fake.put_in_front(Some(other));
    let window = app.window();
    app.view.on_focus(false);
    window
        .window()
        .dispatch_event(WindowEvent::WindowActiveChanged(false));
    app.view.on_front();
    app.wait();
}

#[test]
fn esc_closes_a_window_that_stays_open() {
    let app = staying();
    go_to(&app, 2);
    assert!(app.view.is_open());
    app.view.on_focus(true);
    app.type_text("tw");
    app.press(Key::Escape);
    assert!(app.view.is_open());
    app.press(Key::Escape);
    assert!(!app.view.is_open());
}

#[test]
fn the_hotkey_brings_a_window_that_stays_open_to_the_front_and_closes_it() {
    let app = staying();
    go_to(&app, 2);
    app.view.on_event(HOTKEY);
    assert!(app.view.is_open());
    assert_eq!(app.fake.calls().last(), Some(&"come_forward"));
    app.view.on_event(HOTKEY);
    assert!(!app.view.is_open());
}

#[test]
fn the_command_list_stays_open_too() {
    let app = staying();
    app.press('>');
    app.until("the commands", |app| app.view.shown() == Screen::Commands);
    go_to(&app, 2);
    assert_eq!(app.view.shown(), Screen::Commands);
    assert!(app.view.is_open());
}

#[test]
fn a_paste_leaves_the_window_open() {
    let app = staying();
    app.press(Key::DownArrow);
    app.press(Key::Return);
    app.until("the paste", |app| app.fake.calls().ends_with(&["paste"]));
    assert!(app.view.is_open());
    assert_eq!(app.calls("come_forward"), ["give_way", "write", "paste"]);
    assert_eq!(app.lines().len(), 2);

    app.fake.block(Blocked::NotInFront);
    app.press(Key::Return);
    app.until("the reason", |app| !app.window().get_notice().is_empty());
    assert!(!app.calls("paste").contains(&"come_forward"));
}

#[test]
fn target_follows_the_app_used_last() {
    let app = staying();
    let first = app.fake.target();
    go_to(&app, 2);
    let second = app.fake.target();
    assert_ne!(second, first);
    app.fake.put_in_front(Some(3));
    app.view.on_front();
    assert!(![first, second].contains(&app.fake.target()));

    app.view.change_settings(sheet());
    app.view.on_focus(true);
    let window = app.window();
    window
        .window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    settle();
    go_to(&app, 4);
    assert!(!app.view.is_open());
    assert_eq!(app.fake.calls().last(), Some(&"give_way"));
}

#[test]
fn stay_open_is_shown_in_every_look() {
    let app = staying();
    let marks = |app: &App| {
        settle();
        ElementHandle::find_by_accessible_label(&app.window(), "Stay open").count()
    };
    for look in Look::ALL {
        let with = |stay_open| Settings {
            look,
            stay_open,
            ..Settings::default()
        };
        app.view.change_settings(with(true));
        assert_eq!(marks(&app), 1, "{}", look.name());
        app.view.change_settings(with(false));
        assert_eq!(marks(&app), 0, "{}", look.name());
    }
}

#[test]
fn on_top_counts_for_the_open_window_and_leaves_the_keyboard_alone() {
    let app = with_two_clips(Settings {
        on_top: false,
        ..sheet()
    });
    assert_eq!(app.fake.is_on_top(), Some(false));
    app.view.change_settings(Settings {
        on_top: true,
        ..sheet()
    });
    assert_eq!(app.fake.is_on_top(), Some(true));
    assert!(app.calls("come_forward").contains(&"stay_on_top"));
    app.view.close();
    app.view.on_event(HOTKEY);
    assert_eq!(app.fake.is_on_top(), Some(true));
}

fn stepping(look: Look, hotkey: &str) -> App {
    with_two_clips(Settings {
        look,
        hotkey: hotkey.into(),
        hotkey_again: HotkeyAgain::Next,
        ..Settings::default()
    })
}

/// The key with Alt and Shift.
fn press_with_shift(app: &App, code: &str) {
    let press = Press {
        code,
        alt: true,
        shift: true,
        ..Press::default()
    };
    app.hold(Key::Alt);
    app.hold(Key::Shift);
    app.view.on_press(press, false);
    app.press('V');
    for key in [Key::Alt, Key::Shift] {
        let text = key.into();
        let window = app.window();
        window
            .window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    }
}

#[test]
fn the_hotkey_steps_through_the_clips_and_shift_goes_back() {
    for look in [Look::Menu, Look::Still] {
        let app = stepping(look, "Alt+V");
        for line in ["one", "one"] {
            app.view.on_event(HOTKEY);
            settle();
            assert_eq!(app.selected_line(), line, "{}", look.name());
        }
        press_with_shift(&app, "KeyV");
        assert_eq!(app.selected_line(), "two", "{}", look.name());
        assert_eq!(app.window().get_query(), "");
        app.press(Key::Escape);
        assert!(!app.view.is_open());
    }
}

/// Windows can leave the keyboard to the app in front.
#[test]
fn the_hotkey_tries_again_if_the_window_did_not_get_the_keyboard() {
    let app = stepping(Look::Menu, "Alt+V");
    app.view.close();
    app.fake.refuse("come_forward");
    app.view.on_event(HOTKEY);
    app.until("the clips", |app| app.lines().len() == 2);
    app.fake.refuse_nothing();
    let tries = |app: &App| {
        let calls = app.fake.calls();
        calls.iter().filter(|call| **call == "come_forward").count()
    };
    let before = tries(&app);
    app.view.on_event(HOTKEY);
    assert_eq!(tries(&app), before + 1);
    assert_eq!(app.selected_line(), "two", "it did not step");
    app.view.on_event(HOTKEY);
    assert_eq!(app.selected_line(), "one");
}

#[test]
fn shift_goes_back_only_with_the_hotkey_and_the_choice() {
    let app = stepping(Look::Menu, "Alt+V");
    app.select(1);
    press_with_shift(&app, "KeyB");
    assert_eq!(app.selected_line(), "one");
    app.view.change_settings(Settings {
        look: Look::Menu,
        hotkey: "Alt+V".into(),
        ..Settings::default()
    });
    press_with_shift(&app, "KeyV");
    assert_eq!(app.selected_line(), "one");
}

#[test]
fn the_hotkey_closes_other_screens_even_if_it_steps() {
    let app = stepping(Look::Menu, "Alt+V");
    app.press('>');
    app.until("the commands", |app| app.view.shown() == Screen::Commands);
    app.view.on_event(HOTKEY);
    assert!(!app.view.is_open());
}
