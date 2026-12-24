use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{HGLOBAL, HWND, LPARAM};
use windows::Win32::System::DataExchange::{
    GetClipboardData, GetClipboardOwner, IsClipboardFormatAvailable, RegisterClipboardFormatW,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetShellWindow, InternalGetWindowText, IsHungAppWindow,
    IsWindowVisible,
};
use windows::core::{BOOL, w};

use super::owner::{OpenedClipboard, executable, file_name, is_same_copy, process_of, sequence};
use crate::origin::{MAX_TITLE, Origin, address_in_html, clean_title};

const DEADLINE: Duration = Duration::from_secs(1);

/// What `look` found, to hand to `origin` on the worker thread.
#[derive(Debug, Clone)]
pub struct Seen {
    origin: Origin,
    sequence: u32,
}

/// Call this as soon as the clipboard changes, before focus or a title moves
/// on. It only asks the system, never another program, so it is quick enough
/// for the listener's callback even when the program that copied has hung.
pub fn look() -> Seen {
    // Taken first, so that a copy made during the rest counts as a later one.
    let sequence = sequence();
    // SAFETY: plain queries with no pointers.
    let (front, own_pid) = unsafe { (GetForegroundWindow(), GetCurrentProcessId()) };
    Seen {
        origin: judge(clipboard_owner(), Some(front), own_pid),
        sequence,
    }
}

/// Adds the page address, for which it has to open the clipboard. Call it on
/// the worker thread once `clipboard::read` has returned a clip: that turns
/// away private clips and has already waited for a slow owner. It returns
/// within about a second. Title and address are left out if something else has
/// been copied since `look`, because the clip that was read may be the later one.
pub fn origin(seen: Seen) -> Origin {
    let page_address = page_address(seen.sequence);
    if is_same_copy(seen.sequence) {
        Origin {
            page_address,
            ..seen.origin
        }
    } else {
        Origin {
            window_title: None,
            ..seen.origin
        }
    }
}

fn clipboard_owner() -> Option<HWND> {
    // SAFETY: plain query. It fails when nobody owns the clipboard.
    unsafe { GetClipboardOwner() }.ok()
}

