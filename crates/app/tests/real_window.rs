//! The window as the system has it, which the other tests cannot see. Nobody may touch the mouse or the
//! keyboard meanwhile.

#[cfg(not(any(windows, target_os = "macos")))]
fn main() {}

#[cfg(any(windows, target_os = "macos"))]
fn main() {
    real::main();
}

#[cfg(any(windows, target_os = "macos"))]
mod real {
    use hoardling::opening::{FILE, select_backend};
    use hoardling::settings::{Look, OpenAt, Settings, Theme};
    use hoardling::view::{self, View};
    use hoardling::{MainWindow, Screen};
    use hoardling_core::Store;
    use hoardling_sys::Event;
    use slint::winit_030::WinitWindowAccessor;
    use slint::winit_030::winit::dpi::{LogicalPosition, LogicalSize};
    use slint::{ComponentHandle, Timer};
    use std::fs;
    use std::future::poll_fn;
    use std::hint::black_box;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::task::Poll;
    use std::thread;
    use std::time::{Duration, Instant};

    const HOTKEY: Event = Event::Hotkey(1);

    pub fn main() {
        thread::spawn(|| {
            thread::sleep(Duration::from_secs(90));
            println!("the event loop hangs");
            std::process::exit(1);
        });
        let dir = tempfile::tempdir().unwrap();
        select_backend().unwrap();
        let folder = dir.path().to_path_buf();
        slint::spawn_local(async move {
            all(folder).await;
            slint::quit_event_loop().unwrap();
        })
        .unwrap();
        slint::run_event_loop_until_quit().unwrap();
        View::uninstall();
    }

    async fn all(dir: PathBuf) {
        tell_costs();
        let view = start(&dir);
        a_window_closed_while_it_is_made_stays_hidden(&view).await;
        println!("test a_window_closed_while_it_is_made_stays_hidden ... ok");
        it_opens_again_where_the_person_has_put_it(&view, &dir).await;
        println!("test it_opens_again_where_the_person_has_put_it ... ok");
        flags_survive_a_content_change(&view).await;
        println!("test flags_survive_a_content_change ... ok");
        a_reset_menu_is_as_low_as_its_one_sentence(&view).await;
        println!("test a_reset_menu_is_as_low_as_its_one_sentence ... ok");
    }

    /// What the system is asked before each opening.
    fn tell_costs() {
        let platform = hoardling_sys::start(|_| {}).unwrap();
        let monitors = platform.monitors();
        let mean = |ask: &dyn Fn()| {
            let start = Instant::now();
            (0..50).for_each(|_| ask());
            start.elapsed() / 50
        };
        println!(
            "monitors {:?}, pointer {:?}, caret {:?}",
            mean(&|| {
                black_box(platform.monitors());
            }),
            mean(&|| {
                black_box(platform.pointer());
            }),
            mean(&|| {
                black_box(platform.caret(&monitors));
            })
        );
    }

    fn start(dir: &Path) -> Rc<View> {
        let mut loaded = Settings::load(dir);
        loaded.settings = Settings {
            look: Look::Sheet,
            open_at: OpenAt::Last,
            on_top: true,
            stay_open: true,
            ..Settings::default()
        };
        let platform = hoardling_sys::start(|event| {
            view::post(Box::new(move |view| view.on_event(event)));
        });
        let store = Store::in_memory().unwrap();
        let view = View::new(dir, store, loaded, platform.unwrap(), view::post).unwrap();
        view.install();
        view
    }

    /// The event loop goes on meanwhile.
    async fn wait(time: Duration) {
        let end = Instant::now() + time;
        poll_fn(|context| {
            if Instant::now() >= end {
                return Poll::Ready(());
            }
            let waker = context.waker().clone();
            Timer::single_shot(Duration::from_millis(5), move || waker.wake());
            Poll::Pending
        })
        .await;
    }

    async fn rest() {
        wait(Duration::from_millis(700)).await;
    }

    fn is_visible(window: &MainWindow) -> bool {
        let visible = window.window().with_winit_window(|w| w.is_visible());
        visible.flatten().expect("a window of the system")
    }

    async fn open(view: &Rc<View>) -> MainWindow {
        let start = Instant::now();
        view.on_event(HOTKEY);
        let window = view.window().expect("an open window");
        while !window.window().has_winit_window() || !is_visible(&window) {
            assert!(start.elapsed() < Duration::from_secs(10), "it never comes");
            wait(Duration::ZERO).await;
        }
        println!("visible after {:?}", start.elapsed());
        rest().await;
        let has_keys = window.window().with_winit_window(|w| w.has_focus());
        println!("it has the keyboard: {has_keys:?}");
        window
    }

    /// In logical pixels.
    fn rect(window: &MainWindow) -> [f64; 4] {
        let rect = window.window().with_winit_window(|w| {
            let scale = w.scale_factor();
            let at = w.outer_position().unwrap().to_logical::<f64>(scale);
            let size = w.outer_size().to_logical::<f64>(scale);
            [at.x, at.y, size.width, size.height]
        });
        rect.unwrap()
    }

