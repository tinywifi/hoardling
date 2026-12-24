use crate::Error;
use std::iter::repeat_n;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::time::Duration;
use windows::Win32::Foundation::{
    ERROR_CANCELLED, ERROR_INVALID_PARAMETER, FILETIME, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_ELEVATION_TYPE, TOKEN_INFORMATION_CLASS,
    TOKEN_QUERY, TokenElevation, TokenElevationType, TokenElevationTypeLimited,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

#[derive(Debug)]
pub enum Asked {
    /// A second Hoardling is starting, and this one should make way for it.
    Accepted(Started),
    Declined,
}

/// The process that was started.
#[derive(Debug)]
pub struct Started(Option<OwnedHandle>);

impl Started {
    /// Waits up to `limit` for the new process to end. `false` while it is still
    /// running, and also when Windows gave no handle to ask.
    pub fn ended_within(&self, limit: Duration) -> Result<bool, Error> {
        match &self.0 {
            Some(process) => wait(process, limit),
            None => Ok(false),
        }
    }
}

/// Waits up to `limit` for the copy that started this one to end, by its process
/// id. `false` while it is still running.
pub fn wait_for_starter(id: u32, limit: Duration) -> Result<bool, Error> {
    // SAFETY: the pseudo handle needs no closing.
    let ours = created(unsafe { GetCurrentProcess() });
    wait_for_older(id, ours, limit)
}

// Windows hands the id of an ended process to a new one, which is younger than
// the process that was started by the old one.
fn wait_for_older(id: u32, than: Option<u64>, limit: Duration) -> Result<bool, Error> {
    let access = PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
    // SAFETY: the handle is new and owned by nothing else.
    let process = match unsafe { OpenProcess(access, false, id) } {
        Ok(process) => unsafe { OwnedHandle::from_raw_handle(process.0) },
        // There is no process with this id.
        Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => return Ok(true),
        Err(e) => return Err(cannot_wait(e)),
    };
    match (created(HANDLE(process.as_raw_handle())), than) {
        (Some(its), Some(than)) if its > than => Ok(true),
        _ => wait(&process, limit),
    }
}

fn wait(process: &OwnedHandle, limit: Duration) -> Result<bool, Error> {
    // The highest number means for ever.
    let millis = u32::try_from(limit.as_millis()).map_or(u32::MAX - 1, |ms| ms.min(u32::MAX - 1));
    // SAFETY: the handle is open.
    match unsafe { WaitForSingleObject(HANDLE(process.as_raw_handle()), millis) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(cannot_wait(windows::core::Error::from_thread())),
    }
}

fn created(process: HANDLE) -> Option<u64> {
    let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: the out values outlive the call.
    unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) }.ok()?;
    Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

fn cannot_wait(reason: windows::core::Error) -> Error {
    Error::Os(format!(
        "cannot wait for the other copy of Hoardling: {reason}"
    ))
}

/// Yes when Windows does not tell, since elevated is the answer that allows
/// less.
pub fn is_elevated() -> bool {
    elevated_or_unknown(of_our_token::<TOKEN_ELEVATION>(TokenElevation))
}

/// Whether this account can become elevated itself, so that the new copy runs
/// as the same person. No when that cannot be told.
pub fn can_elevate() -> bool {
    of_our_token::<TOKEN_ELEVATION_TYPE>(TokenElevationType) == Some(TokenElevationTypeLimited)
}

fn elevated_or_unknown(answer: Option<TOKEN_ELEVATION>) -> bool {
    answer.is_none_or(|elevation| elevation.TokenIsElevated != 0)
}

// `T` is the type that Windows writes for `class`.
fn of_our_token<T: Default>(class: TOKEN_INFORMATION_CLASS) -> Option<T> {
    let mut value = T::default();
    let mut size = size_of::<T>() as u32;
    // SAFETY: the out values outlive the calls, `size` is that of `value`, and
    // the token handle is closed when it is dropped.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let token = OwnedHandle::from_raw_handle(token.0);
        GetTokenInformation(
            HANDLE(token.as_raw_handle()),
            class,
            Some((&raw mut value).cast()),
            size,
            &mut size,
        )
        .ok()?;
    }
    Some(value)
}