fn judge(owner: Option<HWND>, front: Option<HWND>, own_pid: u32) -> Origin {
    let front = front
        .and_then(|window| Some((window, process_of(window)?)))
        .filter(|(_, pid)| *pid != own_pid);
    let owner = owner.and_then(process_of).map(|pid| {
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
        program: path.as_deref().and_then(file_name),
        path,
        window_title: window.and_then(title),
        ..Origin::default()
    }
}

fn title(window: HWND) -> Option<String> {
    // The desktop has a title that nobody ever sees.
    // SAFETY: plain query.
    if window == unsafe { GetShellWindow() } {
        return None;
    }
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
        if visible && process_of(window) == Some(search.pid) && title(window).is_some() {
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

// Asking for data can block for as long as the owner likes if it has not
// rendered it yet, so that happens on a thread we can leave behind.
fn page_address(seen: u32) -> Option<String> {
    // SAFETY: plain queries.
    let html = unsafe {
        let html = RegisterClipboardFormatW(w!("HTML Format"));
        IsClipboardFormatAvailable(html).ok()?;
        if clipboard_owner().is_some_and(|owner| IsHungAppWindow(owner).as_bool()) {
            return None;
        }
        html
    };
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("clipboard-address".into())
        .spawn(move || tx.send(read_address(html, seen)))
        .ok()?;
    rx.recv_timeout(DEADLINE).ok().flatten()
}

fn read_address(html: u32, seen: u32) -> Option<String> {
    let _open = OpenedClipboard::acquire().ok()?;
    if !is_same_copy(seen) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::clipboard;
    use std::io::{BufRead, BufReader, Lines, Write};
    use std::process::{Child, ChildStdout, Command, Stdio};
    use std::sync::{Mutex, MutexGuard, OnceLock};
    use std::time::Instant;
    use std::{env, fs};
    use windows::Win32::Foundation::{HANDLE, LRESULT, WPARAM};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, HWND_BOTTOM,
        HWND_MESSAGE, MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SMTO_NORMAL, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SendMessageTimeoutW, SetWindowPos, WM_NULL, WM_RENDERFORMAT,
        WNDCLASSW, WS_CHILD, WS_EX_NOPARENTNOTIFY, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };
    use windows::core::PCWSTR;

    const ROLE: &str = "HOARDLING_ORIGIN_TEST";
    const HELPER: &str = "origin-helper.exe";
    const PAGE: &[u8] =
        b"Version:0.9\r\nSourceURL:https://ann:secret@example.com/page\r\n<!--StartFragment-->hi<!--EndFragment-->\0";
    const OTHER_PAGE: &[u8] =
        b"Version:0.9\r\nSourceURL:https://example.com/other\r\n<!--StartFragment-->ho<!--EndFragment-->\0";

    /// A second program. It opens its windows, takes the clipboard through a
    /// hidden one and then never answers a message again, unless its job is to
    /// deliver a page.
    struct Program {
        child: Child,
        output: Lines<BufReader<ChildStdout>>,
        windows: Vec<usize>,
        _turn: MutexGuard<'static, ()>,
    }

    impl Program {
        /// `job` is one of
        /// - `page`: puts a page on the clipboard, and another at `copy_again`,
        /// - `promise`: offers a page and never delivers it,
        /// - `deliver`: offers a page and delivers it when asked,
        /// - the number of a frame window to put its own window into.
        fn start(job: &str, titles: &[&str]) -> Program {
            static COPY: OnceLock<std::path::PathBuf> = OnceLock::new();

            let turn = turn();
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
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let output = BufReader::new(child.stdout.take().unwrap()).lines();
            let mut program = Program {
                child,
                output,
                windows: Vec::new(),
                _turn: turn,
            };
            let ready = program.wait_for("windows");
            program.windows = ready
                .split_whitespace()
                .map(|window| window.parse().unwrap())
                .collect();
            program
        }

        fn wait_for(&mut self, word: &str) -> String {
            self.output
                .by_ref()
                .map_while(Result::ok)
                .find_map(|line| line.strip_prefix(word).map(str::to_string))
                .expect("the helper program stopped")
        }

        fn copy_again(&mut self) {
            writeln!(self.child.stdin.as_ref().unwrap()).unwrap();
            self.wait_for("copied");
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

    // The clipboard belongs to the whole desktop session, so tests take turns.
    fn turn() -> MutexGuard<'static, ()> {
        static TURN: Mutex<()> = Mutex::new(());
        TURN.lock().unwrap_or_else(|e| e.into_inner())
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
                (window.0 as usize).to_string()
            })
            .collect();
        let owner = open_hidden_window();
        match job {
            "page" => copy(owner, Some(PAGE)),
            "promise" | "deliver" => copy(owner, None),
            frame => open_app_window(HWND(frame.parse::<usize>().unwrap() as *mut _)),
        }
        println!("\nwindows {}", windows.join(" "));
        if job == "deliver" {
            loop {
                pump();
                thread::sleep(Duration::from_millis(5));
            }
        }
        for _ in std::io::stdin().lines() {
            copy(owner, Some(OTHER_PAGE));
            println!("\ncopied");
        }
    }

    fn pump() {
        let mut message = MSG::default();
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        }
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

    unsafe extern "system" fn window_proc(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == WM_RENDERFORMAT {
            put(Some(PAGE));
        }
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    }

    fn register_class(class: PCWSTR) {
        let info = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            lpszClassName: class,
            ..Default::default()
        };
        unsafe { RegisterClassW(&info) };
    }

    fn open_app_window(frame: HWND) {
        let class = w!("Windows.UI.Core.CoreWindow");
        register_class(class);
        unsafe {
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

    fn open_hidden_window() -> HWND {
        let class = w!("HoardlingOriginOwner");
        register_class(class);
        unsafe {
            CreateWindowExW(
                Default::default(),
                class,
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
        }
        .unwrap()
    }

    fn copy(owner: HWND, page: Option<&[u8]>) {
        let opened = (0..100).any(|_| {
            let opened = unsafe { OpenClipboard(Some(owner)) }.is_ok();
            if !opened {
                thread::sleep(Duration::from_millis(20));
            }
            opened
        });
        assert!(opened, "the test could not open the clipboard");
        unsafe { EmptyClipboard() }.unwrap();
        put(page);
        unsafe { CloseClipboard() }.unwrap();
    }

    /// Without a page it is only promised.
    fn put(page: Option<&[u8]>) {
        unsafe {
            let html = RegisterClipboardFormatW(w!("HTML Format"));
            let Some(page) = page else {
                let _ = SetClipboardData(html, None);
                return;
            };
            let global = GlobalAlloc(GMEM_MOVEABLE, page.len()).unwrap();
            let ptr = GlobalLock(global);
            std::ptr::copy_nonoverlapping(page.as_ptr(), ptr as *mut u8, page.len());
            let _ = GlobalUnlock(global);
            SetClipboardData(html, Some(HANDLE(global.0))).unwrap();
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
    fn the_desktop_has_no_title() {
        assert_eq!(title(unsafe { GetShellWindow() }), None);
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
            tx.send(frame.0 as usize).unwrap();
            while stopped.recv_timeout(Duration::from_millis(5)) == Err(TIMEOUT) {
                pump();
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
            tx.send(open_window("Stuck").0 as usize).unwrap();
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
    fn a_later_copy_by_another_program_lends_nothing() {
        let first = Program::start("page", &["Invoice"]);
        let seen = look();
        drop(first);
        let _second = Program::start("page", &["Other"]);
        let origin = origin(seen);
        assert_is_helper(&origin);
        assert_eq!(origin.page_address, None);
        assert_eq!(origin.window_title, None);
    }

    #[test]
    fn a_later_copy_by_the_same_owner_lends_nothing() {
        let mut program = Program::start("page", &["Invoice"]);
        let seen = look();
        let owner = clipboard_owner();
        program.copy_again();
        assert_eq!(clipboard_owner(), owner);
        let origin = origin(seen);
        assert_is_helper(&origin);
        assert_eq!(origin.page_address, None);
        assert_eq!(origin.window_title, None);
    }

    #[test]
    fn a_later_copy_without_an_owner_lends_nothing() {
        let _turn = turn();
        let copy_without_owner = |page| {
            let owner = open_hidden_window();
            copy(owner, Some(page));
            close(owner);
            assert_eq!(clipboard_owner(), None);
        };
        copy_without_owner(PAGE);
        let page = origin(look()).page_address;
        assert_eq!(page.as_deref(), Some("https://example.com/page"));
        let seen = look();
        copy_without_owner(OTHER_PAGE);
        let origin = origin(seen);
        assert_eq!(origin.page_address, None);
        assert_eq!(origin.window_title, None);
    }

    #[test]
    fn a_page_delivered_on_request_keeps_its_address() {
        let _program = Program::start("deliver", &["Invoice"]);
        let seen = look();
        let clip = clipboard::read();
        // Past the test harness's capture: it shows whether delivering counts
        // as a change to the clipboard.
        let _ = writeln!(
            std::io::stderr(),
            "clipboard number: {} promised, {} delivered",
            seen.sequence,
            sequence()
        );
        assert!(clip.unwrap().is_some());
        let origin = origin(seen);
        assert_eq!(origin.window_title.as_deref(), Some("Invoice"));
        assert_eq!(
            origin.page_address.as_deref(),
            Some("https://example.com/page")
        );
    }

    #[test]
    fn what_we_write_ourselves_is_a_later_copy() {
        let _program = Program::start("deliver", &["Invoice"]);
        let seen = look();
        assert!(clipboard::read().unwrap().is_some());
        let text = hoardling_core::Format {
            name: "text/plain".to_string(),
            data: b"ours".to_vec(),
        };
        clipboard::write(&[text]).unwrap();
        assert_eq!(origin(seen).window_title, None);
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
        let free = (0..50).any(|_| OpenedClipboard::acquire().is_ok());
        assert!(free, "the clipboard stayed open after the owner was gone");
    }
}
