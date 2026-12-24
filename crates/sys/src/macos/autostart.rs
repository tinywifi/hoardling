use crate::Error;
use crate::autostart::Entry;
use std::fs;
use std::path::{Path, PathBuf};

const LABEL: &str = "cc.tinywifi.hoardling";

pub fn set(on: bool) -> Result<(), Error> {
    let dir = agents_dir()?;
    if on {
        let exe = std::env::current_exe().map_err(io_error)?;
        enable(&dir, &exe)
    } else {
        disable(&dir)
    }
}

pub(crate) fn current() -> Result<Entry, Error> {
    let exe = std::env::current_exe().map_err(io_error)?;
    entry(&agents_dir()?, &exe)
}

fn entry(dir: &Path, exe: &Path) -> Result<Entry, Error> {
    match fs::read(plist_path(dir)) {
        Ok(found) if found == body(exe)?.as_bytes() => Ok(Entry::Current),
        Ok(_) => Ok(Entry::Other),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Entry::Missing),
        Err(e) => Err(io_error(e)),
    }
}

fn agents_dir() -> Result<PathBuf, Error> {
    let home = std::env::var_os("HOME").ok_or_else(|| Error::Os("HOME is not set".into()))?;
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
    let body = body(exe)?;
    fs::create_dir_all(dir).map_err(io_error)?;
    let path = plist_path(dir);
    // Written next to the target and renamed, so launchd never reads half a file.
    let partial = path.with_extension("plist.partial");
    fs::write(&partial, body).map_err(io_error)?;
    fs::rename(&partial, &path).map_err(io_error)
}

fn disable(dir: &Path) -> Result<(), Error> {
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

        disable(&dir).unwrap();
        assert!(!path.exists());
        disable(&dir).unwrap();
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
        let other = Path::new("/tmp/other");
        assert_eq!(entry(&dir, other).unwrap(), Entry::Other);

        let path = plist_path(&dir);
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text.replace("<string>--hidden</string>", "")).unwrap();
        assert_eq!(entry(&dir, exe).unwrap(), Entry::Other);

        // A folder in the place of the file cannot be read.
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(entry(&dir, exe).is_err());
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn off_without_a_folder_is_fine() {
        disable(&temp_dir("missing")).unwrap();
    }
}
