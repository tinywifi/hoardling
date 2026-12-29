//! Real input of the mouse and the keyboard, a window that drags as ours does, and other programs to
//! drag to and from.

use hoardling_core::Format;
use hoardling_sys::drag::{Ended, Load, Over};
use hoardling_sys::{Event, Platform};
use raw_window_handle::{RawWindowHandle, Win32WindowHandle, WindowHandle};
use std::cell::{Cell, RefCell};
use std::io::{BufRead, BufReader};
use std::num::NonZeroIsize;
use std::process::{Child, Command, Stdio, exit, id};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{InvalidateRect, ValidateRect};
use windows::Win32::System::Ole::RevokeDragDrop;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

pub type Place = (i32, i32);

/// In our window, and in those of the others.
pub const HERE: Place = (150, 150);
pub const THERE: Place = (650, 200);

const LEFT: VIRTUAL_KEY = VK_LBUTTON;

fn send(input: INPUT) {
    // SAFETY: a plain value.
    let sent = unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
    assert_eq!(sent, 1, "the system took no input");
}

fn mouse(flags: MOUSE_EVENT_FLAGS, (dx, dy): Place) {
    send(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                dwFlags: flags,
                ..Default::default()
            },
        },
    });
}

pub fn jump((x, y): Place) {
    // SAFETY: plain queries.
    let (width, height) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let part = |at: i32, all: i32| ((i64::from(at) << 16) as u64).div_ceil(all as u64) as i32;
    let at = (part(x, width), part(y, height));
    mouse(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE, at);
}

pub fn rest(ms: u64) {
    thread::sleep(Duration::from_millis(ms));
}

/// As a hand does, so that every window on the way hears of it.
pub fn go(to: Place) {
    let mut from = POINT::default();
    // SAFETY: the point outlives the call.
    unsafe { GetCursorPos(&mut from) }.unwrap();
    for step in 1..=12 {
        let part = |from: i32, to: i32| from + (to - from) * step / 12;
        jump((part(from.x, to.0), part(from.y, to.1)));
        rest(12);
    }
    rest(150);
}

pub fn press(at: Place) {
    jump(at);
    rest(50);
    mouse(MOUSEEVENTF_LEFTDOWN, (0, 0));
    rest(50);
}

pub fn let_go() {
    mouse(MOUSEEVENTF_LEFTUP, (0, 0));
}

pub fn key(key: VIRTUAL_KEY, down: bool) {
    let flags = match down {
        true => KEYBD_EVENT_FLAGS(0),
        false => KEYEVENTF_KEYUP,
    };
    send(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                dwFlags: flags,
                ..Default::default()
            },
        },
    });
}

/// Whatever happens, nothing stays pressed.
pub struct Released;

impl Drop for Released {
    fn drop(&mut self) {
        // SAFETY: plain query.
        let is_down = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(key.0.into()) } < 0;
        if is_down(LEFT) {
            let_go();
        }
        for held in [VK_SHIFT, VK_CONTROL, VK_ESCAPE, VK_F9] {
            if is_down(held) {
                key(held, false);
            }
        }
        // Five times Shift with nothing in between asks for the sticky keys.
        key(VIRTUAL_KEY(0xE8), true);
        key(VIRTUAL_KEY(0xE8), false);
    }
}

/// Ends this program after a while, with all that it started: those would keep its output open.
pub fn give_up_after(ms: u64) {
    thread::spawn(move || {
        rest(ms);
        drop(Released);
        println!("it took too long");
        let all = ["/f", "/t", "/pid", &id().to_string()];
        let _ = Command::new("taskkill").args(all).status();
        exit(1);
    });
}

thread_local! {
    static PLATFORM: RefCell<Option<Rc<dyn Platform>>> = const { RefCell::new(None) };
    static LOAD: RefCell<Option<Load>> = const { RefCell::new(None) };
    static ENDED: Cell<Option<Ended>> = const { Cell::new(None) };
    static OVER: RefCell<Vec<Over>> = const { RefCell::new(Vec::new()) };
    static TICKS: Cell<u32> = const { Cell::new(0) };
    static PAINTS: Cell<u32> = const { Cell::new(0) };
}
static HOTKEY: AtomicBool = AtomicBool::new(false);
static LOSES_THE_MOUSE: AtomicBool = AtomicBool::new(false);

/// From now on what the mouse does is told to the window below it, also during a drag of ours.
pub fn lose_the_mouse() {
    LOSES_THE_MOUSE.store(true, Ordering::SeqCst);
    rest(100);
}

pub fn overs() -> Vec<Over> {
    OVER.take()
}

/// The ticks of a timer every 20 ms and the paintings after each of them since the last question.
pub fn ticks_and_paints() -> (u32, u32) {
    (TICKS.take(), PAINTS.take())
}

pub fn hotkey_came() -> bool {
    HOTKEY.swap(false, Ordering::SeqCst)
}

pub fn handle<'a>(window: HWND) -> WindowHandle<'a> {
    let raw = Win32WindowHandle::new(NonZeroIsize::new(window.0 as isize).unwrap());
    // SAFETY: a window that is gone only makes the calls fail.
    unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(raw)) }
}

