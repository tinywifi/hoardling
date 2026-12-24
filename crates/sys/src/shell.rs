use crate::{Error, Event};
use global_hotkey::hotkey::{HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::cell::RefCell;
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const ICON_SIZE: u32 = 32;

// Both crates take a global `Send + Sync` handler, but the OS calls it from the
// message loop of the thread that created the manager. The callback is `Rc`,
// so it lives in a thread local and the handler is a plain function that looks
// it up. Called from any other thread it finds nothing and drops the event.
thread_local! {
    static ROUTER: RefCell<Option<Router>> = const { RefCell::new(None) };
}

static CLAIMED: AtomicBool = AtomicBool::new(false);

struct Router {
    on_event: Rc<dyn Fn(Event)>,
    hotkeys: Rc<RefCell<HashMap<u32, HotKey>>>,
    open: MenuId,
    pause: MenuId,
    quit: MenuId,
}

struct Claim;

impl Claim {
    fn take() -> Result<Claim, Error> {
        if CLAIMED.swap(true, Ordering::AcqRel) {
            return Err(Error::Os("the shell is already running".into()));
        }
        Ok(Claim)
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        CLAIMED.store(false, Ordering::Release);
    }
}

pub struct Shell {
    manager: GlobalHotKeyManager,
    hotkeys: Rc<RefCell<HashMap<u32, HotKey>>>,
    tray: TrayIcon,
    pause_item: CheckMenuItem,
    _claim: Claim,
}

impl Shell {
    /// Call on the main thread once its event loop is running, and keep the
    /// loop running: it delivers the events. Only one `Shell` can exist at a
    /// time. Do not drop it from inside the callback for a tray click. The
    /// callback runs on the loop's stack, so it should only post the event.
    pub fn new(on_event: Rc<dyn Fn(Event)>) -> Result<Shell, Error> {
        let claim = Claim::take()?;
        // The hotkey and tray crates accept a handler once per process; an
        // event that arrives before it is set switches them to a channel for
        // good. So install first, and leave these plain fns installed for the
        // life of the process. Without a router they drop the event.
        GlobalHotKeyEvent::set_event_handler(Some(on_hotkey));
        MenuEvent::set_event_handler(Some(Arc::new(on_menu)));
        TrayIconEvent::set_event_handler(Some(on_tray));
        let manager = GlobalHotKeyManager::new().map_err(|e| Error::Os(e.to_string()))?;
        let hotkeys = Rc::new(RefCell::new(HashMap::new()));

        let open = MenuItem::new("Open", true, None);
        let pause_item = CheckMenuItem::new("Pause recording", true, false, None);
        let quit = MenuItem::new("Quit", true, None);
        let menu = Menu::with_items(&[&open, &pause_item, &PredefinedMenuItem::separator(), &quit])
            .map_err(os_error)?;
        let tray = build_tray(menu)?;

        ROUTER.with(|router| {
            *router.borrow_mut() = Some(Router {
                on_event,
                hotkeys: hotkeys.clone(),
                open: open.id().clone(),
                pause: pause_item.id().clone(),
                quit: quit.id().clone(),
            });
        });
        Ok(Shell {
            manager,
            hotkeys,
            tray,
            pause_item,
            _claim: claim,
        })
    }

    pub fn set_paused(&self, on: bool) {
        self.pause_item.set_checked(on);
        if let Ok(icon) = make_icon(on) {
            let _ = set_tray_icon(&self.tray, icon);
        }
    }

    pub fn set_hotkey(&self, id: u32, keys: &str) -> Result<(), Error> {
        let hotkey = parse_hotkey(keys)?;
        {
            let hotkeys = self.hotkeys.borrow();
            if hotkeys
                .get(&id)
                .is_some_and(|held| held.id() == hotkey.id())
            {
                return Ok(());
            }
            if hotkeys.values().any(|held| held.id() == hotkey.id()) {
                return Err(Error::Hotkey(keys.to_string()));
            }
        }
        self.manager
            .register(hotkey)
            .map_err(|_| Error::Hotkey(keys.to_string()))?;
        let old = self.hotkeys.borrow_mut().insert(id, hotkey);
        if let Some(old) = old {
            let _ = self.manager.unregister(old);
        }
        Ok(())
    }

    pub fn clear_hotkey(&self, id: u32) {
        let old = self.hotkeys.borrow_mut().remove(&id);
        if let Some(old) = old {
            let _ = self.manager.unregister(old);
        }
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        let held: Vec<HotKey> = self.hotkeys.borrow_mut().drain().map(|(_, k)| k).collect();
        for hotkey in held {
            let _ = self.manager.unregister(hotkey);
        }
        // The callback goes with it, once nothing is borrowed any more.
        drop(ROUTER.take());
    }
}

fn on_hotkey(event: GlobalHotKeyEvent) {
    if event.state() != HotKeyState::Pressed {
        return;
    }
    dispatch(|router| {
        let hotkeys = router.hotkeys.borrow();
        let (id, _) = hotkeys.iter().find(|(_, key)| key.id() == event.id())?;
        Some(Event::Hotkey(*id))
    });
}

fn on_menu(event: MenuEvent) {
    dispatch(|router| {
        let id = &event.id;
        if *id == router.open {
            Some(Event::TrayOpen)
        } else if *id == router.pause {
            Some(Event::TrayPause)
        } else if *id == router.quit {
            Some(Event::TrayQuit)
        } else {
            None
        }
    });
}

fn on_tray(event: TrayIconEvent) {
    if let TrayIconEvent::Click {
        button: MouseButton::Left,
        button_state: MouseButtonState::Up,
        ..
    } = event
    {
        dispatch(|_| Some(Event::TrayOpen));
    }
}

fn os_error(error: impl std::fmt::Display) -> Error {
    Error::Os(error.to_string())
}

fn build_tray(menu: Menu) -> Result<TrayIcon, Error> {
    let icon = make_icon(false)?;
    let builder = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip("Hoardling");
    #[cfg(target_os = "macos")]
    let builder = builder.with_icon_templated(icon);
    #[cfg(not(target_os = "macos"))]
    let builder = builder.with_icon(icon);
    builder.build().map_err(os_error)
}

fn set_tray_icon(tray: &TrayIcon, icon: Icon) -> tray_icon::Result<()> {
    #[cfg(target_os = "macos")]
    return tray.set_icon_templated(Some(icon));
    #[cfg(not(target_os = "macos"))]
    tray.set_icon(Some(icon))
}

fn make_icon(paused: bool) -> Result<Icon, Error> {
    Icon::from_rgba(icon_pixels(paused), ICON_SIZE, ICON_SIZE).map_err(os_error)
}

// A heap with a ground line under it, drawn on a 32 pixel grid so that it
// still reads when the system halves it for a 16 pixel tray.
fn in_mark(x: f32, y: f32) -> bool {
    let heap = y <= 22.0 && (x - 16.0).powi(2) + (y - 22.0).powi(2) <= 11.0 * 11.0;
    let ground = (4.0..28.0).contains(&x) && (25.0..29.0).contains(&y);
    heap || ground
}

fn icon_pixels(paused: bool) -> Vec<u8> {
    // macOS recolours a template using only the alpha, Windows shows the colour.
    let (r, g, b) = if cfg!(target_os = "macos") {
        (0, 0, 0)
    } else {
        (0x22, 0xb8, 0xa6)
    };
    let strength = if paused { 0.4 } else { 1.0 };
    const STEPS: u32 = 4;
    let mut out = Vec::with_capacity((ICON_SIZE * ICON_SIZE * 4) as usize);
    for py in 0..ICON_SIZE {
        for px in 0..ICON_SIZE {
            let mut inside = 0;
            for sy in 0..STEPS {
                for sx in 0..STEPS {
                    let x = px as f32 + (sx as f32 + 0.5) / STEPS as f32;
                    let y = py as f32 + (sy as f32 + 0.5) / STEPS as f32;
                    inside += u32::from(in_mark(x, y));
                }
            }
            let coverage = inside as f32 / (STEPS * STEPS) as f32;
            out.extend_from_slice(&[r, g, b, (coverage * strength * 255.0).round() as u8]);
        }
    }
    out
}

// The callback may call back into the shell, so no borrow is held while it runs.
fn dispatch(pick: impl FnOnce(&Router) -> Option<Event>) {
    let found = ROUTER.with(|router| {
        let router = router.borrow();
        let router = router.as_ref()?;
        Some((router.on_event.clone(), pick(router)?))
    });
    if let Some((on_event, event)) = found {
        contained(|| on_event(event));
    }
}

/// Runs a callback on behalf of the system. A panic stops here, because the
/// system's code below us cannot be unwound. A release build has already
/// ended by then.
pub(crate) fn contained(callback: impl FnOnce()) {
    let _ = catch_unwind(AssertUnwindSafe(callback));
}

fn parse_hotkey(keys: &str) -> Result<HotKey, Error> {
    let bad = || Error::Hotkey(keys.to_string());
    let text = keys
        .split('+')
        .map(|part| {
            let part = part.trim();
            match part.to_ascii_lowercase().as_str() {
                "win" | "windows" => "super",
                _ => part,
            }
        })
        .collect::<Vec<_>>()
        .join("+");
    let hotkey = HotKey::from_str(&text).map_err(|_| bad())?;
    let system = Modifiers::CONTROL | Modifiers::ALT | Modifiers::META;
    if !hotkey.mods.intersects(system) {
        return Err(bad());
    }
    Ok(hotkey)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use global_hotkey::hotkey::Code;

    #[test]
    fn hotkey_text_parses() {
        let want = HotKey::new(Some(Modifiers::ALT | Modifiers::SHIFT), Code::KeyV);
        assert_eq!(parse_hotkey("Alt+Shift+V").unwrap().id(), want.id());
        assert_eq!(parse_hotkey(" alt + shift + v ").unwrap().id(), want.id());

        let system = parse_hotkey("Win+Shift+V").unwrap().id();
        assert_eq!(parse_hotkey("Cmd+Shift+V").unwrap().id(), system);
        assert_eq!(parse_hotkey("Super+Shift+V").unwrap().id(), system);
        assert_ne!(system, want.id());
    }

    fn alpha_total(paused: bool) -> u32 {
        icon_pixels(paused)
            .iter()
            .skip(3)
            .step_by(4)
            .map(|alpha| u32::from(*alpha))
            .sum()
    }

    #[test]
    fn icon_has_a_mark_and_dims_when_paused() {
        let pixels = icon_pixels(false);
        assert_eq!(pixels.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
        let alpha_at = |x: usize, y: usize| pixels[(y * ICON_SIZE as usize + x) * 4 + 3];
        assert_eq!(alpha_at(16, 18), 255);
        assert_eq!(alpha_at(0, 0), 0);
        assert!(alpha_total(true) < alpha_total(false) / 2);
        assert!(alpha_total(true) > 0);
    }

    #[test]
    fn bad_hotkey_is_an_error() {
        for text in [
            "",
            "V",
            "Shift+V",
            "Alt+Shift",
            "Alt+V+Shift",
            "Alt++V",
            "Alt+Banana",
        ] {
            match parse_hotkey(text) {
                Err(Error::Hotkey(shown)) => assert_eq!(shown, text),
                other => panic!("{text:?} gave {other:?}"),
            }
        }
    }

    #[cfg(windows)]
    pub(crate) mod live {
        use super::*;
        use std::sync::Mutex;
        use std::time::{Duration, Instant};
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
        use windows_sys::Win32::UI::WindowsAndMessaging::*;

        // The handlers and the OS hotkeys are process wide, so one shell at a time.
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

        fn exclusive() -> std::sync::MutexGuard<'static, ()> {
            ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner())
        }

        fn silent() -> Rc<dyn Fn(Event)> {
            Rc::new(|_| {})
        }

        pub(crate) fn pump_until(limit: Duration, done: impl Fn() -> bool) {
            let end = Instant::now() + limit;
            while !done() && Instant::now() < end {
                unsafe {
                    let mut msg: MSG = std::mem::zeroed();
                    while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn key(vk: u16, up: bool) -> INPUT {
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        wScan: 0,
                        dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            }
        }

        #[test]
        fn replacing_a_hotkey_releases_the_old_one() {
            let _lock = exclusive();
            let shell = Shell::new(silent()).unwrap();
            shell.set_hotkey(1, "Ctrl+Alt+Shift+F9").unwrap();
            shell.set_hotkey(1, "Ctrl+Alt+Shift+F10").unwrap();

            // A second window can only take F9 if the first one gave it up.
            let other = GlobalHotKeyManager::new().unwrap();
            let f9 = parse_hotkey("Ctrl+Alt+Shift+F9").unwrap();
            assert!(other.register(f9).is_ok());
            other.unregister(f9).unwrap();

            assert!(shell.set_hotkey(2, "Ctrl+Alt+Shift+F10").is_err());
            shell.clear_hotkey(1);
            shell.set_hotkey(2, "Ctrl+Alt+Shift+F10").unwrap();
        }

        #[test]
        fn menu_clicks_become_events() {
            let _lock = exclusive();
            let seen = Rc::new(RefCell::new(Vec::new()));
            let sink = seen.clone();
            let _shell = Shell::new(Rc::new(move |event| sink.borrow_mut().push(event))).unwrap();
            let ids = ROUTER.with(|router| {
                let router = router.borrow();
                let router = router.as_ref().unwrap();
                [
                    router.open.clone(),
                    router.pause.clone(),
                    router.quit.clone(),
                ]
            });
            for id in ids {
                on_menu(MenuEvent { id });
            }
            on_menu(MenuEvent {
                id: MenuId::new("elsewhere"),
            });
            assert_eq!(
                *seen.borrow(),
                vec![Event::TrayOpen, Event::TrayPause, Event::TrayQuit]
            );
        }

        #[test]
        fn pausing_checks_the_menu_item() {
            let _lock = exclusive();
            let shell = Shell::new(silent()).unwrap();
            assert!(!shell.pause_item.is_checked());
            shell.set_paused(true);
            assert!(shell.pause_item.is_checked());
            shell.set_paused(false);
            assert!(!shell.pause_item.is_checked());
        }

        #[test]
        fn a_second_shell_is_refused() {
            let _lock = exclusive();
            let _first = Shell::new(silent()).unwrap();
            assert!(matches!(Shell::new(silent()), Err(Error::Os(_))));
        }

        #[test]
        fn a_key_owned_elsewhere_is_an_error() {
            let _lock = exclusive();
            let shell = Shell::new(silent()).unwrap();
            let other = GlobalHotKeyManager::new().unwrap();
            other
                .register(parse_hotkey("Ctrl+Alt+Shift+F11").unwrap())
                .unwrap();
            match shell.set_hotkey(1, "Ctrl+Alt+Shift+F11") {
                Err(Error::Hotkey(keys)) => assert_eq!(keys, "Ctrl+Alt+Shift+F11"),
                other => panic!("{other:?}"),
            }
        }

        type Seen = Rc<RefCell<Vec<Event>>>;

        fn recording() -> (Rc<dyn Fn(Event)>, Seen) {
            let seen: Seen = Rc::new(RefCell::new(Vec::new()));
            let sink = seen.clone();
            (Rc::new(move |event| sink.borrow_mut().push(event)), seen)
        }

        // Presses Ctrl+Alt+Shift+<vk> and waits a bounded time for one event.
        fn press(vk: u16, seen: &Seen) {
            let mut presses = [
                key(VK_CONTROL, false),
                key(VK_MENU, false),
                key(VK_SHIFT, false),
                key(vk, false),
                key(vk, true),
                key(VK_SHIFT, true),
                key(VK_MENU, true),
                key(VK_CONTROL, true),
            ];
            let sent = unsafe {
                SendInput(
                    presses.len() as u32,
                    presses.as_mut_ptr(),
                    std::mem::size_of::<INPUT>() as i32,
                )
            };
            assert_eq!(sent as usize, presses.len());
            pump_until(Duration::from_secs(3), || !seen.borrow().is_empty());
        }

        #[test]
        fn a_pressed_hotkey_reaches_the_callback() {
            let _lock = exclusive();
            let (callback, seen) = recording();
            let shell = Shell::new(callback).unwrap();
            shell.set_hotkey(7, "Ctrl+Alt+Shift+F12").unwrap();
            press(VK_F12, &seen);
            assert_eq!(*seen.borrow(), vec![Event::Hotkey(7)]);
        }

        #[test]
        fn a_panicking_callback_does_not_end_the_program() {
            let _lock = exclusive();
            let (callback, seen) = recording();
            let shell = Shell::new(Rc::new(move |event| {
                callback(event);
                panic!("on purpose");
            }))
            .unwrap();
            shell.set_hotkey(4, "Ctrl+Alt+Shift+F12").unwrap();
            press(VK_F12, &seen);
            assert_eq!(*seen.borrow(), vec![Event::Hotkey(4)]);
        }

        #[test]
        fn a_shell_made_after_another_was_dropped_still_gets_hotkeys() {
            let _lock = exclusive();
            drop(Shell::new(silent()).unwrap());
            let (callback, seen) = recording();
            let shell = Shell::new(callback).unwrap();
            shell.set_hotkey(3, "Ctrl+Alt+Shift+F12").unwrap();
            press(VK_F12, &seen);
            assert_eq!(*seen.borrow(), vec![Event::Hotkey(3)]);
        }

        #[test]
        fn a_failed_replace_keeps_the_old_key_working() {
            let _lock = exclusive();
            let (callback, seen) = recording();
            let shell = Shell::new(callback).unwrap();
            shell.set_hotkey(5, "Ctrl+Alt+Shift+F8").unwrap();
            let other = GlobalHotKeyManager::new().unwrap();
            other
                .register(parse_hotkey("Ctrl+Alt+Shift+F11").unwrap())
                .unwrap();
            assert!(shell.set_hotkey(5, "Ctrl+Alt+Shift+F11").is_err());
            press(VK_F8, &seen);
            assert_eq!(*seen.borrow(), vec![Event::Hotkey(5)]);
        }
    }
}
