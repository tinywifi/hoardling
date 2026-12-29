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

#[cfg(test)]
mod tests {
    use super::super::tests::{Stage, write};
    use super::super::{ENTRY, LOGIN_VALUE, PROGRAM, Place, UNINSTALLER, finish_if_asked, remove};
    use super::*;
    use crate::plan::{Answer, Outcome};
    use std::thread;
    use std::time::Duration;
    use windows::Win32::System::Registry::{REG_SZ, RegSetKeyValueW};

    const ROOT: &str = "HOARDLING_SETUP_TEST_ROOT";

    fn set(key: &str, name: &str, value: &str) {
        let data: Vec<u16> = value.encode_utf16().chain([0]).collect();
        let (key, name) = (HSTRING::from(key), HSTRING::from(name));
        let size = (data.len() * 2) as u32;
        // SAFETY: the names and `size` bytes of `data` outlive the call.
        let set = unsafe {
            let data = Some(data.as_ptr().cast());
            RegSetKeyValueW(HKEY_CURRENT_USER, &key, &name, REG_SZ.0, data, size)
        };
        set.ok().unwrap();
    }

    struct Keys {
        run: String,
        approved: String,
        entry: String,
    }

    /// The entries as an installed copy in `folder` has them.
    fn entries(place: &Place, folder: &Path) -> Keys {
        let keys = Keys {
            run: format!(r"{}\Run", place.keys),
            approved: format!(r"{}\Explorer\StartupApproved\Run", place.keys),
            entry: format!(r"{}\Uninstall\{ENTRY}", place.keys),
        };
        let command = format!("\"{}\" --hidden", folder.join(PROGRAM).display());
        set(&keys.run, LOGIN_VALUE, &command);
        set(&keys.run, "Other", "other.exe");
        set(&keys.approved, LOGIN_VALUE, "on");
        set(&keys.approved, "Other", "on");
        set(&keys.entry, "DisplayName", "Hoardling");
        set(
            &keys.entry,
            "InstallLocation",
            &folder.display().to_string(),
        );
        keys
    }

    #[test]
    fn the_entries_of_this_copy_go() {
        let stage = Stage::new();
        let keys = entries(&stage.place, &stage.place.folder);
        let other = format!(r"{}\Uninstall\Other", stage.place.keys);
        set(&other, "DisplayName", "Other");
        assert!(matches!(stage.remove(false), Outcome::Done { notes, .. } if notes.is_empty()));
        assert_eq!(text(&keys.run, LOGIN_VALUE), None);
        assert_eq!(text(&keys.approved, LOGIN_VALUE), None);
        assert_eq!(text(&keys.entry, "DisplayName"), None);
        assert_eq!(text(&keys.run, "Other").as_deref(), Some("other.exe"));
        assert_eq!(text(&keys.approved, "Other").as_deref(), Some("on"));
        assert_eq!(text(&other, "DisplayName").as_deref(), Some("Other"));
    }

    #[test]
    fn the_entries_of_another_copy_stay() {
        let stage = Stage::new();
        let second = stage.root.join("second");
        write(&second.join(PROGRAM), "not a real program");
        let keys = entries(&stage.place, &second);
        assert!(matches!(stage.remove(false), Outcome::Done { notes, .. } if notes.is_empty()));
        assert!(!stage.has("Programs/Hoardling"));
        assert!(text(&keys.run, LOGIN_VALUE).is_some());
        assert!(text(&keys.approved, LOGIN_VALUE).is_some());
        assert!(text(&keys.entry, "DisplayName").is_some());
        assert!(stage.has("menu/Hoardling.lnk"));
    }

    #[test]
    fn a_clip_in_use_is_named_and_the_rest_goes() {
        let stage = Stage::new();
        let database = stage.root.join("roaming/Hoardling/hoardling.db");
        let in_use = File::options().read(true).share_mode(0).open(&database);
        let Outcome::Done { notes, .. } = stage.remove(true) else {
            panic!("it did not finish");
        };
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].starts_with("Some of your clips or settings could not be deleted."));
        assert!(!stage.has("roaming/Hoardling/backups"));
        assert!(!stage.has("home/.hoardling"));
        drop(in_use);
        assert!(database.exists());
    }

    #[test]
    fn files_that_may_only_be_read_go_too() {
        let stage = Stage::new();
        let old = stage.root.join("roaming/Hoardling/backups/old.db");
        for file in [&old, &stage.place.folder.join("LICENSE.txt")] {
            let mut rights = fs::metadata(file).unwrap().permissions();
            rights.set_readonly(true);
            fs::set_permissions(file, rights).unwrap();
        }
        assert!(matches!(stage.remove(true), Outcome::Done { notes, .. } if notes.is_empty()));
        assert!(!stage.has("roaming/Hoardling"));
        assert!(!stage.has("Programs/Hoardling"));
    }

    /// Not a test: what the copy of the uninstaller runs. It is started with [`FINISH`], the
    /// folder and nothing else, which picks this one by its name.
    #[test]
    fn finish_uninstall() {
        finish_if_asked();
    }

    /// Not a test: what the uninstaller in the test below runs.
    #[test]
    fn as_uninstaller() {
        let Some(root) = env::var_os(ROOT).map(PathBuf::from) else {
            return;
        };
        let place = Stage::place(&root, root.file_name().unwrap().to_str().unwrap());
        let outcome = remove(&place, false, &|_| (), &|_| Answer::No);
        assert!(matches!(outcome, Outcome::Done { notes, .. } if notes.is_empty()));
        assert!(place.folder.join(UNINSTALLER).exists());
    }

    #[test]
    fn the_uninstaller_removes_itself_and_leaves_nothing() {
        let stage = Stage::new();
        let temp = stage.root.join("temp");
        fs::create_dir(&temp).unwrap();
        let uninstaller = stage.place.folder.join(UNINSTALLER);
        fs::copy(env::current_exe().unwrap(), &uninstaller).unwrap();
        let status = Command::new(&uninstaller)
            .args(["--exact", "uninstall::system::tests::as_uninstaller"])
            .current_dir(&stage.place.folder)
            .env(ROOT, &stage.root)
            .env("TEMP", &temp)
            .env("TMP", &temp)
            .status();
        assert!(status.unwrap().success());
        let is_empty = || fs::read_dir(&temp).unwrap().next().is_none();
        for _ in 0..200 {
            if !stage.place.folder.exists() && is_empty() {
                return;
            }
            thread::sleep(Duration::from_millis(100));
        }
        let left = fs::read_dir(&temp).unwrap().flatten();
        let left: Vec<_> = left.map(|entry| entry.path()).collect();
        panic!(
            "folder there: {}, copies there: {left:?}",
            stage.place.folder.exists()
        );
    }
}
