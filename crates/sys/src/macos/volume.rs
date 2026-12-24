use std::ffi::CString;
use std::io;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

pub(crate) fn on_network(path: &Path) -> io::Result<bool> {
    Ok(flags(path)? & libc::MNT_LOCAL as u32 == 0)
}

/// With "Ignore ownership on this volume" every file belongs to whoever looks at it.
/// macOS turns that on for external drives, whatever their format is.
pub(crate) fn keeps_owners(path: &Path) -> io::Result<bool> {
    Ok(flags(path)? & libc::MNT_IGNORE_OWNERSHIP as u32 == 0)
}

fn flags(path: &Path) -> io::Result<u32> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    let mut volume = MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: the path ends in a zero, and `volume` is read only once the call
    // has filled it.
    unsafe {
        if libc::statfs(path.as_ptr(), volume.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(volume.assume_init().f_flags)
    }
}

#[cfg(test)]
mod tests {
    use crate::volume::{is_remote, keeps_private};
    use std::path::Path;
    use std::process::Command;

    // The map of network home folders is mounted on every Mac and is not local,
    // so there is one of each kind without a server.
    #[test]
    fn agrees_with_the_list_of_mounts() {
        let output = Command::new("/sbin/mount").output().unwrap();
        let list = String::from_utf8(output.stdout).unwrap();
        let mut remote = 0;
        for line in list.lines() {
            let (what, options) = line.rsplit_once(" (").unwrap();
            let (_, place) = what.split_once(" on ").unwrap();
            let local = options
                .trim_end_matches(')')
                .split(", ")
                .any(|option| option == "local");
            assert_eq!(is_remote(Path::new(place)).unwrap(), !local, "{line}");
            let owners = !options.contains("noowners");
            assert_eq!(keeps_private(Path::new(place)).unwrap(), owners, "{line}");
            remote += usize::from(!local);
        }
        assert!(remote > 0, "nothing remote in:\n{list}");
    }
}