/// A window with the platform of the app, that drags when the pointer moves with the button down.
pub struct Ours {
    pub window: HWND,
    pub platform: Rc<dyn Platform>,
}

impl Ours {
    pub fn open() -> Ours {
        let platform: Rc<dyn Platform> = hoardling_sys::start(|event| {
            HOTKEY.fetch_or(matches!(event, Event::Hotkey(_)), Ordering::SeqCst);
        })
        .unwrap()
        .into();
        PLATFORM.set(Some(platform.clone()));
        let window = open(w!("HoardlingDragOurs"), ours, (40, 60));
        // SAFETY: the window is ours.
        unsafe { SetTimer(Some(window), 1, 20, None) };
        Ours { window, platform }
    }

    pub fn listen(&self) {
        let on = Rc::new(|over| OVER.with_borrow_mut(|overs| overs.push(over)));
        self.platform
            .take_drops(Some(handle(self.window)), on)
            .unwrap();
    }

    /// Drags it as soon as somebody pulls at the window.
    pub fn offer(&self, load: Load) {
        LOAD.set(Some(load));
        ENDED.set(None);
    }

    /// Presses the button in our window, does the rest with `hand`, and says how the drag ended.
    pub fn drag(&self, load: Load, hand: impl FnOnce() + Send + 'static) -> Ended {
        self.offer(load);
        let hand = by_hand(HERE, hand);
        pump_until(20, || ENDED.get().is_some() && hand.is_finished());
        LOAD.set(None);
        hand.join().unwrap();
        ENDED.take().expect("the drag did not end")
    }

    /// Drags it although no button is down.
    pub fn drag_too_late(&self, load: Load) -> Ended {
        ENDED.set(None);
        let then = Box::new(|ended| ENDED.set(Some(ended)));
        let window = Some(handle(self.window));
        self.platform.drag(window, load, then).unwrap();
        pump_until(5, || ENDED.get().is_some());
        ENDED.take().expect("the drag did not end")
    }
}

impl Drop for Ours {
    fn drop(&mut self) {
        PLATFORM.set(None);
        // SAFETY: the window is ours. The toolkit does the same.
        unsafe {
            let _ = RevokeDragDrop(self.window);
            let _ = DestroyWindow(self.window);
        }
    }
}

pub fn by_hand(at: Place, hand: impl FnOnce() + Send + 'static) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let _released = Released;
        press(at);
        hand();
    })
}

unsafe extern "system" fn ours(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        // As the toolkit does.
        // SAFETY: the window is ours.
        WM_LBUTTONDOWN => unsafe {
            SetCapture(h);
        },
        WM_MOUSEMOVE if w.0 & 1 != 0 => {
            if let Some(load) = LOAD.take() {
                let platform = PLATFORM.with_borrow(Clone::clone).unwrap();
                let then = Box::new(|ended| ENDED.set(Some(ended)));
                platform.drag(Some(handle(h)), load, then).unwrap();
            }
        }
        WM_TIMER => {
            TICKS.set(TICKS.get() + 1);
            if LOSES_THE_MOUSE.swap(false, Ordering::SeqCst) {
                // SAFETY: takes nothing.
                unsafe { ReleaseCapture() }.unwrap();
            }
            // SAFETY: the window is ours.
            let _ = unsafe { InvalidateRect(Some(h), None, false) };
        }
        WM_PAINT => {
            PAINTS.set(PAINTS.get() + 1);
            // SAFETY: the window is ours.
            let _ = unsafe { ValidateRect(Some(h), None) };
            return LRESULT(0);
        }
        _ => {}
    }
    // SAFETY: passes on what the system sent.
    unsafe { DefWindowProcW(h, m, w, l) }
}

pub type Procedure = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

/// Above all others, and in front.
pub fn open(class: PCWSTR, procedure: Procedure, at: Place) -> HWND {
    let style = WS_POPUP | WS_VISIBLE | WS_BORDER | WS_CLIPCHILDREN;
    // SAFETY: the strings are static, and the window stays on this thread.
    unsafe {
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(procedure),
            lpszClassName: class,
            ..Default::default()
        });
        let title = w!("Hoardling drag test");
        let (x, y) = at;
        CreateWindowExW(
            WS_EX_TOPMOST,
            class,
            title,
            style,
            x,
            y,
            300,
            300,
            None,
            None,
            None,
            None,
        )
        .unwrap()
    }
}

/// Handles messages until `done`, or for so many seconds.
pub fn pump_until(seconds: u64, done: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(seconds);
    while !done() && Instant::now() < end {
        let mut msg = MSG::default();
        // SAFETY: `msg` outlives the calls.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        rest(5);
    }
    done()
}

pub fn pump(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    pump_until(60, || Instant::now() >= end);
}

pub fn text(text: &str) -> Format {
    format("text/plain", text)
}

pub fn format(name: &str, data: &str) -> Format {
    Format {
        name: name.into(),
        data: data.into(),
    }
}