/// Shows the Windows prompt and waits for the answer. Someone without
/// administrator rights can only accept with another account's password, and the
/// new process then belongs to that account, with that account's folders.
///
/// The new process inherits neither the environment nor the current folder, so
/// name the data folder in `args` and give whole paths. Call this on the thread
/// of the window, or the prompt can open behind other windows.
pub fn restart_elevated(args: &[&str]) -> Result<Asked, Error> {
    let exe = std::env::current_exe().map_err(cannot_restart)?;
    start(w!("runas"), &exe, args)
}

fn start(verb: PCWSTR, exe: &Path, args: &[&str]) -> Result<Asked, Error> {
    // Windows would stop reading there and drop the rest without a word.
    if args.iter().any(|arg| arg.contains('\0')) {
        return Err(cannot_restart("an argument contains a zero"));
    }
    let exe = HSTRING::from(exe);
    let args: Vec<String> = args.iter().map(|arg| quote(arg)).collect();
    let args = HSTRING::from(args.join(" "));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // The caller quits next, so nothing may be left to do in the background.
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: verb,
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: the strings outlive the call, and COM is only released if it was
    // set up here. It can be set up already, which is fine.
    let started = unsafe {
        // Without a window of ours the prompt can open behind the others.
        info.hwnd = GetActiveWindow();
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let started = ShellExecuteExW(&mut info);
        if com.is_ok() {
            CoUninitialize();
        }
        started
    };
    match started {
        Ok(()) => {
            let process = info.hProcess;
            // SAFETY: the handle is ours to close.
            let process =
                (!process.is_invalid()).then(|| unsafe { OwnedHandle::from_raw_handle(process.0) });
            Ok(Asked::Accepted(Started(process)))
        }
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => Ok(Asked::Declined),
        Err(e) => Err(cannot_restart(e)),
    }
}

// Programs take a backslash for itself unless a quote follows it.
fn quote(arg: &str) -> String {
    let mut quoted = String::from('"');
    let mut backslashes = 0;
    for c in arg.chars() {
        if c == '"' {
            quoted.extend(repeat_n('\\', backslashes + 1));
        }
        backslashes = if c == '\\' { backslashes + 1 } else { 0 };
        quoted.push(c);
    }
    quoted.extend(repeat_n('\\', backslashes));
    quoted.push('"');
    quoted
}

