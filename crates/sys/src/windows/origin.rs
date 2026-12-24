use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HGLOBAL, HWND, LPARAM};
use windows::Win32::System::DataExchange::{
    CloseClipboard, GetClipboardData, GetClipboardOwner, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, EnumWindows, FindWindowExW, GetForegroundWindow,
    GetWindowThreadProcessId, HWND_MESSAGE, InternalGetWindowText, IsHungAppWindow,
    IsWindowVisible,
};
use windows::core::{BOOL, PCWSTR, PWSTR, w};

use crate::origin::{MAX_TITLE, Origin, address_in_html, clean_title};

const MAX_PATH_UNITS: usize = 1 << 15;
const OPEN_TRIES: u32 = 10;
const OPEN_WAIT: Duration = Duration::from_millis(20);
const DEADLINE: Duration = Duration::from_secs(1);

/// What `look` found, to hand to `origin` on the worker thread.
#[derive(Debug, Clone)]
pub struct Seen {
    origin: Origin,
    owner: usize,
}

/// Call this as soon as the clipboard changes, before focus or a title moves
/// on. It only asks the system, never another program, so it is quick enough
/// for the listener's callback even when the program that copied has hung.
pub fn look() -> Seen {
    let owner = clipboard_owner();
    // SAFETY: plain queries with no pointers.
    let (front, own_pid) = unsafe { (GetForegroundWindow(), GetCurrentProcessId()) };
    let front = (!front.is_invalid()).then_some(front);
    Seen {
        origin: judge(owner, front, own_pid),
        owner: number(owner),
    }
}

/// Adds the page address, for which it has to open the clipboard. Call it on
/// the worker thread once `clipboard::read` has returned a clip: that turns
/// away private clips and has already waited for a slow owner. It returns
/// within about a second, without the address if that is not to be had or if
/// another program has taken the clipboard since `look`.
pub fn origin(seen: Seen) -> Origin {
    Origin {
        page_address: page_address(seen.owner),
        ..seen.origin
    }
}

fn clipboard_owner() -> Option<HWND> {
    // SAFETY: plain query. It fails when nobody owns the clipboard.
    unsafe { GetClipboardOwner() }
        .ok()
        .filter(|owner| !owner.is_invalid())
}

fn number(window: Option<HWND>) -> usize {
    window.map_or(0, |window| window.0 as usize)
}

fn judge(owner: Option<HWND>, front: Option<HWND>, own_pid: u32) -> Origin {
    let front = front
        .map(|window| (window, process_of(window)))
        .filter(|(_, pid)| *pid != 0 && *pid != own_pid);
    let owner = owner.map(process_of).filter(|pid| *pid != 0).map(|pid| {
        // Clipboard owners are mostly hidden windows, so look for the one the
        // user sees.
        let window = match front {
            Some((window, front_pid)) if front_pid == pid => Some(window),
            _ => titled_window_of(pid),
        };
        describe(pid, window)
    });
    let front = front.map(|(window, pid)| describe(pid, Some(window)));
    Origin::settle(owner, front)
}

fn describe(pid: u32, window: Option<HWND>) -> Origin {
    let path = executable(pid);
    Origin {
        program: path
            .as_deref()
            .and_then(|path| path.rsplit('\\').next())
            .map(str::to_string),
        path,
        window_title: window.and_then(title),
        ..Origin::default()
    }
}

/// The window must exist: a null parent would search the whole desktop.
fn process_of(window: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: stale handles are allowed, and `pid` outlives the call. No title
    // is given to search for, so no window is asked for its text.
    unsafe {
        // Store apps sit in a frame that belongs to another process.
        let app = FindWindowExW(
            Some(window),
            None,
            w!("Windows.UI.Core.CoreWindow"),
            PCWSTR::null(),
        );
        GetWindowThreadProcessId(app.unwrap_or(window), Some(&mut pid));
    }
    pid
}

