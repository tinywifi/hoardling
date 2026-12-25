use super::volume;
use crate::Error;
use crate::autostart::{Entry, is_gone};
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const LABEL: &str = "cc.tinywifi.hoardling";

pub fn set(on: bool) -> Result<(), Error> {
    let dir = agents_dir()?;
    let exe = std::env::current_exe().map_err(io_error)?;
    if on {
        enable(&dir, &exe)
    } else {
        disable(&dir, &exe)
    }
}

pub(crate) fn current() -> Result<Entry, Error> {
    let exe = std::env::current_exe().map_err(io_error)?;
    entry(&agents_dir()?, &exe)
}

fn entry(dir: &Path, exe: &Path) -> Result<Entry, Error> {
    let Some(found) = read(dir)? else {
        return Ok(Entry::Missing);
    };
    if found == body(exe)?.as_bytes() {
        return Ok(Entry::Current);
    }
    let program = program(&found)?;
    Ok(if same_program(&program, exe) {
        // Ours as we write it, but for the spelling of the path.
        if found == body(&program)?.as_bytes() {
            Entry::Current
        } else {
            Entry::Other
        }
    } else if may_exist(&program) {
        Entry::Other
    } else {
        Entry::Missing
    })
}

// Also through a link, or in another case where the disk takes no notice of it.
fn same_program(one: &Path, other: &Path) -> bool {
    let file = |path: &Path| fs::metadata(path).ok().map(|m| (m.dev(), m.ino()));
    one == other || file(one).is_some_and(|one| Some(one) == file(other))
}

fn read(dir: &Path) -> Result<Option<Vec<u8>>, Error> {
    match fs::read(plist_path(dir)) {
        Ok(found) => Ok(Some(found)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_error(e)),
    }
}

// shortcut: reads the XML form that we write, and not a binary property list.
// Such an entry counts as one that cannot be read, so it is never removed.
fn program(plist: &[u8]) -> Result<PathBuf, Error> {
    std::str::from_utf8(plist)
        .ok()
        .and_then(|text| text.split_once("<key>ProgramArguments</key>"))
        .and_then(|(_, rest)| rest.split_once("<string>"))
        .and_then(|(_, rest)| rest.split_once("</string>"))
        .map(|(program, _)| PathBuf::from(unescape_xml(program)))
        .ok_or_else(|| Error::Os("the login entry cannot be read and was left as it is".into()))
}

// Also yes when the system cannot tell, so that the entry is left alone.
fn may_exist(program: &Path) -> bool {
    // An unmounted drive takes its folder under /Volumes with it.
    let volume: PathBuf = if program.starts_with("/Volumes") {
        program.components().take(3).collect()
    } else {
        "/".into()
    };
    !is_gone(program, &volume, Path::try_exists)
}

fn agents_dir() -> Result<PathBuf, Error> {
    agents_dir_in(std::env::var_os("HOME"))
}

fn agents_dir_in(home: Option<OsString>) -> Result<PathBuf, Error> {
    // Any other, also an empty one, would lead to a folder below the current one.
    let home = home.filter(|home| Path::new(home).is_absolute());
    let home = home.ok_or_else(|| Error::Os("HOME is not set to a full path".into()))?;
    Ok(Path::new(&home).join("Library/LaunchAgents"))
}

fn body(exe: &Path) -> Result<String, Error> {
    let exe = exe
        .to_str()
        .ok_or_else(|| Error::Os("the program path is not valid text".into()))?;
    plist(exe)
}

fn plist_path(dir: &Path) -> PathBuf {
    dir.join(format!("{LABEL}.plist"))
}

fn enable(dir: &Path, exe: &Path) -> Result<(), Error> {
    // A disk image, or the temporary folder that macOS runs a downloaded app
    // from. Either is gone at a later login.
    if volume::is_read_only(exe).unwrap_or(false) {
        return Err(Error::Os(
            "Hoardling runs from a disk image or a temporary place. Move it to the Applications \
             folder, open it there and turn the switch on again."
                .into(),
        ));
    }
    let body = body(exe)?;
    fs::create_dir_all(dir).map_err(io_error)?;
    let path = plist_path(dir);
    // Written next to the target and renamed, so launchd never reads half a file.
    let partial = path.with_extension("plist.partial");
    fs::write(&partial, body).map_err(io_error)?;
    fs::rename(&partial, &path).map_err(io_error)
}

fn disable(dir: &Path, exe: &Path) -> Result<(), Error> {
    let Some(found) = read(dir)? else {
        return Ok(());
    };
    let program = program(&found)?;
    if !same_program(&program, exe) {
        return if may_exist(&program) {
            Err(Error::Os(
                "the login entry belongs to another program and was left as it is".into(),
            ))
        } else {
            Ok(())
        };
    }
    match fs::remove_file(plist_path(dir)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io_error(e)),
        _ => Ok(()),
    }
}

// No KeepAlive key: launchd starts the app at login and leaves it alone
// after the user quits it.
fn plist(exe: &str) -> Result<String, Error> {
    let exe = escape_xml(exe)?;
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{LABEL}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{exe}</string>
		<string>--hidden</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
</dict>
</plist>
"#
    ))
}

fn escape_xml(text: &str) -> Result<String, Error> {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // XML 1.0 cannot carry most control characters, even escaped.
            c if c.is_control() && !matches!(c, '\t' | '\n' | '\r') => {
                return Err(Error::Os("the program path has a control character".into()));
            }
            c => out.push(c),
        }
    }
    Ok(out)
}

