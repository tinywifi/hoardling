//! What is on this computer: an installed copy, a running Hoardling, the default folder.
// Only Windows runs this, but its logic is tested everywhere.
#![cfg_attr(not(windows), allow(dead_code))]

use crate::install::INNO;
use crate::plan::{Facts, Installed};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Under the current user. Inno Setup named it so, and winget and installed copies of 0.1.x point
/// at it.
pub const ENTRY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{CBC0E224-E587-409B-9F73-76330F875D70}_is1";

#[cfg(windows)]
pub fn find(version: &str) -> Facts {
    find_at(version, ENTRY)
}

#[cfg(windows)]
fn find_at(version: &str, entry: &str) -> Facts {
    use crate::install::system;

    let read = |name| system::read_text(entry, name);
    let installed = installed(read("InstallLocation"), read("DisplayVersion"));
    // Without it nothing can be installed until a folder is chosen, and the work says so.
    let default_folder = system::programs().map(|folder| folder.join("Hoardling"));
    let default_folder = default_folder.unwrap_or_default();
    let folder = installed
        .as_ref()
        .map_or(&default_folder, |copy| &copy.folder);
    let running = system::is_running(folder);
    Facts {
        version: version.into(),
        installed,
        default_folder,
        running,
        clips_deletable: crate::uninstall::clips_deletable(),
    }
}

#[cfg(not(windows))]
pub fn find(version: &str) -> Facts {
    Facts {
        version: version.into(),
        ..Facts::default()
    }
}

fn installed(folder: Option<OsString>, version: Option<OsString>) -> Option<Installed> {
    let folder = folder.filter(|folder| !folder.is_empty())?;
    // Inno Setup ends it with a backslash, which this leaves out.
    let folder: PathBuf = Path::new(&folder).components().collect();
    Some(Installed {
        version: version.unwrap_or_default().to_string_lossy().into_owned(),
        by_inno: folder.join(INNO[0]).is_file(),
        folder,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_is_only_installed_with_a_folder() {
        assert!(installed(None, Some("0.1.1".into())).is_none());
        assert!(installed(Some("".into()), Some("0.1.1".into())).is_none());
    }

    #[test]
    fn a_copy_by_inno_setup_is_told_by_its_uninstaller() {
        let folder = tempfile::tempdir().unwrap();
        let mut written = folder.path().as_os_str().to_owned();
        written.push(std::path::MAIN_SEPARATOR_STR);
        let find = || installed(Some(written.clone()), Some("0.1.1".into())).unwrap();

        let ours = find();
        assert_eq!(ours.version, "0.1.1");
        assert_eq!(ours.folder.as_os_str(), folder.path().as_os_str());
        assert!(!ours.by_inno);

        std::fs::write(folder.path().join("unins000.exe"), "").unwrap();
        assert!(find().by_inno);
    }

    #[cfg(windows)]
    #[test]
    fn a_computer_without_hoardling_has_a_default_folder() {
        let facts = find_at(
            "1.2.3",
            r"Software\Hoardling setup test that is never written",
        );
        assert_eq!(facts.version, "1.2.3");
        assert!(facts.installed.is_none());
        assert!(!facts.running);
        let expected =
            Path::new(&std::env::var_os("LOCALAPPDATA").unwrap()).join(r"Programs\Hoardling");
        assert_eq!(facts.default_folder, expected);
    }
}
