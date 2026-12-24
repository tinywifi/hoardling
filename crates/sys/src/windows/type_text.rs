use super::paste::{
    Step, Target, held_keys, key_input, layout_of, lock_target, reach, send_all, with_releases,
};
use crate::type_text::{Keys, Piece, Typed, drive, refused};
use crate::{Blocked, Error};
use std::sync::atomic::AtomicBool;
use std::time::Duration;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput, ToUnicodeEx,
    VIRTUAL_KEY, VK_CAPITAL, VK_CONTROL, VK_ESCAPE, VK_LCONTROL, VK_LSHIFT, VK_MENU, VK_RETURN,
    VK_RMENU, VK_SHIFT, VK_SPACE, VK_TAB, VkKeyScanExW,
};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

// The modifiers in the high byte of what `VkKeyScanExW` returns. Ctrl with Alt
// is how AltGr is reported.
const SHIFT: u8 = 1;
const ALT_GR: u8 = 2 | 4;

// Without this `ToUnicodeEx` would disturb a dead key the person has begun.
const LEAVE_STATE: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stroke {
    Key(VIRTUAL_KEY),
    /// A UTF-16 unit, sent as itself and not as any key.
    Unit(u16),
}

/// Types into the window remembered by `remember_target`, bringing it forward
/// first. It blocks until the end, so call it from a worker thread. An error
/// before the first key means nothing was typed.
pub fn type_text(text: &str, delay: Duration, stop: &AtomicBool) -> Result<Typed, Error> {
    let target = lock_target().clone();
    let target = target.ok_or_else(|| refused(Blocked::NoTarget))?;
    // SAFETY: plain query.
    type_into(&target, unsafe { GetCurrentProcessId() }, text, delay, stop)
}

fn type_into(
    target: &Target,
    own_pid: u32,
    text: &str,
    delay: Duration,
    stop: &AtomicBool,
) -> Result<Typed, Error> {
    reach(target, own_pid).map_err(refused)?;
    // Forgets an Escape pressed before now.
    escape_pressed();
    drive(text, delay, stop, &mut Keyboard { target })
}

struct Keyboard<'a> {
    target: &'a Target,
}

impl Keys for Keyboard<'_> {
    fn may_go_on(&mut self) -> bool {
        // SAFETY: plain query.
        let front = unsafe { GetForegroundWindow() };
        !escape_pressed()
            && front == self.target.handle()
            && Target::capture(front).as_ref() == Some(self.target)
    }

    fn press(&mut self, piece: Piece) -> Result<(), Error> {
        let chord = strokes(piece, layout_of(self.target.thread), caps_lock());
        // The modifiers are let go in the same call as the key, so that nothing
        // the person presses can come between.
        let keys: Vec<Step> = chord
            .iter()
            .filter_map(|&(stroke, up)| match stroke {
                Stroke::Key(key) => Some((key, up)),
                Stroke::Unit(_) => None,
            })
            .collect();
        let held = held_keys(&keys);
        let mut steps: Vec<(Stroke, bool)> = with_releases(&held, &[])
            .into_iter()
            .map(|(key, up)| (Stroke::Key(key), up))
            .collect();
        steps.extend(chord);
        // The message of a partial send counts events, which would tell the
        // length of a password.
        send_all(&steps, send)
            .map_err(|_| Error::Os("the system did not accept the typed keys".into()))
    }
}

// A tap between two calls shows in the lowest bit.
fn escape_pressed() -> bool {
    // SAFETY: plain query.
    unsafe { GetAsyncKeyState(VK_ESCAPE.0.into()) != 0 }
}

fn caps_lock() -> bool {
    // SAFETY: plain query.
    unsafe { GetKeyState(VK_CAPITAL.0.into()) & 1 != 0 }
}

