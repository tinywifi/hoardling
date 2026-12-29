//! What the installation needs from Windows: the uninstall entry, the known folders, the processes.

use super::{PROGRAM, System, Value};
use crate::facts::ENTRY;
use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use windows::Win32::Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SHARING_VIOLATION, HANDLE};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE,
    REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegEnumValueW,
    RegGetValueW, RegSetValueExW,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Programs, FOLDERID_UserProgramFiles, KF_FLAG_CREATE, KF_FLAG_DONT_VERIFY,
    KNOWN_FOLDER_FLAG, SHGetKnownFolderPath,
};
use windows::core::{GUID, HSTRING, Owned, PCWSTR, PWSTR};

#[path = "shortcut.rs"]
mod shortcut;

pub struct ThisComputer {
    /// The key of the uninstall entry, under the current user.
    entry: HSTRING,
    shortcut: PathBuf,
}

impl ThisComputer {
    pub fn find() -> io::Result<ThisComputer> {
        let menu = known_folder(&FOLDERID_Programs, KF_FLAG_CREATE)?;
        Ok(ThisComputer {
            entry: ENTRY.into(),
            shortcut: menu.join("Hoardling.lnk"),
        })
    }
}

impl System for ThisComputer {
    fn is_running(&self, folder: &Path) -> bool {
        is_running(folder)
    }

    fn start(&self, program: &Path, command: Option<&str>) -> io::Result<()> {
        // A package manager that waits for the end of our output must not wait for Hoardling.
        Command::new(program)
            .args(command)
            .current_dir(program.parent().unwrap_or(program))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(())
    }

    fn write_entry(&self, values: &[(&str, Value)]) -> io::Result<()> {
        let mut key = HKEY::default();
        // SAFETY: the texts outlive the call, and `key` is closed by the guard.
        unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                &self.entry,
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                None,
                &mut key,
                None,
            )
        }
        .ok()?;
        let key = OpenKey(key);
        for (name, value) in values {
            let (kind, data) = match value {
                Value::Text(text) => {
                    let units = text.encode_wide().chain([0]);
                    (REG_SZ, units.flat_map(u16::to_le_bytes).collect())
                }
                Value::Number(number) => (REG_DWORD, number.to_le_bytes().to_vec()),
            };
            // SAFETY: the name and the data outlive the call.
            unsafe { RegSetValueExW(key.0, &HSTRING::from(*name), None, kind, Some(&data)) }
                .ok()?;
        }
        // Inno Setup wrote more, such as where its own uninstaller is.
        for name in names(&key)? {
            if !values
                .iter()
                .any(|(ours, _)| name.eq_ignore_ascii_case(ours))
            {
                // SAFETY: the name outlives the call.
                unsafe { RegDeleteValueW(key.0, &HSTRING::from(name)) }.ok()?;
            }
        }
        Ok(())
    }

    fn write_shortcut(&self, program: &Path) -> io::Result<()> {
        Ok(shortcut::write(&self.shortcut, program)?)
    }

    fn today(&self) -> String {
        // SAFETY: it takes nothing and always answers.
        let now = unsafe { GetLocalTime() };
        format!("{:04}{:02}{:02}", now.wYear, now.wMonth, now.wDay)
    }

    fn pause(&self) {
        std::thread::sleep(Duration::from_millis(100));
    }
}

struct OpenKey(HKEY);

impl Drop for OpenKey {
    fn drop(&mut self) {
        // SAFETY: the key was opened by us and is closed once.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn names(key: &OpenKey) -> io::Result<Vec<OsString>> {
    // The longest name that Windows allows, and a zero.
    let mut name = vec![0; 16384];
    let mut names = Vec::new();
    loop {
        let mut length = name.len() as u32;
        let index = names.len() as u32;
        // SAFETY: `name` has room for `length` units.
        let answer = unsafe {
            RegEnumValueW(
                key.0,
                index,
                Some(PWSTR(name.as_mut_ptr())),
                &mut length,
                None,
                None,
                None,
                None,
            )
        };
        if answer == ERROR_NO_MORE_ITEMS {
            return Ok(names);
        }
        answer.ok()?;
        names.push(OsString::from_wide(&name[..length as usize]));
    }
}

/// A text of this key under the current user, if it is there.
pub fn read_text(key: &str, name: &str) -> Option<OsString> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    // The longest path that Windows allows, and a zero.
    let mut text = vec![0u16; 32768];
    let mut size = (text.len() * 2) as u32;
    let data = Some(text.as_mut_ptr().cast());
    // SAFETY: `text` has room for `size` bytes.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            RRF_RT_REG_SZ,
            None,
            data,
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    Some(until_zero(&text))
}

