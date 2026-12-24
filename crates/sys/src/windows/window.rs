use crate::Error;
use raw_window_handle::{RawWindowHandle, WindowHandle};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetWindowLongW, GetWindowThreadProcessId, HWND_NOTOPMOST, HWND_TOPMOST,
    STYLESTRUCT, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow, SetWindowLongW,
    SetWindowPos, WM_NCDESTROY, WM_STYLECHANGING, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};

// Any number that no other subclass with the same function uses.
const SUBCLASS: usize = 1;

/// Keeps the window out of the taskbar and out of Alt+Tab, also when the
/// toolkit writes the styles again, which winit does each time it shows or
/// hides the window.
pub fn prepare(window: WindowHandle<'_>) -> Result<(), Error> {
    let hwnd = own_window(window)?;
    // SAFETY: the window belongs to this thread, and the function needs no data.
    unsafe {
        if !SetWindowSubclass(hwnd, Some(keep_style), SUBCLASS, 0).as_bool() {
            return Err(Error::Os("cannot follow the style of the window".into()));
        }
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        SetWindowLongW(hwnd, GWL_EXSTYLE, out_of_the_taskbar(style) as i32);
    }
    Ok(())
}

/// Puts the window above all others, or without `on_top` above those that do
/// not stay on top themselves. The keyboard stays with the app that has it
/// unless `activate` is set.
pub fn raise(window: WindowHandle<'_>, on_top: bool, activate: bool) -> Result<(), Error> {
    let hwnd = own_window(window)?;
    let put = |place| {
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        // SAFETY: changes only the order of the windows.
        unsafe { SetWindowPos(hwnd, Some(place), 0, 0, 0, 0, flags) }
            .map_err(|e| Error::Os(format!("cannot put the window above the others: {e}")))
    };
    put(HWND_TOPMOST)?;
    if !on_top {
        // Only in this order does it end up above the app in front.
        put(HWND_NOTOPMOST)?;
    }
    // SAFETY: the window is ours.
    if activate && !unsafe { SetForegroundWindow(hwnd) }.as_bool() {
        return Err(Error::Os(
            "Windows did not give the window the keyboard".into(),
        ));
    }
    Ok(())
}

fn own_window(window: WindowHandle<'_>) -> Result<HWND, Error> {
    let RawWindowHandle::Win32(handle) = window.as_raw() else {
        return Err(Error::Os("this is not a window of Windows".into()));
    };
    let hwnd = HWND(handle.hwnd.get() as *mut _);
    // SAFETY: plain queries, which give 0 for a window that is gone.
    if unsafe { GetWindowThreadProcessId(hwnd, None) != GetCurrentThreadId() } {
        return Err(Error::Os(
            "the window is gone or belongs to another thread".into(),
        ));
    }
    Ok(hwnd)
}

fn out_of_the_taskbar(style: u32) -> u32 {
    style & !WS_EX_APPWINDOW.0 | WS_EX_TOOLWINDOW.0
}

unsafe extern "system" fn keep_style(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    // SAFETY: passes on what the system sent.
    let result = unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
    if message == WM_STYLECHANGING && wparam.0 as i32 == GWL_EXSTYLE.0 {
        // SAFETY: with this message the system passes a pointer to the styles,
        // and it takes over what is in there afterwards.
        let styles = unsafe { &mut *(lparam.0 as *mut STYLESTRUCT) };
        styles.styleNew = out_of_the_taskbar(styles.styleNew);
    }
    if message == WM_NCDESTROY {
        // SAFETY: the last message, and removing is asked for before the end.
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(keep_style), SUBCLASS);
        }
    }
    result
}