fn strokes(piece: Piece, layout: HKL, caps: bool) -> Vec<(Stroke, bool)> {
    let tap = |key| [(Stroke::Key(key), false), (Stroke::Key(key), true)];
    let c = match piece {
        Piece::Enter => return tap(VK_RETURN).into(),
        Piece::Tab => return tap(VK_TAB).into(),
        Piece::Char(c) => c,
    };
    let mut units = [0u16; 2];
    let units = c.encode_utf16(&mut units);
    if let &mut [unit] = units
        && let Some((key, modifiers, dead)) = key_for(unit, layout, caps)
    {
        let mut held = Vec::new();
        if modifiers & SHIFT != 0 {
            held.push(VK_LSHIFT);
        }
        if modifiers & ALT_GR != 0 {
            held.extend([VK_LCONTROL, VK_RMENU]);
        }
        let mut steps: Vec<_> = held.iter().map(|&m| (Stroke::Key(m), false)).collect();
        steps.extend(tap(key));
        steps.extend(held.iter().rev().map(|&m| (Stroke::Key(m), true)));
        // A dead key followed by Space types its own mark.
        if dead {
            steps.extend(tap(VK_SPACE));
        }
        return steps;
    }
    units
        .iter()
        .flat_map(|&unit| [(Stroke::Unit(unit), false), (Stroke::Unit(unit), true)])
        .collect()
}

/// The key and modifiers that type `unit` on this layout, and whether it is a
/// dead key there.
fn key_for(unit: u16, layout: HKL, caps: bool) -> Option<(VIRTUAL_KEY, u8, bool)> {
    // SAFETY: plain query.
    let found = unsafe { VkKeyScanExW(unit, layout) };
    let [key, modifiers] = found.to_le_bytes();
    // Other bits are for keys of some East Asian layouts, and Ctrl or Alt alone
    // would be a shortcut.
    if found == -1 || !matches!(modifiers & !SHIFT, 0 | ALT_GR) {
        return None;
    }
    let key = VIRTUAL_KEY(key.into());
    // Caps Lock can turn the answer round, so both Shift states are tried.
    [modifiers, modifiers ^ SHIFT]
        .into_iter()
        .find_map(|modifiers| {
            let mut state = [0u8; 256];
            let mut hold = |key: VIRTUAL_KEY| state[usize::from(key.0)] = 0x80;
            if modifiers & SHIFT != 0 {
                hold(VK_SHIFT);
                hold(VK_LSHIFT);
            }
            if modifiers & ALT_GR != 0 {
                for key in [VK_CONTROL, VK_LCONTROL, VK_MENU, VK_RMENU] {
                    hold(key);
                }
            }
            state[usize::from(VK_CAPITAL.0)] = u8::from(caps);
            let mut text = [0u16; 8];
            // SAFETY: the buffers are valid for the call.
            let length = unsafe {
                let scan = MapVirtualKeyW(key.0.into(), MAPVK_VK_TO_VSC);
                ToUnicodeEx(
                    key.0.into(),
                    scan,
                    &state,
                    &mut text,
                    LEAVE_STATE,
                    Some(layout),
                )
            };
            (matches!(length, 1 | -1) && text[0] == unit).then_some((key, modifiers, length == -1))
        })
}

fn input((stroke, up): (Stroke, bool)) -> INPUT {
    match stroke {
        Stroke::Key(key) => key_input(key, up),
        Stroke::Unit(unit) => INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: unit,
                    dwFlags: if up {
                        KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
                    } else {
                        KEYEVENTF_UNICODE
                    },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
    }
}

