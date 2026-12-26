//! Where the window opens, and what is kept of its place, on two monitors that are made up.

mod desk;

use desk::*;
use hoardling::MainWindow;
use hoardling::cli::Command;
use hoardling::opening::FILE;
use hoardling::settings::{Look, OpenAt, Settings};
use hoardling::view::View;
use hoardling_core::Store;
use hoardling_sys::Blocked;
use hoardling_sys::fake::Fake;
use hoardling_sys::place::{Monitor, Native, Point, Rect};
use i_slint_backend_testing::mock_elapsed_time;
use slint::ComponentHandle;
use slint::platform::Key;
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
    app.view.place().expect("a place")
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
    assert_eq!(again.place(), Some(Rect::new(-1900.0, 10.0, 832.0, 520.0)));
    again.close();
    point_at(&app.fake, ON_MAIN);
    again.on_event(HOTKEY);
    assert_eq!(again.place(), Some(Rect::new(50.0, 60.0, 900.0, 600.0)));
    assert_eq!(size_of(&again.window().unwrap()), (900, 600));
}

#[test]
fn a_place_on_a_monitor_that_is_gone_is_not_used() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(FILE), "20 10 900 600 left\n").unwrap();
    let fake = fake();
    fake.plug_in(monitors()[..1].to_vec());
    point_at(&fake, ON_LEFT);
    let view = started_again(dir.path(), &fake);
    view.on_event(HOTKEY);
    assert_eq!(view.place(), Some(Rect::new(544.0, 260.0, 832.0, 520.0)));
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
    drag(&app, 770.0, 290.0, 380.0, 120.0);
    assert_eq!(written(&app), "menu 770 290 380 460 main\n");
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
fn a_window_that_is_open_stays_where_it_is() {
    let app = app(at(OpenAt::Pointer));
    app.view.on_event(HOTKEY);
    let there = place(&app);
    point_at(&app.fake, ON_LEFT);
    app.view.on_focus(false);
    app.answer(Command::Show).unwrap();
    assert_eq!(place(&app), there);
}
