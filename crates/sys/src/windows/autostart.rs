use crate::Error;
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
    RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows::core::{PCWSTR, w};

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE_NAME: &str = "Hoardling";

pub fn set(on: bool) -> Result<(), Error> {
    set_value(VALUE_NAME, on)
}

fn set_value(name: &str, on: bool) -> Result<(), Error> {
    let name = wide(name);
    let name = PCWSTR(name.as_ptr());
    if on { add(name) } else { remove(name) }
}

fn add(name: PCWSTR) -> Result<(), Error> {
    let data = wide(&launch_command()?);
    let bytes: Vec<u8> = data.iter().flat_map(|unit| unit.to_le_bytes()).collect();
    let mut key = HKEY::default();
    // SAFETY: all pointers outlive the calls and `key` is closed by the guard.
    unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
        .ok()
        .map_err(registry_error)?;
        let key = OpenKey(key);
        RegSetValueExW(key.0, name, None, REG_SZ, Some(&bytes))
            .ok()
            .map_err(registry_error)
    }
}

fn remove(name: PCWSTR) -> Result<(), Error> {
    let mut key = HKEY::default();
    // SAFETY: as in `add`.
    unsafe {
        let opened = RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, KEY_SET_VALUE, &mut key);
        if opened == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        opened.ok().map_err(registry_error)?;
        let key = OpenKey(key);
        let deleted = RegDeleteValueW(key.0, name);
        if deleted == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        deleted.ok().map_err(registry_error)
    }
}

pub(super) struct OpenKey(pub(super) HKEY);

impl Drop for OpenKey {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by us and is closed once.
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn launch_command() -> Result<String, Error> {
    let exe = std::env::current_exe()
        .map_err(|e| Error::Os(format!("cannot find our own executable: {e}")))?;
    Ok(format!("\"{}\" --hidden", exe.display()))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn registry_error(e: windows::core::Error) -> Error {
    Error::Os(format!("cannot change the startup entry: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::{RRF_RT_REG_SZ, RegGetValueW};

    const TEST_NAME: &str = "HoardlingAutostartTest";

    struct Cleanup;

    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = set_value(TEST_NAME, false);
        }
    }

    fn read(name: &str) -> Option<String> {
        let name = wide(name);
        let mut size = 0u32;
        // SAFETY: buffers are sized from the first call's answer.
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                PCWSTR(name.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                None,
                Some(&mut size),
            )
            .ok()
            .ok()?;
            let mut buf = vec![0u16; (size as usize).div_ceil(2)];
            RegGetValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                PCWSTR(name.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut size),
            )
            .ok()
            .ok()?;
            let len = buf.iter().position(|&unit| unit == 0).unwrap_or(buf.len());
            Some(String::from_utf16_lossy(&buf[..len]))
        }
    }

    #[test]
    fn autostart_on_then_off() {
        let _cleanup = Cleanup;
        set_value(TEST_NAME, false).unwrap();
        assert_eq!(read(TEST_NAME), None);

        set_value(TEST_NAME, true).unwrap();
        let stored = read(TEST_NAME).expect("value should exist");
        assert!(stored.starts_with('"'));
        assert!(stored.ends_with("\" --hidden"));
        let exe = std::env::current_exe().unwrap();
        assert!(stored.contains(&exe.display().to_string()));

        set_value(TEST_NAME, false).unwrap();
        assert_eq!(read(TEST_NAME), None);
    }

    #[test]
    fn turning_off_twice_is_fine() {
        let _cleanup = Cleanup;
        set_value(TEST_NAME, false).unwrap();
        set_value(TEST_NAME, false).unwrap();
    }
}