fn send(steps: &[(Stroke, bool)]) -> usize {
    let inputs: Vec<INPUT> = steps.iter().copied().map(input).collect();
    // SAFETY: the slice and struct size describe valid INPUT records.
    unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) as usize }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::paste::{is_down, send_input};
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::time::Instant;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        ActivateKeyboardLayout, GetKeyboardLayout, KLF_NOTELLSHELL, LoadKeyboardLayoutW, VK_2,
        VK_LWIN, VK_OEM_5, VK_Q, VK_RSHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, ES_AUTOVSCROLL, ES_MULTILINE,
        ES_WANTRETURN, GetWindowTextW, MSG, PM_REMOVE, PeekMessageW, SetForegroundWindow,
        TranslateMessage, WINDOW_STYLE, WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };
    use windows::core::{PCWSTR, w};

    const US: PCWSTR = w!("00000409");
    const GERMAN: PCWSTR = w!("00000407");
    const US_INTERNATIONAL: PCWSTR = w!("00020409");

    const MIXED: &str = "Abc XYZ 123 !@#$%^&*() ^~`'\" {[]}\\|<> \u{e4}\u{df}\u{e9} \u{b2}\u{20ac} \
                         \u{416}\u{6f22} \u{1f600}\ttab\r\nline two\nend\u{b4}";

    // Loads the layout on this thread, which owns the edit windows, and puts the
    // old one back.
    struct Layout {
        ours: HKL,
        before: HKL,
    }

    impl Layout {
        fn load(name: PCWSTR) -> Layout {
            // SAFETY: the name is static and the handle stays loaded.
            unsafe {
                let before = GetKeyboardLayout(0);
                let ours = LoadKeyboardLayoutW(name, KLF_NOTELLSHELL).expect("layout");
                ActivateKeyboardLayout(ours, Default::default()).expect("layout");
                Layout { ours, before }
            }
        }
    }

    impl Drop for Layout {
        fn drop(&mut self) {
            // SAFETY: the handle came from the system.
            unsafe {
                let _ = ActivateKeyboardLayout(self.before, Default::default());
            }
        }
    }

    struct Edit(HWND);

    impl Edit {
        fn open() -> Edit {
            let style = WS_OVERLAPPEDWINDOW
                | WS_VISIBLE
                | WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32);
            // SAFETY: the class name is the system's own.
            unsafe {
                let hwnd = CreateWindowExW(
                    WS_EX_TOPMOST,
                    w!("EDIT"),
                    None,
                    style,
                    100,
                    100,
                    600,
                    300,
                    None,
                    None,
                    None,
                    None,
                )
                .expect("edit window");
                let _ = SetForegroundWindow(hwnd);
                pump();
                Edit(hwnd)
            }
        }

        fn text(&self) -> String {
            let mut buffer = [0u16; 4096];
            // SAFETY: the buffer is valid for the call.
            let length = unsafe { GetWindowTextW(self.0, &mut buffer) };
            String::from_utf16_lossy(&buffer[..length as usize])
        }
    }

    impl Drop for Edit {
        fn drop(&mut self) {
            // SAFETY: the window belongs to this thread.
            unsafe {
                let _ = DestroyWindow(self.0);
            }
        }
    }

    fn pump() {
        let mut msg = MSG::default();
        // SAFETY: standard message pump on the creating thread.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    // Types on another thread while this one reads the keys, as another app
    // would. `meanwhile` runs once, as soon as five characters have arrived.
    fn type_and_watch(
        edit: &Edit,
        text: &str,
        delay: u64,
        meanwhile: impl FnOnce(&Arc<AtomicBool>),
    ) -> Typed {
        let target = Target::capture(edit.0).expect("edit target");
        let stop = Arc::new(AtomicBool::new(false));
        let typing = {
            let (text, stop) = (text.to_owned(), stop.clone());
            let delay = Duration::from_millis(delay);
            std::thread::spawn(move || type_into(&target, 0, &text, delay, &stop))
        };
        let mut meanwhile = Some(meanwhile);
        let deadline = Instant::now() + Duration::from_secs(20);
        while !typing.is_finished() && Instant::now() < deadline {
            pump();
            if edit.text().len() >= 5
                && let Some(meanwhile) = meanwhile.take()
            {
                meanwhile(&stop);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let typed = typing.join().expect("typing thread").expect("typing");
        let until = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until {
            pump();
            std::thread::sleep(Duration::from_millis(5));
        }
        typed
    }

    // What a multiline edit control holds after `text` was typed into it.
    fn in_edit(text: &str) -> String {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    }

    #[test]
    fn types_mixed_text() {
        for name in [US, GERMAN, US_INTERNATIONAL] {
            let _layout = Layout::load(name);
            let edit = Edit::open();
            let result = type_and_watch(&edit, MIXED, 0, |_| {});
            assert_eq!(result.typed, MIXED.chars().count());
            assert!(result.finished);
            // SAFETY: the names are static.
            assert_eq!(edit.text(), in_edit(MIXED), "{}", unsafe { name.display() });
        }
    }

    #[test]
    fn caps_lock_does_not_change_the_text() {
        let _layout = Layout::load(US);
        let edit = Edit::open();
        let tap = [(VK_CAPITAL, false), (VK_CAPITAL, true)];
        send_input(&tap);
        pump();
        let result = type_and_watch(&edit, "aBc 12!", 0, |_| {});
        send_input(&tap);
        assert!(result.finished);
        assert_eq!(edit.text(), "aBc 12!");
    }

    #[test]
    fn held_shift_does_not_change_the_text() {
        let _layout = Layout::load(US);
        let edit = Edit::open();
        send_input(&[(VK_RSHIFT, false), (VK_LWIN, false)]);
        let result = type_and_watch(&edit, "abc 123 abc", 2, |_| {
            send_input(&[(VK_RSHIFT, false)]);
        });
        let held = [VK_RSHIFT, VK_LWIN].map(is_down);
        send_input(&[(VK_RSHIFT, true), (VK_LWIN, true)]);
        assert!(result.finished);
        assert_eq!(edit.text(), "abc 123 abc");
        assert_eq!(held, [false, false]);
    }

    #[test]
    fn no_key_stays_down() {
        let _layout = Layout::load(GERMAN);
        let edit = Edit::open();
        let result = type_and_watch(&edit, "A@\u{20ac}^\n\t\u{1f600}", 0, |_| {});
        assert!(result.finished);
        let keys = [
            VK_LSHIFT,
            VK_LCONTROL,
            VK_RMENU,
            VK_Q,
            VK_RETURN,
            VK_TAB,
            VK_SPACE,
        ];
        let stuck: Vec<_> = keys.into_iter().filter(|key| is_down(*key)).collect();
        assert!(stuck.is_empty(), "{stuck:?}");
    }

    #[test]
    fn stops_when_the_target_changes() {
        let _layout = Layout::load(US);
        let edit = Edit::open();
        let text = "abcdefghij".repeat(20);
        let mut other = None;
        let result = type_and_watch(&edit, &text, 20, |_| other = Some(Edit::open()));
        assert!(!result.finished);
        assert!(result.typed < 50, "{result:?}");
        assert_eq!(other.expect("second window").text(), "");
        assert!(text.starts_with(&edit.text()));
    }

    #[test]
    fn stop_flag_ends_it() {
        let _layout = Layout::load(US);
        let edit = Edit::open();
        let text = "abcdefghij".repeat(20);
        let result = type_and_watch(&edit, &text, 20, |stop| stop.store(true, Ordering::Relaxed));
        assert!(!result.finished);
        assert!(result.typed < 50, "{result:?}");
        assert_eq!(edit.text(), text[..result.typed]);
    }

    #[test]
    fn a_tap_on_escape_ends_it_during_a_long_pause() {
        let _layout = Layout::load(US);
        let edit = Edit::open();
        let result = type_and_watch(&edit, "abcdefghij", 300, |_| {
            send_input(&[(VK_ESCAPE, false), (VK_ESCAPE, true)]);
        });
        assert!(!result.finished);
        assert!(result.typed < 10, "{result:?}");
    }

    #[test]
    fn a_closed_target_is_refused() {
        let edit = Edit::open();
        let target = Target::capture(edit.0).expect("edit target");
        drop(edit);
        let stop = AtomicBool::new(false);
        assert!(type_into(&target, 0, "a", Duration::ZERO, &stop).is_err());
    }

    #[test]
    fn keys_of_the_layout_are_real_presses() {
        let german = Layout::load(GERMAN);
        let strokes = |c| strokes(Piece::Char(c), german.ours, false);
        let down = |key| (Stroke::Key(key), false);
        let up = |key| (Stroke::Key(key), true);
        assert_eq!(
            strokes('@'),
            [
                down(VK_LCONTROL),
                down(VK_RMENU),
                down(VK_Q),
                up(VK_Q),
                up(VK_RMENU),
                up(VK_LCONTROL)
            ]
        );
        // A dead key on this layout.
        assert_eq!(
            strokes('^'),
            [down(VK_OEM_5), up(VK_OEM_5), down(VK_SPACE), up(VK_SPACE)]
        );
        assert_eq!(strokes('2'), [down(VK_2), up(VK_2)]);
        assert_eq!(
            strokes('\u{1f600}'),
            [0xd83d, 0xde00]
                .map(|unit| [(Stroke::Unit(unit), false), (Stroke::Unit(unit), true)])
                .concat()
        );
    }
}