fn cannot_restart(reason: impl std::fmt::Display) -> Error {
    Error::Os(format!("cannot restart as administrator: {reason}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::Instant;
    use std::{env, fs, thread};

    const AWKWARD: [&str; 10] = [
        "plain",
        "two words",
        "",
        r#"say "hi" twice"#,
        r"C:\Program Files\",
        r#"quote after backslashes \\""#,
        r"\\server\share",
        "%PATH% & ^ | <x>",
        "tab\tand\nline",
        "naïve 日本語 🙂",
    ];

    // Not a check of its own. The tests below start it in a new process, where it
    // writes down the arguments that arrived.
    #[test]
    fn write_down_arguments() {
        let mut given = env::args().skip_while(|arg| arg != "--").skip(1);
        if let Some(file) = given.next() {
            let list: Vec<String> = given.collect();
            let partial = format!("{file}.partial");
            fs::write(&partial, list.join("\0")).unwrap();
            fs::rename(partial, file).unwrap();
        }
    }

    // As above, for the tests that need a process that stays.
    #[test]
    fn stay_for_a_while() {
        if env::args().any(|arg| arg == "--stay") {
            thread::sleep(Duration::from_secs(20));
        }
    }

    const STAY: [&str; 4] = [
        "--exact",
        "windows::elevate::tests::stay_for_a_while",
        "--",
        "--stay",
    ];

    fn started(args: &[&str]) -> Started {
        match start(w!("open"), &env::current_exe().unwrap(), args).unwrap() {
            Asked::Accepted(started) => started,
            Asked::Declined => panic!("declined without a prompt"),
        }
    }

    #[test]
    fn a_new_process_can_be_waited_for() {
        let limit = Duration::from_secs(60);
        assert!(started(&["--list"]).ended_within(limit).unwrap());
        let staying = started(&STAY);
        assert!(!staying.ended_within(Duration::ZERO).unwrap());
        assert!(staying.ended_within(limit).unwrap());
    }

    #[test]
    fn a_process_is_waited_for_by_its_id() {
        let mut child = Command::new(env::current_exe().unwrap())
            .args(STAY)
            .spawn()
            .unwrap();
        let id = child.id();
        let short = Duration::from_millis(100);
        assert!(!wait_for_older(id, None, short).unwrap());
        assert!(!wait_for_older(id, Some(u64::MAX), short).unwrap());
        // Younger than us, so it cannot be what started us: the id was reused.
        assert!(wait_for_starter(id, Duration::from_secs(60)).unwrap());
        assert!(!wait_for_older(id, None, Duration::ZERO).unwrap());

        child.kill().unwrap();
        child.wait().unwrap();
        assert!(wait_for_older(id, None, Duration::from_secs(30)).unwrap());
        // Ids are multiples of four, so no process has this one.
        assert!(wait_for_starter(u32::MAX - 2, short).unwrap());
    }

    #[test]
    fn an_elevation_that_cannot_be_read_counts() {
        assert!(elevated_or_unknown(None));
        assert!(elevated_or_unknown(Some(TOKEN_ELEVATION {
            TokenIsElevated: 1
        })));
        assert!(!elevated_or_unknown(Some(TOKEN_ELEVATION {
            TokenIsElevated: 0
        })));
    }

    #[test]
    fn an_elevated_process_has_nothing_to_become() {
        assert!(!(is_elevated() && can_elevate()));
    }

    fn started_with(verb: PCWSTR, args: &[&str]) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("arguments");
        let mut all = vec![
            "--exact",
            "windows::elevate::tests::write_down_arguments",
            "--",
            file.to_str().unwrap(),
        ];
        all.extend(args);
        let asked = start(verb, &env::current_exe().unwrap(), &all).unwrap();
        assert!(matches!(asked, Asked::Accepted(_)));

        let deadline = Instant::now() + Duration::from_secs(30);
        while !file.exists() {
            assert!(Instant::now() < deadline, "the new process wrote nothing");
            thread::sleep(Duration::from_millis(50));
        }
        let list = fs::read_to_string(file).unwrap();
        list.split('\0').map(str::to_owned).collect()
    }

    #[test]
    fn arguments_with_spaces_and_quotes_survive() {
        assert_eq!(started_with(w!("open"), &AWKWARD), AWKWARD);
    }

    #[test]
    #[ignore = "shows the administrator prompt, which has to be accepted"]
    fn arguments_survive_the_prompt() {
        assert_eq!(started_with(w!("runas"), &AWKWARD), AWKWARD);
    }

    #[test]
    #[ignore = "shows the administrator prompt, which has to be declined"]
    fn declining_the_prompt_is_not_an_error() {
        let asked = restart_elevated(&["--list"]).unwrap();
        assert!(matches!(asked, Asked::Declined));
    }

    #[test]
    fn an_argument_that_would_be_cut_short_is_refused() {
        let exe = env::current_exe().unwrap();
        assert!(start(w!("open"), &exe, &["--list", "a\0b"]).is_err());
    }

    #[test]
    fn a_program_that_is_missing_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(start(w!("open"), &dir.path().join("gone.exe"), &[]).is_err());
    }

    #[test]
    fn elevation_agrees_with_the_integrity_level() {
        let output = Command::new("whoami").arg("/groups").output().unwrap();
        let groups = String::from_utf8_lossy(&output.stdout);
        // The high and the system level.
        let high = ["S-1-16-12288", "S-1-16-16384"];
        let elevated = high.iter().any(|level| groups.contains(level));
        assert_eq!(is_elevated(), elevated);
    }
}