fn until_zero(units: &[u16]) -> OsString {
    let end = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());
    OsString::from_wide(&units[..end])
}

/// Where programs of the current user go. It need not be there yet.
pub fn programs() -> io::Result<PathBuf> {
    known_folder(&FOLDERID_UserProgramFiles, KF_FLAG_DONT_VERIFY)
}

fn known_folder(id: &GUID, flags: KNOWN_FOLDER_FLAG) -> io::Result<PathBuf> {
    // SAFETY: the id outlives the call. The path is copied before it is freed, once.
    unsafe {
        let path = SHGetKnownFolderPath(id, flags, None)?;
        let folder = OsString::from_wide(path.as_wide());
        CoTaskMemFree(Some(path.0.cast_const().cast()));
        Ok(folder.into())
    }
}

/// Whether the program of this folder runs, told by the paths of all processes with its name.
/// Windows may keep a path from us, such as that of another account's process. Such a process
/// counts only if the program in this folder is in use. Counting every one would let another
/// account's Hoardling stop the setup, and we could not close that one.
pub fn is_running(folder: &Path) -> bool {
    let program = folder.join(PROGRAM);
    // The same path can be written with short names or through a link.
    let Ok(real) = program.canonicalize() else {
        return false;
    };
    let Ok(ids) = processes(PROGRAM) else {
        return is_in_use(&program);
    };
    ids.into_iter().any(|id| match path_of(id) {
        Ok(path) => path.canonicalize().is_ok_and(|path| path == real),
        Err(_) => is_in_use(&program),
    })
}

fn processes(name: &str) -> windows::core::Result<Vec<u32>> {
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut ids = Vec::new();
    // SAFETY: the entry says how large it is, and the snapshot is closed once, by `Owned`.
    unsafe {
        let all = Owned::new(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?);
        let mut more = Process32FirstW(*all, &mut entry);
        while more.is_ok() {
            if until_zero(&entry.szExeFile).eq_ignore_ascii_case(name) {
                ids.push(entry.th32ProcessID);
            }
            more = Process32NextW(*all, &mut entry);
        }
    }
    Ok(ids)
}

fn path_of(id: u32) -> windows::core::Result<PathBuf> {
    let mut path = vec![0; 32768];
    let mut length = path.len() as u32;
    // SAFETY: `path` has room for `length` units, and the process is closed once, by `Owned`.
    unsafe {
        let process: Owned<HANDLE> =
            Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id)?);
        QueryFullProcessImageNameW(
            *process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut length,
        )?;
    }
    Ok(OsString::from_wide(&path[..length as usize]).into())
}

/// Windows never opens a running program for writing.
fn is_in_use(program: &Path) -> bool {
    let opened = OpenOptions::new().write(true).open(program);
    opened.is_err_and(|e| e.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32))
}

#[cfg(test)]
mod tests {
    use super::super::{INNO, install};
    use super::*;
    use crate::payload::File;
    use crate::plan::{Answer, Install, Outcome};
    use std::fs;
    use std::os::windows::fs::OpenOptionsExt;
    use std::process::Child;
    use std::sync::OnceLock;
    use std::time::Instant;
    use windows::Win32::System::Registry::{RRF_RT_REG_DWORD, RegDeleteTreeW};

    /// A folder, an entry and a shortcut that nothing else uses. All go at the end.
    struct Place {
        system: ThisComputer,
        key: String,
        folder: PathBuf,
        // Goes after the program in it has ended.
        _parent: tempfile::TempDir,
    }

    impl Place {
        fn new(test: &str) -> Place {
            let parent = tempfile::tempdir().unwrap();
            let key = format!(
                r"Software\Hoardling setup test {test} {}",
                std::process::id()
            );
            let shortcut = parent.path().join("Hoardling.lnk");
            let folder = parent.path().join("Programs für mich").join("Hoardling");
            Place {
                system: ThisComputer {
                    entry: HSTRING::from(&key),
                    shortcut,
                },
                key,
                folder,
                _parent: parent,
            }
        }

        fn install(&self, files: &[File], start: bool) -> Outcome {
            let job = Install {
                folder: self.folder.clone(),
                start,
            };
            install(&job, files, &self.system, &|_| (), &|_| Answer::Yes)
        }

        fn text(&self, name: &str) -> Option<String> {
            Some(read_text(&self.key, name)?.into_string().unwrap())
        }

