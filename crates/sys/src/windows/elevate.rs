use crate::Error;
use std::iter::repeat_n;
use std::path::Path;
use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    /// A second Hoardling is starting, and this one should make way for it.
    Accepted,
    Declined,
}

pub fn is_elevated() -> bool {
    let mut elevation = TOKEN_ELEVATION::default();
    let mut size = size_of_val(&elevation) as u32;
    // SAFETY: the structs outlive the calls, `size` is that of `elevation`, and
    // the token handle is closed before returning.
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let answer = GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size,
            &mut size,
        );
        let _ = CloseHandle(token);
        answer.is_ok() && elevation.TokenIsElevated != 0
    }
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
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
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
        Ok(()) => Ok(Asked::Accepted),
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
    use std::time::{Duration, Instant};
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
        assert_eq!(asked, Asked::Accepted);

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
        assert_eq!(restart_elevated(&["--list"]).unwrap(), Asked::Declined);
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
