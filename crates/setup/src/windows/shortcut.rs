//! Shortcuts in the Start menu.

use std::path::Path;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoUninitialize, IPersistFile,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::core::{HSTRING, Interface, Result};

/// Sets COM up for this thread, unless somebody did already.
struct Com(bool);

impl Com {
    fn start() -> Com {
        // SAFETY: what is started here is ended once, by `drop` on the same thread.
        Com(
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
                .is_ok(),
        )
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: as in `start`.
            unsafe { CoUninitialize() }
        }
    }
}

/// Has no AppUserModelID, because neither the program nor the older setup sets one. A shortcut
/// that names one would get a button of its own in the taskbar.
pub fn write(shortcut: &Path, program: &Path) -> Result<()> {
    let _com = Com::start();
    // SAFETY: the texts outlive the calls, and the objects are gone before COM is.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(program))?;
        if let Some(folder) = program.parent() {
            link.SetWorkingDirectory(&HSTRING::from(folder))?;
        }
        link.cast::<IPersistFile>()?
            .Save(&HSTRING::from(shortcut), true)
    }
}

/// The program and the folder that it starts in.
#[cfg(test)]
pub fn read(shortcut: &Path) -> Result<(String, String)> {
    use std::ptr::null_mut;
    use windows::Win32::System::Com::STGM_READ;

    let text = |units: &[u16]| {
        let end = units.iter().position(|&unit| unit == 0).unwrap();
        String::from_utf16_lossy(&units[..end])
    };
    let _com = Com::start();
    let (mut program, mut folder) = ([0; 1024], [0; 1024]);
    // SAFETY: as in `write`, and the details of the file may be left out.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.cast::<IPersistFile>()?
            .Load(&HSTRING::from(shortcut), STGM_READ)?;
        link.GetPath(&mut program, null_mut(), 0)?;
        link.GetWorkingDirectory(&mut folder)?;
    }
    Ok((text(&program), text(&folder)))
}
