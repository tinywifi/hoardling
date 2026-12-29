//! What the uninstaller asks of Windows. Every key is one of the current user.

use super::FINISH;
use std::ffi::OsString;
use std::fs::{self, File, Metadata};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};
use std::{env, io, mem};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
use windows::Win32::Storage::FileSystem::{
    DELETE, FILE_FLAG_DELETE_ON_CLOSE, FILE_SHARE_DELETE, FILE_SHARE_READ,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW,
    RegDeleteTreeW, RegGetValueW,
};
use windows::Win32::UI::Shell::{FOLDERID_Programs, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::HSTRING;

pub fn attributes(about: &Metadata) -> u32 {
    about.file_attributes()
}

/// A text as it is in the registry, with the names of variables in it.
pub fn text(key: &str, name: &str) -> Option<String> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let kind = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND;
    // More than any path or command line can have.
    let mut data = vec![0u16; 33_000];
    let mut size = (data.len() * 2) as u32;
    // SAFETY: the names outlive the call, and `data` has room for `size` bytes.
    unsafe {
        let data = Some(data.as_mut_ptr().cast());
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            kind,
            None,
            data,
            Some(&mut size),
        )
        .ok()
        .ok()?;
    }
    data.truncate(size as usize / 2);
    let end = data
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(data.len());
    Some(String::from_utf16_lossy(&data[..end]))
}

pub fn delete_value(key: &str, name: &str) {
    // SAFETY: the names outlive the call.
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name));
    }
}

/// Deletes the key with all that is in it. Also true when it was not there.
pub fn delete_key(key: &str) -> bool {
    // SAFETY: the name outlives the call.
    let deleted = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key)) };
    deleted.is_ok() || deleted == ERROR_FILE_NOT_FOUND || deleted == ERROR_PATH_NOT_FOUND
}

/// Companies move it to another drive, so its path is asked for.
pub fn menu_folder() -> Option<PathBuf> {
    // SAFETY: the id outlives the call. The path is copied before it is freed, once.
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Programs, KF_FLAG_DEFAULT, None).ok()?;
        let folder = OsString::from_wide(path.as_wide());
        CoTaskMemFree(Some(path.0.cast_const().cast()));
        Some(folder.into())
    }
}

/// Removes the uninstaller and its folder once this process has ended.
///
/// Windows does not delete a running program, so a copy in the temporary folder does it, as the
/// uninstallers of Inno Setup and NSIS do. `MOVEFILE_DELAY_UNTIL_REBOOT` is no way out: it needs
/// an administrator, and this is installed without one. The copy knows by its input when we have
/// ended. Windows deletes the copy when the last handle to it is closed, and the copy itself has
/// that one as its error output. No script and no second program is needed.
pub fn finish_later(folder: &Path) -> io::Result<()> {
    let temp = env::temp_dir();
    let copy = temp.join(format!("Hoardling-uninstall-{}.exe", process::id()));
    fs::copy(env::current_exe()?, &copy)?;
    let deletes_copy = File::options()
        .access_mode(DELETE.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_DELETE.0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0)
        .open(&copy)
        .inspect_err(|_| {
            let _ = fs::remove_file(&copy);
        })?;
    let started = Command::new(&copy)
        .arg(FINISH)
        .arg(folder)
        // Not the folder that is to go.
        .current_dir(&temp)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(deletes_copy)
        .spawn()?;
    // Its input stays open until this process ends.
    mem::forget(started);
    Ok(())
}
