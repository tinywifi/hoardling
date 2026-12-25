use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, Prefix};
use windows::Wdk::Storage::FileSystem::{FileFsDeviceInformation, NtQueryVolumeInformationFile};
use windows::Wdk::System::SystemServices::{FILE_FS_DEVICE_INFORMATION, FILE_REMOTE_DEVICE};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, GetDriveTypeW, GetVolumeInformationByHandleW, GetVolumePathNameW,
};
use windows::Win32::System::IO::IO_STATUS_BLOCK;
use windows::Win32::System::SystemServices::FILE_PERSISTENT_ACLS;
use windows::core::PCWSTR;

pub(crate) fn on_network(path: &Path) -> io::Result<bool> {
    // The name says enough, and a server that is off can take long to not answer.
    if names_a_share(path) {
        return Ok(true);
    }
    let file = open(path)?;
    let mut status = IO_STATUS_BLOCK::default();
    let mut device = FILE_FS_DEVICE_INFORMATION::default();
    // SAFETY: the handle is open, both structs outlive the call, and the size
    // is that of `device`.
    unsafe {
        NtQueryVolumeInformationFile(
            HANDLE(file.as_raw_handle()),
            &mut status,
            (&raw mut device).cast(),
            size_of_val(&device) as u32,
            FileFsDeviceInformation,
        )
    }
    .ok()?;
    Ok(device.Characteristics & FILE_REMOTE_DEVICE != 0)
}

/// Asks the open folder and not `GetVolumePathNameW`. By its documentation that one
/// takes a relative path to be on the boot drive, and it does not mention links.
pub(crate) fn keeps_owners(path: &Path) -> io::Result<bool> {
    let folder = open(path)?;
    let mut flags = 0;
    // SAFETY: the handle is open, and `flags` outlives the call.
    unsafe {
        let folder = HANDLE(folder.as_raw_handle());
        GetVolumeInformationByHandleW(folder, None, None, None, Some(&mut flags), None)?;
    }
    Ok(flags & FILE_PERSISTENT_ACLS != 0)
}

/// Opening follows links, substituted drives and connected ones alike.
fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(0)
        // Without the flag a folder cannot be opened.
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)
}

pub(crate) fn on_removable(path: &Path) -> io::Result<bool> {
    // Follows links and substituted drives to the volume that holds the files.
    let path: Vec<u16> = path
        .canonicalize()?
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    // The root is never longer than the path it was taken from.
    let mut root = vec![0u16; path.len() + 1];
    // SAFETY: `path` ends in a zero and `root` outlives both calls.
    let kind = unsafe {
        GetVolumePathNameW(PCWSTR(path.as_ptr()), &mut root)?;
        GetDriveTypeW(PCWSTR(root.as_ptr()))
    };
    removable(kind)
}

// The numbers are those of the `DRIVE_` constants. 0 is unknown and 1 is a
// root without a volume.
fn removable(kind: u32) -> io::Result<bool> {
    match kind {
        // Removable and CD-ROM.
        2 | 5 => Ok(true),
        // Fixed, remote and RAM disk.
        3 | 4 | 6 => Ok(false),
        _ => Err(io::Error::other(
            "Windows cannot tell what kind of drive it is",
        )),
    }
}

pub(crate) fn names_a_share(path: &Path) -> bool {
    matches!(
        path.components().next(),
        Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..))
    )
}

#[cfg(test)]
mod tests {
    use super::removable;
    use crate::volume::{is_remote, is_removable};
    use std::os::windows::fs::symlink_dir;
    use std::path::Path;
    use std::process::Command;

    // Every Windows shares its system drive with its own administrators.
    const SHARE: &str = r"\\localhost\C$";

    #[test]
    fn unc_path_is_remote() {
        for path in [
            SHARE,
            r"\\localhost\C$\Windows",
            r"\\?\UNC\localhost\C$\Windows",
            "//localhost/C$/Windows",
            r"\\no-such-server.invalid\share\folder",
        ] {
            assert!(is_remote(Path::new(path)).unwrap(), "{path}");
        }
    }

    #[test]
    fn only_drives_that_can_be_taken_out_are_removable() {
        for (kind, want) in [(2, true), (5, true), (3, false), (4, false), (6, false)] {
            assert_eq!(removable(kind).unwrap(), want, "{kind}");
        }
        for unknown in [0, 1, 7] {
            assert!(removable(unknown).is_err(), "{unknown}");
        }
    }

    #[test]
    fn a_share_is_not_a_removable_drive() {
        assert!(!is_removable(Path::new(SHARE)).unwrap());
        assert!(!is_removable(Path::new(r"C:\Windows")).unwrap());
    }

    #[test]
    fn a_link_to_a_share_is_remote() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("link");
        symlink_dir(SHARE, &link).unwrap();
        assert!(link.join("Windows").is_dir(), "the share does not answer");

        assert!(is_remote(&link).unwrap());
        assert!(is_remote(&link.join("Windows")).unwrap());
        assert!(is_remote(&link.join("not made yet").join("history.db")).unwrap());
        assert!(!is_remote(dir.path()).unwrap());
    }

    #[test]
    fn a_link_to_a_lost_share_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("link");
        symlink_dir(r"\\localhost\no such share", &link).unwrap();
        assert!(is_remote(&link.join("history.db")).is_err());
    }

    #[test]
    fn a_letter_for_a_share_is_remote() {
        struct Connected;
        impl Drop for Connected {
            fn drop(&mut self) {
                net_use(&["Q:", "/delete", "/yes"]);
            }
        }
        fn net_use(args: &[&str]) -> bool {
            let output = Command::new("net").arg("use").args(args).output().unwrap();
            output.status.success()
        }

        assert!(!Path::new(r"Q:\").exists(), "Q: is taken");
        assert!(is_remote(Path::new(r"Q:\Windows")).is_err());
        assert!(net_use(&["Q:", SHARE, "/persistent:no"]));
        let _connected = Connected;
        assert!(is_remote(Path::new(r"Q:\")).unwrap());
        assert!(is_remote(Path::new(r"Q:\Windows")).unwrap());
        assert!(is_remote(Path::new(r"Q:\not made yet\history.db")).unwrap());
    }
}
