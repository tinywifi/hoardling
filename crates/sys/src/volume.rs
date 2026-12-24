use std::io;
use std::path::Path;

#[cfg(target_os = "macos")]
use crate::macos::volume::on_network;
#[cfg(windows)]
use crate::windows::volume::on_network;

// Development builds have no drives to tell apart.
#[cfg(not(any(windows, target_os = "macos")))]
fn on_network(path: &Path) -> io::Result<bool> {
    path.metadata().map(|_| false)
}

/// Answers for the nearest folder that exists, since the one asked about may not
/// be made yet. An error means that nobody can tell, for example because a drive
/// is not connected, so it must not be taken for "local". A server that does not
/// answer can hold this up, so keep it off the interface thread. On macOS the
/// folder of a share is gone while it is not mounted, so a "local" for a folder
/// that does not exist yet holds only until it is made.
pub fn is_remote(path: &Path) -> io::Result<bool> {
    let path = std::path::absolute(path)?;
    for folder in path.ancestors() {
        let answer = on_network(folder);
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
    }
}