    fn assert_is_at(window: &MainWindow, expected: [f64; 4], when: &str) {
        let now = rect(window);
        let same = |(a, b): (f64, f64)| (a - b).abs() <= 1.0;
        let is_there = now.into_iter().zip(expected).all(same);
        assert!(is_there, "{when}: {now:?} and not {expected:?}");
    }

    async fn a_window_closed_while_it_is_made_stays_hidden(view: &Rc<View>) {
        view.on_event(HOTKEY);
        let window = view.window().expect("an open window");
        assert!(!window.window().has_winit_window(), "nothing to test");
        view.close();
        rest().await;
        // It may not have been made at all.
        let visible = window.window().with_winit_window(|w| w.is_visible());
        assert_ne!(visible.flatten(), Some(true));
    }

    async fn it_opens_again_where_the_person_has_put_it(view: &Rc<View>, dir: &Path) {
        let window = open(view).await;
        window.window().with_winit_window(|w| {
            let _ = w.request_inner_size(LogicalSize::new(900.0, 600.0));
            w.set_outer_position(LogicalPosition::new(50.0, 60.0));
        });
        rest().await;
        let there = rect(&window);
        assert_is_at(&window, [50.0, 60.0, 900.0, 600.0], "moved");
        for round in 0..3 {
            view.close();
            rest().await;
            assert!(!is_visible(&window), "closed");
            let window = open(view).await;
            assert_is_at(&window, there, &format!("opening {round}"));
        }
        let text = fs::read_to_string(dir.join(FILE)).expect("a file with the place");
        println!("kept: {text}");
        // The corner counts from the work area, which begins under the menu bar of macOS.
        let is_kept = text.starts_with("50 ") && text.contains(" 900 600 ");
        assert!(is_kept, "{text}");
        view.close();
        rest().await;
    }

    async fn flags_survive_a_content_change(view: &Rc<View>) {
        let window = open(view).await;
        check_flags(&window, true, "opened");
        view.go(Screen::Settings, "");
        rest().await;
        assert_eq!(view.shown(), Screen::Settings);
        check_flags(&window, true, "another page");
        view.go(Screen::Clips, "");
        rest().await;
        let change = |change: fn(&mut Settings)| {
            let mut settings = view.settings();
            change(&mut settings);
            view.change_settings(settings);
        };
        for look in [Look::Menu, Look::Workbench, Look::Inset] {
            let mut settings = view.settings();
            settings.look = look;
            view.change_settings(settings);
            wait(Duration::from_millis(200)).await;
            check_flags(&window, true, look.name());
        }
        change(|settings| settings.theme = Theme::Dark);
        wait(Duration::from_millis(200)).await;
        check_flags(&window, true, "another theme");
        view.close();
        rest().await;
        let window = open(view).await;
        check_flags(&window, true, "opened again");
        change(|settings| settings.on_top = false);
        rest().await;
        check_flags(&window, false, "not on top");
        view.close();
        rest().await;
    }

    /// The history is empty, and the system says only later which size the window has now.
    async fn a_reset_menu_is_as_low_as_its_one_sentence(view: &Rc<View>) {
        let mut settings = view.settings();
        settings.look = Look::Menu;
        view.change_settings(settings);
        assert!(view.run("reset-place", false));
        let window = open(view).await;
        let [.., low] = rect(&window);
        assert!(low < 300.0, "nothing to test, it is {low} high");
        assert!(view.run("reset-place", false));
        rest().await;
        let [.., now] = rect(&window);
        assert!((now - low).abs() <= 1.0, "it is {now} high and not {low}");
        view.close();
    }

    #[cfg(windows)]
    fn check_flags(window: &MainWindow, on_top: bool, when: &str) {
        use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            GWL_EXSTYLE, GetWindowLongW, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        };

        let handle = window.window().with_winit_window(|w| {
            let RawWindowHandle::Win32(handle) = w.window_handle().unwrap().as_raw() else {
                panic!("no window of Windows");
            };
            handle.hwnd.get()
        });
        let hwnd = HWND(handle.unwrap() as *mut _);
        // SAFETY: plain query.
        let style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        let has = |flag: u32| style & flag != 0;
        assert!(has(WS_EX_TOOLWINDOW.0), "{when}: it is in the taskbar");
        assert!(!has(WS_EX_APPWINDOW.0), "{when}: it is in the taskbar");
        assert_eq!(has(WS_EX_TOPMOST.0), on_top, "{when}: on top");
    }

    // `crates/sys/tests/window.rs` looks at the level. Nothing in winit writes it again.
    #[cfg(target_os = "macos")]
    fn check_flags(window: &MainWindow, _: bool, when: &str) {
        assert!(is_visible(window), "{when}");
    }
}
