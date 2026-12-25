use std::io;
use std::path::Path;

#[cfg(target_os = "macos")]
use crate::macos::volume::{keeps_owners, on_network, on_removable};
#[cfg(windows)]
use crate::windows::volume::{keeps_owners, on_network, on_removable};

// Development builds have no drives to tell apart.
#[cfg(not(any(windows, target_os = "macos")))]
fn on_network(path: &Path) -> io::Result<bool> {
    path.metadata().map(|_| false)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn keeps_owners(path: &Path) -> io::Result<bool> {
    path.metadata().map(|_| true)
}

#[cfg(not(any(windows, target_os = "macos")))]
use on_network as on_removable;

/// Answers for the nearest folder that exists, since the one asked about may not
/// be made yet. An error means that nobody can tell, for example because a drive
/// is not connected, so it must not be taken for "local". A server that does not
/// answer can hold this up, so keep it off the interface thread. On macOS the
/// folder of a share is gone while it is not mounted, so a "local" for a folder
/// that does not exist yet holds only until it is made.
pub fn is_remote(path: &Path) -> io::Result<bool> {
    nearest(path, on_network)
}

/// Whether the drive can be taken out, asked like `is_remote` and with the same
/// limits: an error means that nobody can tell, and it can block. A disk that
/// the system calls fixed, such as many on USB, is not seen as removable.
pub fn is_removable(path: &Path) -> io::Result<bool> {
    nearest(path, on_removable)
}

fn nearest(path: &Path, ask: fn(&Path) -> io::Result<bool>) -> io::Result<bool> {
    let path = std::path::absolute(path)?;
    for folder in path.ancestors() {
        let answer = ask(folder);
        let missing = matches!(&answer, Err(e) if e.kind() == io::ErrorKind::NotFound);
        // A link that leads nowhere is there all the same, and the folder it is
        // in cannot answer for it. Neither can the parents of a lost share, and
        // each would wait for the server again.
        if !missing || is_lost_share(&answer) || folder.symlink_metadata().is_ok() {
            return answer;
        }
    }
    Err(io::ErrorKind::NotFound.into())
}

/// Whether the drive keeps other people out of files that only their owner may
/// open. FAT and exFAT do not, and neither the change of the permissions nor a
/// look at them afterwards has to fail there. The folder has to exist, and it is
/// the folder itself that is asked, so its path may be relative or lead through a
/// link. For a share the answer is what its server says.
pub fn keeps_private(folder: &Path) -> io::Result<bool> {
    keeps_owners(folder)
}

/// What to tell when `keeps_private` says no.
pub fn not_private() -> io::Error {
    let why = if cfg!(target_os = "macos") {
        "the drive with the data folder cannot keep files private. Move the data folder to the internal drive. If this drive has the format APFS, it is enough to turn off \"Ignore ownership on this volume\" in the Finder's info window for it"
    } else if cfg!(windows) {
        "the drive with the data folder cannot keep files private. Move the data folder to a drive with NTFS"
    } else {
        "the drive with the data folder cannot keep files private. Move the data folder to another drive"
    };
    io::Error::new(io::ErrorKind::Unsupported, why)
}

fn is_lost_share(answer: &io::Result<bool>) -> bool {
    const ERROR_BAD_NETPATH: i32 = 53;
    const ERROR_BAD_NET_NAME: i32 = 67;
    let code = answer.as_ref().err().and_then(io::Error::raw_os_error);
    cfg!(windows) && matches!(code, Some(ERROR_BAD_NETPATH | ERROR_BAD_NET_NAME))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_folder_is_local() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("history.db");
        std::fs::write(&file, "").unwrap();
        assert!(!is_remote(dir.path()).unwrap());
        assert!(!is_remote(&file).unwrap());
        assert!(!is_remote(Path::new(".")).unwrap());
    }

    #[test]
    fn missing_folder_asks_its_parent() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("not made yet").join("history.db");
        assert!(!is_remote(&missing).unwrap());
        assert!(!is_remote(Path::new("not made yet")).unwrap());
        assert!(!is_removable(&missing).unwrap());
    }

    #[test]
    fn the_folder_for_temporary_files_is_not_removable() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!is_removable(dir.path()).unwrap());
        assert!(!is_removable(Path::new(".")).unwrap());
    }

    #[test]
    fn drive_of_the_system_keeps_files_private() {
        let dir = tempfile::tempdir().unwrap();
        assert!(keeps_private(dir.path()).unwrap());
        assert!(keeps_private(Path::new(".")).unwrap());
        assert!(keeps_private(&dir.path().join("not made yet")).is_err());
    }

    // Where it would lead is unknown, so the folder it is in must not answer.
    #[test]
    fn a_link_to_nowhere_is_an_error() {
        #[cfg(unix)]
        use std::os::unix::fs::symlink;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_dir as symlink;

        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("link");
        symlink(dir.path().join("gone"), &link).unwrap();
        assert!(is_remote(&link).is_err());
        assert!(is_remote(&link.join("history.db")).is_err());
        assert!(is_removable(&link).is_err());
    }
}