// The reverse of `escape_xml`, so `&amp;` comes last.
fn unescape_xml(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn io_error(e: std::io::Error) -> Error {
    Error::Os(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hoardling-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn path_is_escaped() {
        let text = plist("/Apps/A&B <x> \"q\" 'r'/hoardling").unwrap();
        assert!(text.contains(
            "<string>/Apps/A&amp;B &lt;x&gt; &quot;q&quot; &apos;r&apos;/hoardling</string>"
        ));
        assert!(!text.contains("A&B"));
        assert_eq!(
            program(text.as_bytes()).unwrap(),
            Path::new("/Apps/A&B <x> \"q\" 'r'/hoardling")
        );
    }

    #[test]
    fn without_a_home_there_is_no_folder() {
        assert!(agents_dir_in(None).is_err());
        assert!(agents_dir_in(Some("".into())).is_err());
        assert!(agents_dir_in(Some("Users/a".into())).is_err());
        let dir = agents_dir_in(Some("/Users/a".into())).unwrap();
        assert_eq!(dir, Path::new("/Users/a/Library/LaunchAgents"));
    }

    #[test]
    fn control_characters_are_refused() {
        assert!(plist("/Apps/bad\u{1}name").is_err());
    }

    #[test]
    fn starts_hidden_and_is_not_restarted() {
        let text = plist("/Applications/Hoardling.app/Contents/MacOS/hoardling").unwrap();
        let args = "<string>/Applications/Hoardling.app/Contents/MacOS/hoardling</string>\n\t\t<string>--hidden</string>";
        assert!(text.contains(args));
        assert!(text.contains("<key>RunAtLoad</key>\n\t<true/>"));
        assert!(!text.contains("KeepAlive"));
        assert!(text.contains("<string>cc.tinywifi.hoardling</string>"));
    }

    #[test]
    fn autostart_on_then_off() {
        let dir = temp_dir("autostart").join("LaunchAgents");
        let exe = Path::new("/tmp/Hoardling Test/hoardling");

        enable(&dir, exe).unwrap();
        let path = dir.join("cc.tinywifi.hoardling.plist");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("/tmp/Hoardling Test/hoardling"));
        assert!(!dir.join("cc.tinywifi.hoardling.plist.partial").exists());

        // Turning it on twice replaces the file.
        enable(&dir, Path::new("/tmp/other")).unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains("/tmp/other"));

        let other = Path::new("/tmp/other");
        disable(&dir, other).unwrap();
        assert!(!path.exists());
        disable(&dir, other).unwrap();
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn the_entry_is_told_apart() {
        let dir = temp_dir("autostart-read").join("LaunchAgents");
        let exe = Path::new("/Applications/Hoardling.app/Contents/MacOS/hoardling");
        assert_eq!(entry(&dir, exe).unwrap(), Entry::Missing);
        // Reading made nothing.
        assert!(!dir.exists());

        enable(&dir, exe).unwrap();
        assert_eq!(entry(&dir, exe).unwrap(), Entry::Current);
        // The one in the entry is not there, so it starts nothing.
        let ours = std::env::current_exe().unwrap();
        assert_eq!(entry(&dir, &ours).unwrap(), Entry::Missing);
        disable(&dir, &ours).unwrap();
        assert!(plist_path(&dir).exists());

        enable(&dir, &ours).unwrap();
        assert_eq!(entry(&dir, exe).unwrap(), Entry::Other);
        assert!(disable(&dir, exe).is_err());
        assert!(plist_path(&dir).exists());
        enable(&dir, exe).unwrap();

        let path = plist_path(&dir);
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text.replace("<string>--hidden</string>", "")).unwrap();
        assert_eq!(entry(&dir, exe).unwrap(), Entry::Other);

        fs::write(&path, b"bplist00\x00").unwrap();
        assert!(entry(&dir, exe).is_err());
        assert!(disable(&dir, exe).is_err());
        assert!(path.exists());

        // A folder in the place of the file cannot be read.
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(entry(&dir, exe).is_err());
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn a_program_on_a_read_only_volume_is_not_entered() {
        assert!(!volume::is_read_only(Path::new("/Applications")).unwrap());
        // The sealed system volume is mounted read-only, as a disk image is.
        let dir = temp_dir("autostart-read-only").join("LaunchAgents");
        let error = enable(&dir, Path::new("/bin/ls")).unwrap_err();
        assert!(error.to_string().contains("Applications folder"), "{error}");
        assert!(!dir.exists());
    }

    #[test]
    fn another_spelling_is_still_this_program() {
        let folder = temp_dir("autostart-spelling");
        let dir = folder.join("LaunchAgents");
        let (exe, link) = (folder.join("hoardling"), folder.join("link"));
        fs::create_dir_all(&folder).unwrap();
        fs::write(&exe, "").unwrap();
        std::os::unix::fs::symlink(&exe, &link).unwrap();
        enable(&dir, &link).unwrap();
        assert_eq!(entry(&dir, &exe).unwrap(), Entry::Current);
        disable(&dir, &exe).unwrap();
        assert_eq!(entry(&dir, &exe).unwrap(), Entry::Missing);
        let _ = fs::remove_dir_all(folder);
    }

    #[test]
    fn an_entry_on_a_drive_that_is_not_there_is_left() {
        let dir = temp_dir("autostart-away").join("LaunchAgents");
        enable(&dir, Path::new("/Volumes/no such disk/hoardling")).unwrap();
        let ours = std::env::current_exe().unwrap();
        assert_eq!(entry(&dir, &ours).unwrap(), Entry::Other);
        assert!(disable(&dir, &ours).is_err());
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn off_without_a_folder_is_fine() {
        disable(&temp_dir("missing"), Path::new("/tmp/other")).unwrap();
    }
}
