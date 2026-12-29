//! The command line. Package managers and our own documents still pass the switches of Inno
//! Setup, so those keep working.

use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    pub uninstall: bool,
    /// No window and no questions.
    pub silent: bool,
    /// Another folder than the default one.
    pub folder: Option<PathBuf>,
    /// A file to write what was done into.
    pub log: Option<PathBuf>,
}

/// Reads the switches after the name of the program. The error is a sentence for people.
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Options, String> {
    let mut options = Options::default();
    let mut args = args.into_iter().peekable();
    while let Some(arg) = args.next() {
        let unknown = || format!("Hoardling's setup does not know \"{arg}\".");
        let switch = arg.strip_prefix(['/', '-']).ok_or_else(unknown)?;
        let (name, value) = switch
            .split_once('=')
            .map_or((switch, None), |(name, value)| (name, Some(value)));
        match (name.to_ascii_uppercase().as_str(), value) {
            ("S" | "SILENT" | "VERYSILENT", None) => options.silent = true,
            ("UNINSTALL", None) => options.uninstall = true,
            // These have no meaning here: there is no restart, no other message box, and
            // Hoardling is never closed by force.
            (
                "SP-" | "SUPPRESSMSGBOXES" | "NORESTART" | "NOCANCEL" | "FORCECLOSEAPPLICATIONS",
                None,
            ) => {}
            ("DIR", Some(value)) => options.folder = Some(folder(value)?),
            // The switch of NSIS, whose folder has no quotation marks even with spaces in it.
            ("D", Some(value)) => {
                let mut value = value.to_string();
                while let Some(more) = args.next_if(|arg| !arg.starts_with(['/', '-'])) {
                    value = format!("{value} {more}");
                }
                options.folder = Some(folder(&value)?);
            }
            ("LOG", None | Some("")) => {
                options.log = Some(std::env::temp_dir().join("Hoardling-setup.log"));
            }
            ("LOG", Some(value)) => options.log = Some(value.into()),
            _ => return Err(unknown()),
        }
    }
    Ok(options)
}

