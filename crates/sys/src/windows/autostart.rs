use crate::Error;
use crate::autostart::Entry;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_UNSUPPORTED_TYPE, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_ROUTINE_FLAGS, REG_SZ,
    RRF_NOEXPAND, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW,
    RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows::core::{PCWSTR, w};

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
// Where Task Manager and the settings note an entry of `RUN_KEY` as switched off.
const APPROVED_KEY: PCWSTR =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");
const VALUE_NAME: &str = "Hoardling";

pub fn set(on: bool) -> Result<(), Error> {
    set_value(VALUE_NAME, on)
}

pub(crate) fn current() -> Result<Entry, Error> {
    entry(VALUE_NAME)
}

fn entry(name: &str) -> Result<Entry, Error> {
    let name = wide(name);
    let name = PCWSTR(name.as_ptr());
    let command = match value(RUN_KEY, name, RRF_RT_REG_SZ | RRF_NOEXPAND) {
        Ok(Some(data)) => Some(data),
        Ok(None) => return Ok(Entry::Missing),
        Err(ERROR_UNSUPPORTED_TYPE) => None,
        Err(e) => return Err(read_error(e)),
    };
    let approved = value(APPROVED_KEY, name, RRF_RT_REG_BINARY).map_err(read_error)?;
    // Not documented by Microsoft: the first byte is odd when switched off.
    if approved.is_some_and(|flags| flags.first().is_some_and(|flags| flags & 1 == 1)) {
        return Ok(Entry::SwitchedOff);
    }
    let ours = launch_command()?;
    // Paths do not differ by case on Windows.
    let current = command.is_some_and(|data| text(&data).eq_ignore_ascii_case(&ours));
    Ok(if current {
        Entry::Current
    } else {
        Entry::Other
    })
}

/// `None` when the key or the value is not there.
fn value(
    key: PCWSTR,
    name: PCWSTR,
    kind: REG_ROUTINE_FLAGS,
) -> Result<Option<Vec<u8>>, WIN32_ERROR> {
    let get = |data, size: &mut u32| {
        // SAFETY: `data` is null or has room for `size` bytes.
        unsafe { RegGetValueW(HKEY_CURRENT_USER, key, name, kind, None, data, Some(size)) }
    };
    let mut size = 0;
    let mut answer = get(None, &mut size);
    let mut data = vec![0u8; size as usize];
    if answer.is_ok() {
        answer = get(Some(data.as_mut_ptr().cast()), &mut size);
    }
    match answer {
        ERROR_FILE_NOT_FOUND => Ok(None),
        answer if answer.is_ok() => {
            data.truncate(size as usize);
            Ok(Some(data))
        }
        answer => Err(answer),
    }
}

fn text(data: &[u8]) -> String {
    let units: Vec<u16> = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .take_while(|&unit| unit != 0)
        .collect();
    String::from_utf16_lossy(&units)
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

fn read_error(e: WIN32_ERROR) -> Error {
    let e = windows::core::Error::from(e);
    Error::Os(format!("cannot read the startup entry: {e}"))
}

fn registry_error(e: windows::core::Error) -> Error {
    Error::Os(format!("cannot change the startup entry: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::{
        REG_BINARY, REG_VALUE_TYPE, RegDeleteKeyValueW, RegSetKeyValueW,
    };

    const TEST_NAME: &str = "HoardlingAutostartTest";

    struct Cleanup;

    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = set_value(TEST_NAME, false);
        }
    }

    // The reader has names of its own, so that it cannot meet the other tests.
    struct Entries(&'static str);

    impl Entries {
        fn new(name: &'static str) -> Entries {
            let entries = Entries(name);
            entries.delete();
            entries
        }

        fn write(&self, key: PCWSTR, kind: REG_VALUE_TYPE, data: &[u8]) {
            let name = wide(self.0);
            // SAFETY: `name` and `data` outlive the call.
            unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key,
                    PCWSTR(name.as_ptr()),
                    kind.0,
                    Some(data.as_ptr().cast()),
                    data.len() as u32,
                )
            }
            .ok()
            .unwrap();
        }

        fn run(&self, command: &str) {
            let data: Vec<u8> = wide(command).iter().flat_map(|u| u.to_le_bytes()).collect();
            self.write(RUN_KEY, REG_SZ, &data);
        }

        fn approved(&self, first: u8) {
            let mut data = [0; 12];
            data[0] = first;
            self.write(APPROVED_KEY, REG_BINARY, &data);
        }

        fn delete(&self) {
            let name = wide(self.0);
            for key in [RUN_KEY, APPROVED_KEY] {
                // SAFETY: `name` outlives the call.
                let _ =
                    unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key, PCWSTR(name.as_ptr())) };
            }
        }
    }

    impl Drop for Entries {
        fn drop(&mut self) {
            self.delete();
        }
    }

    #[test]
    fn the_entry_is_told_apart() {
        let entries = Entries::new("HoardlingAutostartReadTest");
        let is = || entry(entries.0).unwrap();
        assert_eq!(is(), Entry::Missing);
        // Reading made nothing.
        assert_eq!(read(entries.0), None);

        set_value(entries.0, true).unwrap();
        assert_eq!(is(), Entry::Current);
        let stored = read(entries.0).unwrap();
        entries.run(&stored.to_uppercase().replace("--HIDDEN", "--hidden"));
        assert_eq!(is(), Entry::Current);

        for other in [
            r#""C:\elsewhere\hoardling.exe" --hidden"#.to_string(),
            stored.replace(" --hidden", ""),
            String::new(),
        ] {
            entries.run(&other);
            assert_eq!(is(), Entry::Other, "{other}");
        }
        entries.write(RUN_KEY, REG_BINARY, &[1, 2, 3]);
        assert_eq!(is(), Entry::Other);
    }

    #[test]
    fn an_entry_that_windows_switched_off_does_not_count() {
        let entries = Entries::new("HoardlingAutostartOffTest");
        let is = || entry(entries.0).unwrap();
        // A note without an entry is left over.
        entries.approved(3);
        assert_eq!(is(), Entry::Missing);

        set_value(entries.0, true).unwrap();
        assert_eq!(is(), Entry::SwitchedOff);
        // Writing the entry again does not switch it on.
        set_value(entries.0, true).unwrap();
        assert_eq!(is(), Entry::SwitchedOff);
        for on in [2, 6] {
            entries.approved(on);
            assert_eq!(is(), Entry::Current, "{on}");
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
