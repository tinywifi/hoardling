use crate::{Blocked, Error, Pasted};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TokenIntegrityLevel,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, GetProcessTimes,
    OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN,
    VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetDesktopWindow, GetForegroundWindow, GetShellWindow, GetWindowThreadProcessId,
    IsIconic, IsWindow, SW_RESTORE, SetForegroundWindow, ShowWindow,
};

static TARGET: Mutex<Option<Target>> = Mutex::new(None);

const FOCUS_WAIT: Duration = Duration::from_millis(300);
const FOCUS_POLL: Duration = Duration::from_millis(10);

// Never mapped to anything; a tap on it stops a lone Alt or Win release from
// opening the menu bar or the Start menu.
const UNASSIGNED_KEY: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);

const MODIFIERS: [VIRTUAL_KEY; 8] = [
    VK_LSHIFT,
    VK_RSHIFT,
    VK_LCONTROL,
    VK_RCONTROL,
    VK_LMENU,
    VK_RMENU,
    VK_LWIN,
    VK_RWIN,
];

/// Call from the main thread, when the hotkey fires and before our window opens. With the taskbar
/// or the desktop in front there is no target, rather than the one from last time.
pub fn remember_target() {
    // SAFETY: plain queries with no pointers.
    let (hwnd, own_pid) = unsafe { (GetForegroundWindow(), GetCurrentProcessId()) };
    let found = Target::capture(hwnd);
    if found.as_ref().is_some_and(|target| target.pid == own_pid) {
        return;
    }
    *lock_target() = found.filter(|_| is_usable(hwnd, own_pid));
}

/// Blocks for up to 300 ms waiting for the target to come forward, so call it
/// from the worker thread. It touches no thread-bound state and works from any thread.
pub fn paste() -> Result<Pasted, Error> {
    let target = lock_target().clone();
    let Some(target) = target else {
        return Ok(Pasted::OnlyCopied(Blocked::NoTarget));
    };
    // SAFETY: plain query.
    paste_to(&target, unsafe { GetCurrentProcessId() })
}

// A window handle can be reused by another window after the first closes, so
// the owning thread, process and process start time are kept with it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    hwnd: usize,
    thread: u32,
    pid: u32,
    started: Option<u64>,
}

impl Target {
    fn capture(hwnd: HWND) -> Option<Target> {
        let mut pid = 0u32;
        // SAFETY: `pid` outlives the call.
        let thread = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if thread == 0 || pid == 0 {
            return None;
        }
        Some(Target {
            hwnd: hwnd.0 as usize,
            thread,
            pid,
            started: process_start(pid),
        })
    }

    fn handle(&self) -> HWND {
        HWND(self.hwnd as *mut _)
    }
}

fn lock_target() -> MutexGuard<'static, Option<Target>> {
    TARGET
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn paste_to(target: &Target, own_pid: u32) -> Result<Pasted, Error> {
    let hwnd = target.handle();
    // SAFETY: IsWindow accepts any handle value.
    let alive = unsafe { IsWindow(Some(hwnd)) }.as_bool();
    if !alive || Target::capture(hwnd).as_ref() != Some(target) || !is_usable(hwnd, own_pid) {
        return Ok(Pasted::OnlyCopied(Blocked::NoTarget));
    }
    if is_elevated_relative_to_us(hwnd) {
        return Ok(Pasted::OnlyCopied(Blocked::ElevatedTarget));
    }
    if !bring_to_front(hwnd) {
        return Ok(Pasted::OnlyCopied(Blocked::NotInFront));
    }
    send_paste_keys(&held_modifiers())?;
    Ok(Pasted::Sent)
}

fn process_start(pid: u32) -> Option<u64> {
    // SAFETY: the handle is closed before returning; the out values live on our stack.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut created, mut exited, mut kernel, mut user) = Default::default();
        let got = GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user);
        let _ = CloseHandle(process);
        got.ok()?;
        Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }
}

fn is_usable(hwnd: HWND, own_pid: u32) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    // SAFETY: plain queries; `pid` outlives the call.
    unsafe {
        if hwnd == GetDesktopWindow() || hwnd == GetShellWindow() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == own_pid {
            return false;
        }
    }
    !is_shell_class(&class_name(hwnd))
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 64];
    // SAFETY: the slice is valid for the call.
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    let len = usize::try_from(len).unwrap_or(0).min(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

fn is_shell_class(class: &str) -> bool {
    matches!(
        class,
        "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Progman"
            | "WorkerW"
            // Where the tray icons go that do not fit, on Windows 10 and on 11.
            | "NotifyIconOverflowWindow"
            | "TopLevelWindowForOverflowXamlIsland"
    )
}

fn is_elevated_relative_to_us(target: HWND) -> bool {
    let mut pid = 0u32;
    // SAFETY: `pid` outlives the call.
    unsafe { GetWindowThreadProcessId(target, Some(&mut pid)) };
    let theirs = process_integrity(pid);
    // SAFETY: the pseudo handle needs no closing.
    let ours = token_integrity(unsafe { GetCurrentProcess() });
    blocks_paste(ours, theirs)
}

// An unreadable level on either side counts as elevated: refusing to type is
// safer than typing into something we cannot reason about.
fn blocks_paste(ours: Option<u32>, theirs: Option<u32>) -> bool {
    match (ours, theirs) {
        (Some(ours), Some(theirs)) => theirs > ours,
        _ => true,
    }
}

fn process_integrity(pid: u32) -> Option<u32> {
    if pid == 0 {
        return None;
    }
    // SAFETY: the handle is closed before returning.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let level = token_integrity(process);
        let _ = CloseHandle(process);
        level
    }
}