/// A full path below the root of a drive or of a share. The uninstaller removes this folder, so
/// nothing that Windows would read as another one gets through.
fn folder(value: &str) -> Result<PathBuf, String> {
    // The last quotation mark of "C:\Folder\" arrives as a part of the path.
    let value = value.strip_suffix('"').unwrap_or(value).replace('/', r"\");
    let (start, least) = match value.as_bytes() {
        [b'\\', b'\\', ..] => (2, 3),
        [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic() => (3, 1),
        _ => (0, usize::MAX),
    };
    let parts: Vec<&str> = value[start..]
        .split('\\')
        .filter(|part| !part.is_empty())
        .collect();
    let wrong = |part: &&str| {
        part.contains([':', '*', '?', '"', '<', '>', '|']) || part.ends_with(['.', ' '])
    };
    if parts.len() < least || parts.iter().any(wrong) {
        return Err(format!(
            "\"{value}\" is not the full path of a folder, such as C:\\Programs\\Hoardling."
        ));
    }
    Ok(format!("{}{}", &value[..start], parts.join(r"\")).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(args: &[&str]) -> Result<Options, String> {
        parse(args.iter().map(|arg| arg.to_string()))
    }

    fn folder_of(args: &[&str]) -> Option<String> {
        let folder = read(args).ok()?.folder?;
        Some(folder.into_os_string().into_string().unwrap())
    }

    #[test]
    fn nothing_is_a_setup_with_a_window() {
        assert_eq!(read(&[]), Ok(Options::default()));
    }

    #[test]
    fn every_silent_switch_is_silent_in_any_case_and_with_a_dash() {
        for arg in [
            "/S",
            "/s",
            "-S",
            "/SILENT",
            "/VERYSILENT",
            "/VerySilent",
            "-verysilent",
        ] {
            assert_eq!(
                read(&[arg]),
                Ok(Options {
                    silent: true,
                    ..Options::default()
                }),
                "{arg}"
            );
        }
        for arg in ["/UNINSTALL", "-uninstall"] {
            let wanted = Options {
                uninstall: true,
                ..Options::default()
            };
            assert_eq!(read(&[arg]), Ok(wanted), "{arg}");
        }
    }

    #[test]
    fn switches_of_inno_setup_without_a_meaning_here_change_nothing() {
        for arg in [
            "/SP-",
            "-sp-",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/norestart",
            "/FORCECLOSEAPPLICATIONS",
            "/NOCANCEL",
        ] {
            assert_eq!(read(&[arg]), Ok(Options::default()), "{arg}");
        }
    }

    #[test]
    fn a_folder_is_taken_from_both_switches() {
        for (args, wanted) in [
            (&[r"/DIR=C:\Apps\Hoardling"][..], r"C:\Apps\Hoardling"),
            (&[r"-dir=C:\My apps\Zoë 東京"], r"C:\My apps\Zoë 東京"),
            (&["/DIR=c:/Apps/Hoardling/"], r"c:\Apps\Hoardling"),
            (&[r"/DIR=C:\\Apps\\Hoardling"], r"C:\Apps\Hoardling"),
            // What Windows makes of /DIR="C:\Apps\".
            (&[r#"/DIR=C:\Apps""#], r"C:\Apps"),
            (
                &[r"/DIR=\\server\share\Hoardling"],
                r"\\server\share\Hoardling",
            ),
            (&[r"/D=C:\Apps\Hoardling"], r"C:\Apps\Hoardling"),
            (&["/S", r"/D=C:\My", "own", "apps"], r"C:\My own apps"),
            (&[r"/D=C:\My", "apps", "/S"], r"C:\My apps"),
        ] {
            assert_eq!(folder_of(args).as_deref(), Some(wanted), "{args:?}");
        }
        assert!(read(&[r"/D=C:\My", "apps", "/S"]).unwrap().silent);
    }

    #[test]
    fn a_folder_that_windows_would_read_differently_is_refused() {
        for value in [
            "",
            "Hoardling",
            r"\Hoardling",
            r"C:Hoardling",
            r"C:\",
            r"\\server\share",
            r"\\?\C:\Apps\Hoardling",
            r"\\.\C:\Apps\Hoardling",
            r"C:\Apps\..",
            r"C:\Apps\Hoardling.",
            r"C:\Apps \Hoardling",
            r"C:\Apps\Hoard:ling",
            r"%LOCALAPPDATA%\Hoardling",
            // /DIR="C:\Apps\" /LOG="C:\log.txt" arrives as one argument.
            r#"C:\Apps" /LOG=C:\log.txt"#,
        ] {
            let said = read(&[&format!("/DIR={value}")]).unwrap_err();
            assert!(
                said.contains("is not the full path of a folder"),
                "{value}: {said}"
            );
        }
    }

    #[test]
    fn a_log_goes_where_it_is_told_or_into_the_temporary_folder() {
        let log = |arg| read(&[arg]).unwrap().log.unwrap();
        assert_eq!(
            log(r"/LOG=C:\My logs\setup.log"),
            PathBuf::from(r"C:\My logs\setup.log")
        );
        assert_eq!(log("-log=here.txt"), PathBuf::from("here.txt"));
        for arg in ["/LOG", "/LOG="] {
            assert_eq!(log(arg), std::env::temp_dir().join("Hoardling-setup.log"));
        }
    }

    #[test]
    fn anything_else_is_named_and_refused() {
        for arg in [
            "/ALLUSERS",
            "/S=1",
            "/DIR",
            "/D",
            "/",
            "",
            "Hoardling",
            "--silent",
            "/SP",
        ] {
            assert_eq!(
                read(&["/S", arg]),
                Err(format!("Hoardling's setup does not know \"{arg}\"."))
            );
        }
    }

    #[test]
    fn the_switches_of_the_package_managers_are_known() {
        let winget = include_str!("../../../packaging/winget/tinywifi.Hoardling.installer.yaml");
        let choco = include_str!("../../../packaging/chocolatey/tools/chocolateyinstall.ps1");
        let mut found = 0;
        for line in winget.lines().chain(choco.lines()) {
            let line = line.trim();
            let Some(switches) = line
                .strip_prefix("Silent: ")
                .or_else(|| line.strip_prefix("SilentWithProgress: "))
                .or_else(|| line.strip_prefix("silentArgs = "))
            else {
                continue;
            };
            let options = parse(switches.trim_matches('\'').split(' ').map(String::from));
            assert_eq!(
                options,
                Ok(Options {
                    silent: true,
                    ..Options::default()
                }),
                "{line}"
            );
            found += 1;
        }
        assert_eq!(found, 3);
    }
}
