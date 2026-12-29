//! Two setups at the same time would get in each other's way.

/// False if there is another one. If it has a window, that comes to the front.
#[cfg(windows)]
pub fn is_alone() -> bool {
    use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    use windows::core::w;
    // SAFETY: the names are constants. The handle stays open until this program ends.
    unsafe {
        let alone = match CreateMutexW(None, false, w!("HoardlingSetup")) {
            Ok(_) => GetLastError() != ERROR_ALREADY_EXISTS,
            // One that runs as administrator does not let us have it.
            Err(e) => e.code() != ERROR_ACCESS_DENIED.to_hresult(),
        };
        if !alone {
            // The titles are in ui/setup.slint.
            for title in [w!("Hoardling Setup"), w!("Uninstall Hoardling")] {
                if let Ok(window) = FindWindowW(None, title) {
                    let _ = ShowWindow(window, SW_RESTORE);
                    let _ = SetForegroundWindow(window);
                }
            }
        }
        alone
    }
}

#[cfg(not(windows))]
pub fn is_alone() -> bool {
    true
}