fn token_integrity(process: HANDLE) -> Option<u32> {
    // SAFETY: the buffer is sized by the first call and 8-byte aligned for the
    // label struct; the token handle is closed before returning.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        let level = read_integrity_rid(token);
        let _ = CloseHandle(token);
        level
    }
}

unsafe fn read_integrity_rid(token: HANDLE) -> Option<u32> {
    unsafe {
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut needed);
        if needed == 0 {
            return None;
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
        .ok()?;
        let label = &*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>();
        let sid = label.Label.Sid;
        let count = *GetSidSubAuthorityCount(sid);
        if count == 0 {
            return None;
        }
        Some(*GetSidSubAuthority(sid, u32::from(count) - 1))
    }
}

fn bring_to_front(target: HWND) -> bool {
    // SAFETY: handle-only calls on a window we just checked exists.
    unsafe {
        if IsIconic(target).as_bool() {
            let _ = ShowWindow(target, SW_RESTORE);
        }
        if !SetForegroundWindow(target).as_bool() {
            force_foreground(target);
        }
    }
    let deadline = Instant::now() + FOCUS_WAIT;
    loop {
        // SAFETY: plain query.
        if unsafe { GetForegroundWindow() } == target {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(FOCUS_POLL);
    }
}

// Windows refuses focus changes from a thread that does not own the input
// focus; sharing the current owner's input queue for a moment lifts that.
unsafe fn force_foreground(target: HWND) {
    unsafe {
        let owner = GetWindowThreadProcessId(GetForegroundWindow(), None);
        let ours = GetCurrentThreadId();
        if owner == 0 || owner == ours {
            return;
        }
        let _ = AttachThreadInput(ours, owner, true);
        let _ = SetForegroundWindow(target);
        let _ = AttachThreadInput(ours, owner, false);
    }
}

fn held_modifiers() -> Vec<VIRTUAL_KEY> {
    MODIFIERS
        .into_iter()
        // SAFETY: plain query. The top bit means the key is down right now.
        .filter(|key| unsafe { GetAsyncKeyState(i32::from(key.0)) } < 0)
        .collect()
}

// Each step is a key and whether it goes up.
fn key_steps(held: &[VIRTUAL_KEY]) -> Vec<(VIRTUAL_KEY, bool)> {
    let mut steps = Vec::new();
    if held
        .iter()
        .any(|key| matches!(*key, VK_LMENU | VK_RMENU | VK_LWIN | VK_RWIN))
    {
        steps.push((UNASSIGNED_KEY, false));
        steps.push((UNASSIGNED_KEY, true));
    }
    steps.extend(held.iter().map(|key| (*key, true)));
    steps.extend([
        (VK_CONTROL, false),
        (VK_V, false),
        (VK_V, true),
        (VK_CONTROL, true),
    ]);
    steps
}

fn key_input(key: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                wScan: 0,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send_paste_keys(held: &[VIRTUAL_KEY]) -> Result<(), Error> {
    let inputs: Vec<INPUT> = key_steps(held)
        .into_iter()
        .map(|(key, up)| key_input(key, up))
        .collect();
    // SAFETY: the slice and struct size describe valid INPUT records.
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize == inputs.len() {
        return Ok(());
    }
    // Whichever of these went down must not stay down; an extra key-up is harmless.
    let cleanup_sent = if sent == 0 {
        0
    } else {
        let ups = [UNASSIGNED_KEY, VK_V, VK_CONTROL].map(|key| key_input(key, true));
        // SAFETY: as above.
        unsafe { SendInput(&ups, std::mem::size_of::<INPUT>() as i32) }
    };
    Err(Error::Os(format!(
        "the system accepted {sent} of {} key events (cleanup released {cleanup_sent} of 3 keys)",
        inputs.len()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE,
        PeekMessageW, RegisterClassW, SW_SHOW, WM_KEYDOWN, WNDCLASSW, WS_EX_TOPMOST,
        WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };
    use windows::core::w;

    static GOT_CTRL_V: AtomicBool = AtomicBool::new(false);

    unsafe extern "system" fn probe_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: called by the system on the thread that owns the window.
        unsafe {
            if msg == WM_KEYDOWN
                && wparam.0 == usize::from(VK_V.0)
                && GetKeyState(VK_CONTROL.0.into()) < 0
            {
                GOT_CTRL_V.store(true, Ordering::SeqCst);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }

    fn open_probe_window() -> HWND {
        let class = w!("HoardlingPasteProbe");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(probe_proc),
            lpszClassName: class,
            ..Default::default()
        };
        // SAFETY: the class and title strings are static.
        unsafe {
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST,
                class,
                w!("probe"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                100,
                100,
                300,
                200,
                None,
                None,
                None,
                None,
            )
            .expect("probe window");
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            hwnd
        }
    }

    fn pump_until(done: impl Fn() -> bool, limit: Duration) {
        let deadline = Instant::now() + limit;
        while !done() && Instant::now() < deadline {
            let mut msg = MSG::default();
            // SAFETY: standard message pump on the creating thread.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn pastes_into_a_window_we_open() {
        let hwnd = open_probe_window();
        let target = Target::capture(hwnd).expect("probe target");
        let result = paste_to(&target, 0);
        pump_until(|| GOT_CTRL_V.load(Ordering::SeqCst), Duration::from_secs(3));
        // SAFETY: we own the window.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        assert_eq!(result.unwrap(), Pasted::Sent);
        assert!(GOT_CTRL_V.load(Ordering::SeqCst), "window never saw Ctrl+V");
    }

    #[test]
    fn closed_target_gives_no_target() {
        let hwnd = open_probe_window();
        let target = Target::capture(hwnd).expect("probe target");
        // SAFETY: we own the window.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        assert_eq!(
            paste_to(&target, 0).unwrap(),
            Pasted::OnlyCopied(Blocked::NoTarget)
        );
    }

    #[test]
    fn a_reused_handle_with_another_owner_gives_no_target() {
        let hwnd = open_probe_window();
        let mut target = Target::capture(hwnd).expect("probe target");
        target.pid += 1;
        let result = paste_to(&target, 0);
        // SAFETY: we own the window.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        assert_eq!(result.unwrap(), Pasted::OnlyCopied(Blocked::NoTarget));
    }

    #[test]
    fn with_nothing_remembered_there_is_no_target() {
        *lock_target() = None;
        assert_eq!(paste().unwrap(), Pasted::OnlyCopied(Blocked::NoTarget));
    }

    #[test]
    fn our_own_windows_are_not_remembered() {
        let hwnd = open_probe_window();
        // SAFETY: plain query.
        assert!(!is_usable(hwnd, unsafe { GetCurrentProcessId() }));
        // SAFETY: we own the window.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn desktop_and_taskbar_are_not_targets() {
        // SAFETY: plain queries.
        unsafe {
            assert!(!is_usable(GetDesktopWindow(), 0));
            assert!(!is_usable(GetShellWindow(), 0));
        }
        assert!(is_shell_class("Shell_TrayWnd"));
        assert!(is_shell_class("Shell_SecondaryTrayWnd"));
        assert!(is_shell_class("TopLevelWindowForOverflowXamlIsland"));
        assert!(!is_shell_class("Notepad"));
    }

    #[test]
    fn higher_or_unknown_integrity_blocks() {
        assert!(!blocks_paste(Some(0x2000), Some(0x2000)));
        assert!(!blocks_paste(Some(0x3000), Some(0x2000)));
        assert!(blocks_paste(Some(0x2000), Some(0x3000)));
        assert!(blocks_paste(Some(0x2000), None));
        assert!(blocks_paste(None, Some(0x2000)));
    }

    #[test]
    fn plain_paste_is_four_events() {
        assert_eq!(
            key_steps(&[]),
            vec![
                (VK_CONTROL, false),
                (VK_V, false),
                (VK_V, true),
                (VK_CONTROL, true)
            ]
        );
    }

    #[test]
    fn held_modifiers_are_released_and_not_pressed_again() {
        let steps = key_steps(&[VK_LSHIFT, VK_LMENU]);
        assert_eq!(steps[0], (UNASSIGNED_KEY, false));
        assert_eq!(steps[1], (UNASSIGNED_KEY, true));
        assert_eq!(steps[2], (VK_LSHIFT, true));
        assert_eq!(steps[3], (VK_LMENU, true));
        assert!(
            !steps
                .iter()
                .any(|&(key, up)| !up && (key == VK_LSHIFT || key == VK_LMENU))
        );
        assert_eq!(steps.last(), Some(&(VK_CONTROL, true)));
    }

    #[test]
    fn shift_alone_needs_no_filler_key() {
        let steps = key_steps(&[VK_RSHIFT]);
        assert_eq!(steps[0], (VK_RSHIFT, true));
        assert!(!steps.iter().any(|&(key, _)| key == UNASSIGNED_KEY));
    }
}