pub fn load(formats: Vec<Format>, instead: &str) -> Load {
    Load {
        formats,
        instead: vec![text(instead)],
        file_name: None,
        picture: None,
    }
}

/// Another program with a window, which says something in lines.
pub struct Other {
    child: Child,
    pub window: HWND,
    said: Receiver<String>,
}

impl Other {
    /// The first line has to be the number of its window.
    pub fn start(command: &mut Command) -> Other {
        let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let (send, said) = mpsc::channel();
        thread::spawn(move || {
            let mut lines = lines.map_while(Result::ok);
            lines.try_for_each(|line| send.send(line))
        });
        let mut other = Other {
            child,
            window: HWND::default(),
            said,
        };
        let line = other.next(20).expect("the other program said nothing");
        let window: isize = line.trim().parse().expect(&line);
        other.window = HWND(window as *mut _);
        rest(200);
        other
    }

    pub fn next(&self, seconds: u64) -> Option<String> {
        self.said.recv_timeout(Duration::from_secs(seconds)).ok()
    }

    /// All that it has said until now, when it has had a moment to do so.
    pub fn said(&self) -> Vec<String> {
        rest(200);
        self.said.try_iter().collect()
    }
}

impl Drop for Other {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn class_at((x, y): Place) -> String {
    // SAFETY: plain query.
    class_of(unsafe { WindowFromPoint(POINT { x, y }) })
}

pub fn class_of(window: HWND) -> String {
    let mut name = [0; 100];
    // SAFETY: the slice is valid for the call.
    let len = unsafe { GetClassNameW(window, &mut name) };
    String::from_utf16_lossy(&name[..len as usize])
}

/// The title of a window, or what is in it if it is a field.
pub fn content_of(window: HWND) -> String {
    let mut text = [0u16; 500];
    let mut len = 0;
    // SAFETY: the buffer and the number outlive the call, which is given up when nobody answers.
    unsafe {
        SendMessageTimeoutW(
            window,
            WM_GETTEXT,
            WPARAM(text.len()),
            LPARAM(text.as_mut_ptr() as isize),
            SMTO_ABORTIFHUNG,
            1000,
            Some(&mut len),
        )
    };
    String::from_utf16_lossy(&text[..len.min(text.len())])
}

/// The first one that fits, among all windows or in one of them.
pub fn find(parent: Option<HWND>, fits: impl Fn(HWND) -> bool) -> Option<HWND> {
    struct Search<'a>(&'a dyn Fn(HWND) -> bool, Option<HWND>);
    unsafe extern "system" fn visit(window: HWND, search: LPARAM) -> windows::core::BOOL {
        // SAFETY: the search below outlives the call.
        let search = unsafe { &mut *(search.0 as *mut Search) };
        // SAFETY: plain query.
        if unsafe { IsWindowVisible(window) }.as_bool() && (search.0)(window) {
            search.1 = Some(window);
        }
        search.1.is_none().into()
    }
    let mut search = Search(&fits, None);
    let to_search = LPARAM(&raw mut search as isize);
    // SAFETY: the callback runs only during the call. Stopping early counts as an error.
    unsafe {
        match parent {
            Some(parent) => {
                let _ = EnumChildWindows(Some(parent), Some(visit), to_search);
            }
            None => {
                let _ = EnumWindows(Some(visit), to_search);
            }
        }
    }
    search.1
}

/// The visible windows of dialogs.
pub fn dialogs() -> Vec<usize> {
    let all = RefCell::new(Vec::new());
    find(None, |window| {
        if class_of(window) == "#32770" {
            all.borrow_mut().push(window.0 as usize);
        }
        false
    });
    all.into_inner()
}

/// Lets go, and takes it back when that brings up a question.
pub fn let_go_and_cancel() {
    let before = dialogs();
    let question = || {
        dialogs()
            .into_iter()
            .find(|window| !before.contains(window))
    };
    let_go();
    let end = Instant::now() + Duration::from_secs(5);
    while question().is_none() && Instant::now() < end {
        rest(50);
    }
    let window = question().map(|window| HWND(window as *mut _));
    println!("  the question: {:?}", window.map(content_of));
    rest(500);
    key(VK_SHIFT, false);
    key(VK_ESCAPE, true);
    key(VK_ESCAPE, false);
    rest(700);
    if question().is_some() {
        println!("  it did not go with Escape");
        // SAFETY: a window that is gone only makes the call fail.
        let _ = unsafe { PostMessageW(window, WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }
}

pub fn middle_of(window: HWND) -> Place {
    let mut at = RECT::default();
    // SAFETY: the rectangle outlives the call.
    unsafe { GetWindowRect(window, &mut at) }.unwrap();
    ((at.left + at.right) / 2, (at.top + at.bottom) / 2)
}

/// Puts it to the right of ours, above all others.
pub fn put_there(window: HWND) {
    let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
    // SAFETY: a stale window only makes the call fail.
    unsafe { SetWindowPos(window, Some(HWND_TOPMOST), 400, 60, 600, 500, flags) }.unwrap();
    rest(300);
}
