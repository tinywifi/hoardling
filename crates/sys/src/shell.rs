use crate::{Error, Event};
use global_hotkey::hotkey::{HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};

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
    _claim: Claim,
}

impl Shell {
    pub fn new(on_event: Rc<dyn Fn(Event)>) -> Result<Shell, Error> {
        let claim = Claim::take()?;
        let manager = GlobalHotKeyManager::new().map_err(|e| Error::Os(e.to_string()))?;
        let hotkeys = Rc::new(RefCell::new(HashMap::new()));
        ROUTER.with(|router| {
            *router.borrow_mut() = Some(Router {
                on_event,
                hotkeys: hotkeys.clone(),
            });
        });
        GlobalHotKeyEvent::set_event_handler(Some(on_hotkey));
        Ok(Shell {
            manager,
            hotkeys,
            _claim: claim,
        })
    }

    pub fn set_hotkey(&self, id: u32, keys: &str) -> Result<(), Error> {
        let hotkey = parse_hotkey(keys)?;
        let mut hotkeys = self.hotkeys.borrow_mut();
        if hotkeys
            .get(&id)
            .is_some_and(|held| held.id() == hotkey.id())
        {
            return Ok(());
        }
        if hotkeys.values().any(|held| held.id() == hotkey.id()) {
            return Err(Error::Hotkey(keys.to_string()));
        }
        self.manager
            .register(hotkey)
            .map_err(|_| Error::Hotkey(keys.to_string()))?;
        if let Some(old) = hotkeys.insert(id, hotkey) {
            let _ = self.manager.unregister(old);
        }
        Ok(())
    }

    pub fn clear_hotkey(&self, id: u32) {
        if let Some(old) = self.hotkeys.borrow_mut().remove(&id) {
            let _ = self.manager.unregister(old);
        }
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        GlobalHotKeyEvent::set_event_handler(None::<fn(GlobalHotKeyEvent)>);
        for (_, hotkey) in self.hotkeys.borrow_mut().drain() {
            let _ = self.manager.unregister(hotkey);
        }
        ROUTER.with(|router| router.borrow_mut().take());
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

// The callback may call back into the shell, so no borrow is held while it runs.
fn dispatch(pick: impl FnOnce(&Router) -> Option<Event>) {
    let found = ROUTER.with(|router| {
        let router = router.borrow();
        let router = router.as_ref()?;
        Some((router.on_event.clone(), pick(router)?))
    });
    if let Some((on_event, event)) = found {
        on_event(event);
    }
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
mod tests {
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
    mod live {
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

        fn pump_until(limit: Duration, done: impl Fn() -> bool) {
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

        #[test]
        fn a_pressed_hotkey_reaches_the_callback() {
            let _lock = exclusive();
            let seen = Rc::new(RefCell::new(Vec::new()));
            let sink = seen.clone();
            let shell = Shell::new(Rc::new(move |event| sink.borrow_mut().push(event))).unwrap();
            shell.set_hotkey(7, "Ctrl+Alt+Shift+F12").unwrap();

            let mut presses = [
                key(VK_CONTROL, false),
                key(VK_MENU, false),
                key(VK_SHIFT, false),
                key(VK_F12, false),
                key(VK_F12, true),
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
            assert_eq!(*seen.borrow(), vec![Event::Hotkey(7)]);
        }
    }
}