        fn number(&self, name: &str) -> Option<u32> {
            let (mut number, mut size) = (0u32, 4);
            let data = Some((&raw mut number).cast());
            let (key, name) = (HSTRING::from(&self.key), HSTRING::from(name));
            // SAFETY: `number` has room for `size` bytes.
            unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    &key,
                    &name,
                    RRF_RT_REG_DWORD,
                    None,
                    data,
                    Some(&mut size),
                )
            }
            .ok()
            .ok()?;
            Some(number)
        }

        fn names(&self) -> Vec<String> {
            let entries = fs::read_dir(&self.folder).unwrap();
            let mut names: Vec<_> = entries
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }

        fn read(&self, name: &str) -> Vec<u8> {
            fs::read(self.folder.join(name)).unwrap()
        }

        fn check_entry(&self) {
            let folder = self.folder.to_str().unwrap();
            let texts = [
                ("DisplayName", "Hoardling".to_owned()),
                ("DisplayVersion", env!("CARGO_PKG_VERSION").to_owned()),
                ("Publisher", "Hoardling contributors".to_owned()),
                ("InstallLocation", folder.to_owned()),
                ("DisplayIcon", format!(r"{folder}\hoardling.exe")),
                ("UninstallString", format!(r#""{folder}\uninstall.exe""#)),
                (
                    "QuietUninstallString",
                    format!(r#""{folder}\uninstall.exe" /S"#),
                ),
            ];
            for (name, expected) in texts {
                assert_eq!(self.text(name), Some(expected), "{name}");
            }
            assert_eq!(self.number("EstimatedSize"), Some(1));
            assert_eq!(self.number("NoModify"), Some(1));
            assert_eq!(self.number("NoRepair"), Some(1));
            let date = self.text("InstallDate").unwrap();
            assert!(date.len() == 8 && date.starts_with("20"), "{date}");
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            // SAFETY: the text outlives the call.
            let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(&self.key)) };
        }
    }

    struct Running(Child);

    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    const FILES: [File; 4] = [
        File {
            name: PROGRAM,
            bytes: b"new program",
        },
        File {
            name: "LICENSE.txt",
            bytes: b"new licence",
        },
        File {
            name: "THIRD-PARTY-NOTICES.txt",
            bytes: b"new notices",
        },
        File {
            name: "uninstall.exe",
            bytes: b"new uninstaller",
        },
    ];
    const NAMES: [&str; 4] = [
        "LICENSE.txt",
        "THIRD-PARTY-NOTICES.txt",
        "hoardling.exe",
        "uninstall.exe",
    ];

    /// A program that stands in for Hoardling. It says in files beside it what it does.
    fn stand_in() -> &'static [u8] {
        static PROGRAM: OnceLock<Vec<u8>> = OnceLock::new();
        PROGRAM.get_or_init(|| {
            let folder = tempfile::tempdir().unwrap();
            let (source, program) = (folder.path().join("a.rs"), folder.path().join("a.exe"));
            let code = r#"
                use std::{fs, thread::sleep, time::Duration};
                fn main() {
                    let here = std::env::current_exe().unwrap();
                    let beside = |name: &str| here.with_file_name(name);
                    match std::env::args().nth(1).as_deref() {
                        None => fs::write(beside("started"), "").unwrap(),
                        Some("quit-for-update") => fs::write(beside("asked"), "").unwrap(),
                        mood => for _ in 0..600 {
                            if mood == Some("patient") && fs::remove_file(beside("asked")).is_ok() {
                                return;
                            }
                            sleep(Duration::from_millis(100));
                        }
                    }
                }
            "#;
            fs::write(&source, code).unwrap();
            let made = Command::new("rustc")
                .arg(&source)
                .arg("-o")
                .arg(&program)
                .status()
                .unwrap();
            assert!(made.success());
            fs::read(program).unwrap()
        })
    }

    fn run_stand_in(folder: &Path, mood: &str) -> Running {
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join(PROGRAM), stand_in()).unwrap();
        Running(
            Command::new(folder.join(PROGRAM))
                .arg(mood)
                .spawn()
                .unwrap(),
        )
    }

    #[test]
    fn a_first_copy_has_its_files_entry_and_shortcut() {
        let place = Place::new("first");
        let outcome = place.install(&FILES, false);
        assert_eq!(
            outcome,
            Outcome::Done {
                started: false,
                notes: vec![]
            }
        );
        assert_eq!(place.names(), NAMES);
        for file in FILES {
            assert_eq!(place.read(file.name), file.bytes, "{}", file.name);
        }
        place.check_entry();
        let (program, folder) = shortcut::read(&place.system.shortcut).unwrap();
        let real = |path: &Path| path.canonicalize().unwrap();
        assert_eq!(real(program.as_ref()), real(&place.folder.join(PROGRAM)));
        assert_eq!(real(folder.as_ref()), real(&place.folder));
        // Once more over itself.
        let outcome = place.install(&FILES, false);
        assert_eq!(
            outcome,
            Outcome::Done {
                started: false,
                notes: vec![]
            }
        );
        assert_eq!(place.names(), NAMES);
        place.check_entry();
    }

    #[test]
    fn a_copy_by_inno_setup_is_taken_over() {
        let place = Place::new("inno");
        fs::create_dir_all(&place.folder).unwrap();
        for name in [PROGRAM, "LICENSE.txt"].into_iter().chain(INNO) {
            fs::write(place.folder.join(name), "old").unwrap();
        }
        let old = |text: &str| Value::Text(text.into());
        let theirs = [
            ("Inno Setup: Setup Version", old("6.4.0")),
            ("Inno Setup: App Path", old("somewhere")),
            ("DisplayName", old("Hoardling version 0.1.1")),
            ("displayversion", old("0.1.1")),
            ("UninstallString", old("unins000.exe")),
            ("QuietUninstallString", old("unins000.exe /SILENT")),
            ("MajorVersion", Value::Number(0)),
            ("VersionMajor", Value::Number(0)),
        ];
        place.system.write_entry(&theirs).unwrap();
        assert_eq!(place.text("DisplayVersion").as_deref(), Some("0.1.1"));

        let outcome = place.install(&FILES, false);
        assert_eq!(
            outcome,
            Outcome::Done {
                started: false,
                notes: vec![]
            }
        );
        assert_eq!(place.names(), NAMES);
        assert_eq!(place.read(PROGRAM), b"new program");
        place.check_entry();
        for name in ["Inno Setup: Setup Version", "Inno Setup: App Path"] {
            assert_eq!(place.text(name), None, "{name}");
        }
        for name in ["MajorVersion", "VersionMajor"] {
            assert_eq!(place.number(name), None, "{name}");
        }
    }

    #[test]
    fn a_running_hoardling_is_closed_and_the_new_one_started() {
        let place = Place::new("running");
        assert!(!is_running(&place.folder));
        let mut old = run_stand_in(&place.folder, "patient");
        assert!(is_running(&place.folder));
        // Another copy with this name is not ours to close.
        let other = tempfile::tempdir().unwrap();
        fs::write(other.path().join(PROGRAM), stand_in()).unwrap();
        assert!(!is_running(other.path()));

        let mut files = FILES;
        files[0].bytes = stand_in();
        let outcome = place.install(&files, true);
        assert_eq!(
            outcome,
            Outcome::Done {
                started: true,
                notes: vec![]
            }
        );
        assert!(old.0.wait().unwrap().success());
        let begun = Instant::now();
        while !place.folder.join("started").exists() {
            assert!(
                begun.elapsed() < Duration::from_secs(30),
                "it did not start"
            );
            place.system.pause();
        }
        while is_running(&place.folder) {
            place.system.pause();
        }
    }

    #[test]
    fn a_hoardling_that_does_not_quit_keeps_its_files() {
        let place = Place::new("stubborn");
        let _old = run_stand_in(&place.folder, "stubborn");
        let outcome = place.install(&FILES, true);
        let reason = "Hoardling is still running. Quit it, then run Setup again.";
        assert_eq!(outcome, Outcome::Failed(reason.into()));
        assert_eq!(place.read(PROGRAM), stand_in());
        assert_eq!(place.text("DisplayName"), None);
        assert!(!place.system.shortcut.exists());
    }

    #[test]
    fn a_program_that_is_in_use_stays_whole() {
        let place = Place::new("in use");
        fs::create_dir_all(&place.folder).unwrap();
        fs::write(place.folder.join(PROGRAM), "old").unwrap();
        // Others may read it meanwhile, but not delete or replace it.
        let held = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(place.folder.join(PROGRAM));
        let held = held.unwrap();
        assert!(is_in_use(&place.folder.join(PROGRAM)));
        let Outcome::Failed(reason) = place.install(&FILES, false) else {
            panic!("it was replaced");
        };
        assert!(
            reason.starts_with("hoardling.exe could not be replaced."),
            "{reason}"
        );
        assert_eq!(place.read(PROGRAM), b"old");
        assert!(!place.names().iter().any(|name| name.ends_with(".new")));
        assert_eq!(place.text("DisplayName"), None);
        drop(held);
        assert!(!is_in_use(&place.folder.join(PROGRAM)));
        assert!(matches!(place.install(&FILES, false), Outcome::Done { .. }));
        assert_eq!(place.read(PROGRAM), b"new program");
    }
}