fn title(window: HWND) -> Option<String> {
    // Room for the longest title we keep, even if every character takes two units.
    let mut buf = [0u16; MAX_TITLE * 2 + 1];
    // SAFETY: the slice is valid for the call. GetWindowTextW would send a
    // message to windows of our own process; this one never sends any.
    let len = unsafe { InternalGetWindowText(window, &mut buf) };
    let len = usize::try_from(len).unwrap_or(0).min(buf.len());
    clean_title(&String::from_utf16_lossy(&buf[..len]))
}

/// The window nearest the front, which is the one used last.
fn titled_window_of(pid: u32) -> Option<HWND> {
    struct Search {
        pid: u32,
        found: Option<HWND>,
    }

    unsafe extern "system" fn visit(window: HWND, search: LPARAM) -> BOOL {
        // SAFETY: `search` is the struct below, which outlives the enumeration.
        let search = unsafe { &mut *(search.0 as *mut Search) };
        // SAFETY: plain query.
        let visible = unsafe { IsWindowVisible(window) }.as_bool();
        if visible && process_of(window) == search.pid && title(window).is_some() {
            search.found = Some(window);
        }
        search.found.is_none().into()
    }

    let mut search = Search { pid, found: None };
    // Stopping early counts as an error, so the result says nothing.
    // SAFETY: the callback runs only during this call.
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&raw mut search as isize)) };
    search.found
}

fn executable(pid: u32) -> Option<String> {
    let mut buf = vec![0u16; MAX_PATH_UNITS];
    let mut len = buf.len() as u32;
    // SAFETY: the buffer and its length outlive the call, and the handle is
    // closed before returning.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let queried = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        queried.ok()?;
    }
    let path = String::from_utf16_lossy(buf.get(..len as usize)?);
    (!path.is_empty()).then_some(path)
}

// Asking for data can block for as long as the owner likes if it has not
// rendered it yet, so that happens on a thread we can leave behind.
fn page_address(owner: usize) -> Option<String> {
    // SAFETY: plain queries; IsHungAppWindow accepts any handle value.
    let html = unsafe {
        let html = RegisterClipboardFormatW(w!("HTML Format"));
        IsClipboardFormatAvailable(html).ok()?;
        if IsHungAppWindow(HWND(owner as *mut _)).as_bool() {
            return None;
        }
        html
    };
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("clipboard-address".into())
        .spawn(move || tx.send(read_address(html, owner)))
        .ok()?;
    rx.recv_timeout(DEADLINE).ok().flatten()
}

fn read_address(html: u32, owner: usize) -> Option<String> {
    let _open = OpenedClipboard::acquire()?;
    if number(clipboard_owner()) != owner {
        return None;
    }
    // SAFETY: the clipboard is open, so the memory stays valid while locked.
    unsafe {
        let global = HGLOBAL(GetClipboardData(html).ok()?.0);
        let ptr = GlobalLock(global);
        if ptr.is_null() {
            return None;
        }
        let data = std::slice::from_raw_parts(ptr as *const u8, GlobalSize(global));
        let address = address_in_html(data);
        let _ = GlobalUnlock(global);
        address
    }
}

/// The clipboard, opened for a window of ours. Without a window every opener
/// counts as the same one, and we could take it from a program still writing.
struct OpenedClipboard(HWND);

impl OpenedClipboard {
    fn acquire() -> Option<Self> {
        // SAFETY: the class is one of the system's and the strings are static.
        let window = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                PCWSTR::null(),
                Default::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .ok()?;
        for attempt in 0..OPEN_TRIES {
            if attempt > 0 {
                thread::sleep(OPEN_WAIT);
            }
            // SAFETY: the window is ours.
            if unsafe { OpenClipboard(Some(window)) }.is_ok() {
                return Some(Self(window));
            }
        }
        // SAFETY: the window is ours.
        let _ = unsafe { DestroyWindow(window) };
        None
    }
}

impl Drop for OpenedClipboard {
    fn drop(&mut self) {
        // SAFETY: this thread opened the clipboard and made the window.
        unsafe {
            let _ = CloseClipboard();
            let _ = DestroyWindow(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::sync::{Mutex, MutexGuard, OnceLock};
    use std::time::Instant;
    use std::{env, fs};
    use windows::Win32::Foundation::{HANDLE, LRESULT, WPARAM};
    use windows::Win32::System::DataExchange::{EmptyClipboard, SetClipboardData};
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc};
    use windows::Win32::UI::WindowsAndMessaging::{
        DefWindowProcW, DispatchMessageW, HWND_BOTTOM, MSG, PM_REMOVE, PeekMessageW,
        RegisterClassW, SMTO_NORMAL, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SendMessageTimeoutW,
        SetWindowPos, WINDOW_EX_STYLE, WM_NULL, WNDCLASSW, WS_CHILD, WS_EX_NOPARENTNOTIFY,
        WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };

    const ROLE: &str = "HOARDLING_ORIGIN_TEST";
    const HELPER: &str = "origin-helper.exe";
    const PAGE: &[u8] =
        b"Version:0.9\r\nSourceURL:https://ann:secret@example.com/page\r\n<html>hi</html>\0";

    /// A second program. It opens its windows, takes the clipboard through a
    /// hidden one and then never answers a message again.
    struct Program {
        child: Child,
        windows: Vec<usize>,
        _turn: MutexGuard<'static, ()>,
    }

    impl Program {
        /// `job` is what it does with the clipboard, see `take_clipboard`, or
        /// the number of a frame window to put its own window into.
        fn start(job: &str, titles: &[&str]) -> Program {
            static TURN: Mutex<()> = Mutex::new(());
            static COPY: OnceLock<std::path::PathBuf> = OnceLock::new();

            let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
            // Its own file name tells it apart from the program running the tests.
            let copy = COPY.get_or_init(|| {
                let own = env::current_exe().unwrap();
                let copy = own.with_file_name(HELPER);
                fs::copy(&own, &copy).unwrap();
                copy
            });
            let mut role = vec![job];
            role.extend(titles);
            let mut child = Command::new(copy)
                .args(["--exact", "windows::origin::tests::helper_program"])
                .args(["--ignored", "--nocapture"])
                .env(ROLE, role.join("|"))
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let output = BufReader::new(child.stdout.take().unwrap());
            let ready = output
                .lines()
                .map_while(Result::ok)
                .find_map(|line| line.strip_prefix("windows").map(str::to_string));
            let program = Program {
                child,
                windows: ready
                    .iter()
                    .flat_map(|line| line.split_whitespace())
                    .map(|window| window.parse().unwrap())
                    .collect(),
                _turn: turn,
            };
            assert!(ready.is_some(), "the helper program did not start");
            program
        }

        fn window(&self, at: usize) -> HWND {
            HWND(self.windows[at] as *mut _)
        }
    }

    impl Drop for Program {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    #[test]
    #[ignore = "the second program, started by the other tests"]
    fn helper_program() {
        let Ok(role) = env::var(ROLE) else {
            return;
        };
        let mut role = role.split('|');
        let job = role.next().unwrap();
        let windows: Vec<String> = role
            .map(|title| {
                let window = open_window(title);
                // Leaves the first one nearest the front.
                let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
                unsafe { SetWindowPos(window, Some(HWND_BOTTOM), 0, 0, 0, 0, flags) }.unwrap();
                number(Some(window)).to_string()
            })
            .collect();
        match job.parse::<usize>() {
            Ok(frame) => open_app_window(HWND(frame as *mut _)),
            Err(_) => take_clipboard(job),
        }
        println!("\nwindows {}", windows.join(" "));
        thread::sleep(Duration::from_secs(60));
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    fn open_window(title: &str) -> HWND {
        let title = wide(title);
        unsafe {
            CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                50,
                50,
                300,
                200,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap()
    }

    unsafe extern "system" fn app_proc(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    }

    fn open_app_window(frame: HWND) {
        let class = w!("Windows.UI.Core.CoreWindow");
        let info = WNDCLASSW {
            lpfnWndProc: Some(app_proc),
            lpszClassName: class,
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&info);
            CreateWindowExW(
                WS_EX_NOPARENTNOTIFY,
                class,
                PCWSTR::null(),
                WS_CHILD,
                0,
                0,
                10,
                10,
                Some(frame),
                None,
                None,
                None,
            )
            .unwrap();
        }
    }

    /// `page` puts a page on the clipboard, `promise` offers one that is never
    /// delivered.
    fn take_clipboard(job: &str) {
        unsafe {
            let html = RegisterClipboardFormatW(w!("HTML Format"));
            let owner = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                w!("hidden owner"),
                Default::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
            .unwrap();
            let opened = (0..100).any(|_| {
                let opened = OpenClipboard(Some(owner)).is_ok();
                if !opened {
                    thread::sleep(OPEN_WAIT);
                }
                opened
            });
            assert!(opened, "the helper could not open the clipboard");
            EmptyClipboard().unwrap();
            if job == "promise" {
                let _ = SetClipboardData(html, None);
            } else {
                let global = GlobalAlloc(GMEM_MOVEABLE, PAGE.len()).unwrap();
                let ptr = GlobalLock(global);
                std::ptr::copy_nonoverlapping(PAGE.as_ptr(), ptr as *mut u8, PAGE.len());
                let _ = GlobalUnlock(global);
                SetClipboardData(html, Some(HANDLE(global.0))).unwrap();
            }
            CloseClipboard().unwrap();
        }
    }

    fn assert_is_helper(origin: &Origin) {
        assert_eq!(origin.program.as_deref(), Some(HELPER));
        let expected = env::current_exe().unwrap().with_file_name(HELPER);
        let path = origin.path.as_deref().unwrap();
        assert_eq!(
            fs::canonicalize(path).unwrap(),
            fs::canonicalize(expected).unwrap()
        );
    }

    fn own_name() -> String {
        let own = env::current_exe().unwrap();
        own.file_name().unwrap().to_string_lossy().into_owned()
    }

    fn close(window: HWND) {
        unsafe { DestroyWindow(window) }.unwrap();
    }

    #[test]
    fn the_owner_counts_and_not_the_window_in_front() {
        let _program = Program::start("page", &["Invoice", "Older invoice"]);
        let front = open_window("Letter");
        let origin = judge(clipboard_owner(), Some(front), 0);
        close(front);
        assert_is_helper(&origin);
        assert_eq!(origin.window_title.as_deref(), Some("Invoice"));
        assert!(!origin.guessed);
    }

    #[test]
    fn of_the_owners_windows_the_one_in_front_counts() {
        let program = Program::start("page", &["Invoice", "Older invoice"]);
        let origin = judge(clipboard_owner(), Some(program.window(1)), 0);
        assert_eq!(origin.window_title.as_deref(), Some("Older invoice"));
        assert!(!origin.guessed);
    }

    #[test]
    fn a_helper_without_a_window_is_named_and_the_title_is_a_guess() {
        let _program = Program::start("page", &[]);
        let front = open_window("Letter");
        let origin = judge(clipboard_owner(), Some(front), 0);
        let nothing_in_front = judge(clipboard_owner(), None, 0);
        close(front);
        assert_is_helper(&origin);
        assert_eq!(origin.window_title.as_deref(), Some("Letter"));
        assert!(origin.guessed);
        assert_is_helper(&nothing_in_front);
        assert_eq!(nothing_in_front.window_title, None);
        assert!(!nothing_in_front.guessed);
    }

    #[test]
    fn an_unknown_owner_is_a_guess_but_never_ourselves() {
        let front = open_window("Letter");
        let origin = judge(None, Some(front), 0);
        let ours = judge(None, Some(front), unsafe { GetCurrentProcessId() });
        close(front);
        assert_eq!(origin.program, Some(own_name()));
        assert_eq!(origin.window_title.as_deref(), Some("Letter"));
        assert!(origin.guessed);
        assert_eq!(ours, Origin::default());
        // A handle that is no longer a window.
        assert_eq!(judge(Some(front), None, 0), Origin::default());
    }

    #[test]
    fn a_store_app_is_found_inside_its_frame() {
        let (tx, rx) = mpsc::channel();
        let (stop, stopped) = mpsc::channel::<()>();
        // The frame has to answer while the other program moves in.
        let frame = thread::spawn(move || {
            let frame = open_window("Photos");
            tx.send(number(Some(frame))).unwrap();
            while stopped.recv_timeout(Duration::from_millis(5)) == Err(TIMEOUT) {
                let mut message = MSG::default();
                unsafe {
                    while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&message);
                    }
                }
            }
        });
        let window = rx.recv().unwrap();
        let program = Program::start(&window.to_string(), &[]);
        let origin = judge(None, Some(HWND(window as *mut _)), 0);
        drop(program);
        drop(stop);
        frame.join().unwrap();
        assert_is_helper(&origin);
        assert_eq!(origin.window_title.as_deref(), Some("Photos"));
    }

    const TIMEOUT: mpsc::RecvTimeoutError = mpsc::RecvTimeoutError::Timeout;

    #[test]
    fn a_program_that_never_answers_does_not_hold_us_up() {
        let program = Program::start("page", &["Invoice"]);
        let answered = unsafe {
            SendMessageTimeoutW(
                program.window(0),
                WM_NULL,
                WPARAM(0),
                LPARAM(0),
                SMTO_NORMAL,
                200,
                None,
            )
        };
        assert_eq!(answered.0, 0, "the helper should not answer");

        let start = Instant::now();
        let seen = look();
        assert!(start.elapsed() < Duration::from_millis(500));
        assert_is_helper(&seen.origin);
        assert_eq!(seen.origin.window_title.as_deref(), Some("Invoice"));
    }

    #[test]
    fn a_stuck_window_of_our_own_does_not_hold_us_up() {
        let (tx, rx) = mpsc::channel();
        let stuck = thread::spawn(move || {
            tx.send(number(Some(open_window("Stuck")))).unwrap();
            thread::sleep(Duration::from_secs(2));
        });
        let window = HWND(rx.recv().unwrap() as *mut _);
        let start = Instant::now();
        assert_eq!(title(window).as_deref(), Some("Stuck"));
        assert!(start.elapsed() < Duration::from_secs(1));
        stuck.join().unwrap();
    }

    #[test]
    fn the_page_address_comes_without_the_password() {
        let _program = Program::start("page", &["Invoice"]);
        let origin = origin(look());
        assert_is_helper(&origin);
        assert_eq!(origin.window_title.as_deref(), Some("Invoice"));
        assert_eq!(
            origin.page_address.as_deref(),
            Some("https://example.com/page")
        );
        assert!(!origin.guessed);
    }

    #[test]
    fn the_address_of_a_later_copy_is_left_out() {
        let first = Program::start("page", &["Invoice"]);
        let seen = look();
        drop(first);
        let _second = Program::start("page", &["Other"]);
        let origin = origin(seen);
        assert_eq!(origin.window_title.as_deref(), Some("Invoice"));
        assert_eq!(origin.page_address, None);
    }

    #[test]
    fn a_promised_page_that_never_comes_costs_a_second() {
        let program = Program::start("promise", &["Invoice"]);
        let start = Instant::now();
        let origin = origin(look());
        assert!(start.elapsed() < Duration::from_secs(3));
        assert_eq!(origin.window_title.as_deref(), Some("Invoice"));
        assert_eq!(origin.page_address, None);

        drop(program);
        let free = (0..50).any(|_| OpenedClipboard::acquire().is_some());
        assert!(free, "the clipboard stayed open after the owner was gone");
    }
}
