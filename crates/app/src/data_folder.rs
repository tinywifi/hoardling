//! The folder with the history, the settings and the scripts. Whoever can write there can make
//! Hoardling start a program, so it is closed to other accounts before anything is read from it.

use crate::settings;
use hoardling_sys::volume::{self, Access, Links, NotPrivate};
use std::fs::{self, File};
use std::io;
use std::path::Path;

pub const HISTORY: &str = "hoardling.db";

/// Lies in the folder while it is closed and looked through, because a start can end halfway.
const UNCHECKED: &str = "not-checked-yet";

const CLOSED: &str = "The data folder was open to other accounts of this computer until now. Hoardling has closed it. Look through your settings, scripts and programs, because someone may have changed them.";
const ELEVATED: &str = "Other accounts of this computer can open it, so Hoardling does not use it as administrator. Start Hoardling once without administrator rights, and it closes the folder.";
const OPEN: &str =
    "Other accounts of this computer can read your clips and make Hoardling start programs";

/// Makes the folder if needed and closes it to other accounts, unless it is private already. An
/// error means that nothing in it may be used. A text is for the person, once for each start.
///
/// The folder may be a link. Do not call this for a folder that `history_place` refused.
pub fn prepare(dir: &Path) -> io::Result<Option<String>> {
    prepare_as(dir, lends_rights())
}

fn lends_rights() -> bool {
    #[cfg(windows)]
    return hoardling_sys::windows::elevate::lends_rights();
    #[cfg(unix)]
    false
}

/// While other programs of the person have fewer rights than this one, they could put a link
/// into the folder and have it open a protected place to them. So nothing is changed then, and an
/// open folder is refused, because what others wrote there would run as administrator.
fn prepare_as(dir: &Path, lends_rights: bool) -> io::Result<Option<String>> {
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)?;
    }
    match volume::create_private_dir(dir) {
        Err(error) if !dir.is_dir() => return Err(error),
        _ => {}
    }
    if !volume::keeps_private(dir)? {
        return Ok(Some(format!("{OPEN}: {}.", NotPrivate::Drive)));
    }
    let marker = dir.join(UNCHECKED);
    match volume::access(dir, Links::Follow)? {
        Access::Foreign => return Err(foreign("The data folder")),
        Access::Private if !exists(&marker)? => return Ok(None),
        _ if lends_rights => return Err(io::Error::other(ELEVATED)),
        _ => {}
    }
    let empty = fs::read_dir(dir)?.next().is_none();
    let ours = [settings::FILE, HISTORY, UNCHECKED];
    if !empty && !ours.iter().any(|name| dir.join(name).is_file()) {
        return Err(io::Error::other(
            "It holds other files, and Hoardling would close all of them to other accounts. Choose a new or empty folder for the data.",
        ));
    }
    mark(&marker)?;
    let closed = volume::make_private(dir, Links::Follow).and_then(|()| {
        // Some drives accept permissions and forget them.
        match volume::access(dir, Links::Follow)? {
            Access::Private => Ok(()),
            _ => Err(NotPrivate::Drive),
        }
    });
    if let Err(error) = closed {
        return Ok(Some(format!("{OPEN}: {error}.")));
    }
    // Until here another account could take the mark away.
    mark(&marker)?;
    check_contents(dir)?;
    match fs::remove_file(&marker) {
        // Two starts at the same time.
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    Ok((!empty).then(|| CLOSED.into()))
}

/// Finds what another account left in the folder, and closes what has rules of its own.
fn check_contents(dir: &Path) -> io::Result<()> {
    let mut folders = vec![dir.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let path = entry.path();
            match volume::access(&path, Links::Refuse) {
                Ok(Access::Foreign) => {
                    return Err(foreign(&format!("{} in the data folder", path.display())));
                }
                // On Unix nobody gets past the closed folder.
                #[cfg(windows)]
                Ok(Access::Open) => volume::make_private(&path, Links::Refuse)?,
                Ok(_) => {}
                // Another Hoardling is running and has put its file away.
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            }
            if entry.file_type()?.is_dir() {
                folders.push(path);
            }
        }
    }
    Ok(())
}

fn foreign(what: &str) -> io::Error {
    let text = format!(
        "{what} belongs to another account of this computer, which may have changed it. If it is yours, make your account its owner. If not, delete it or choose another data folder."
    );
    io::Error::new(io::ErrorKind::PermissionDenied, text)
}

fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        result => result.map(|_| true),
    }
}

fn mark(marker: &Path) -> io::Result<()> {
    match File::create_new(marker) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        result => result.map(drop),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::external::tests::link;
    #[cfg(windows)]
    use crate::peers::tests::icacls;
    use tempfile::TempDir;

    /// Lets everyone in, also into what is made there later.
    pub(crate) fn open_up(path: &Path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o777)).unwrap();
        }
        #[cfg(windows)]
        {
            let inherited = if path.is_dir() { "(OI)(CI)" } else { "" };
            icacls(path, &["/grant", &format!("*S-1-1-0:{inherited}F")]);
        }
        assert_eq!(of(path), Access::Open);
    }

    /// Hands a file to another account, or says that this process may not do that.
    fn give_away(path: &Path) -> bool {
        #[cfg(unix)]
        return std::os::unix::fs::lchown(path, Some(12345), None).is_ok();
        #[cfg(windows)]
        {
            // The guests, a group that no test runs as.
            let shown = icacls(path, &["/setowner", "*S-1-5-32-546"]);
            assert_eq!(
                of(path),
                Access::Foreign,
                "run it as administrator: {shown}"
            );
            true
        }
    }

    /// A start with ordinary rights, whatever this process has.
    fn prepare(dir: &Path) -> io::Result<Option<String>> {
        prepare_as(dir, false)
    }

    pub(crate) fn of(path: &Path) -> Access {
        volume::access(path, Links::Follow).unwrap()
    }

    /// A folder with a history that everyone can open.
    fn open_folder() -> (TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        fs::create_dir(&data).unwrap();
        open_up(&data);
        fs::write(data.join(HISTORY), "clips").unwrap();
        fs::create_dir(data.join("scripts")).unwrap();
        fs::write(data.join("scripts/a.rhai"), "a").unwrap();
        (dir, data)
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_new_folder_is_private_and_stays_so() {
        let dir = tempfile::tempdir().unwrap();
        open_up(dir.path());
        let data = dir.path().join("Hoardling/data");
        for elevated in [true, false, false] {
            assert_eq!(prepare_as(&data, elevated).unwrap(), None);
            assert_eq!(of(&data), Access::Private);
        }
        assert!(names(&data).is_empty());
    }

    #[test]
    fn an_empty_folder_is_closed_without_a_word() {
        let dir = tempfile::tempdir().unwrap();
        open_up(dir.path());
        assert_eq!(prepare(dir.path()).unwrap(), None);
        assert_eq!(of(dir.path()), Access::Private);
    }

    #[test]
    fn a_folder_that_was_open_is_closed_once() {
        let (_dir, data) = open_folder();
        assert_eq!(prepare(&data).unwrap().as_deref(), Some(CLOSED));
        assert_eq!(of(&data), Access::Private);
        assert_eq!(names(&data), [HISTORY, "scripts"]);
        assert_eq!(fs::read(data.join("scripts/a.rhai")).unwrap(), b"a");
        #[cfg(windows)]
        for name in [HISTORY, "scripts", "scripts/a.rhai"] {
            assert_eq!(of(&data.join(name)), Access::Private, "{name}");
        }

        // Going through every file again would make each start slow.
        let script = data.join("scripts/a.rhai");
        open_up(&script);
        assert_eq!(prepare(&data).unwrap(), None);
        assert_eq!(of(&script), Access::Open);
    }

    // Handing the list down reaches only what has no rules of its own.
    #[cfg(windows)]
    #[test]
    fn a_file_with_its_own_rules_is_closed_too() {
        let (_dir, data) = open_folder();
        let script = data.join("scripts/a.rhai");
        let own = ["/inheritance:r", "/grant", "*S-1-1-0:F"];
        icacls(&script, &own);
        prepare(&data).unwrap();
        assert_eq!(of(&script), Access::Private);
    }

    #[test]
    fn a_folder_of_another_account_is_refused_and_left_alone() {
        let (_dir, data) = open_folder();
        if !give_away(&data) {
            return;
        }
        for elevated in [false, true] {
            let refused = prepare_as(&data, elevated).unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
            assert!(refused.to_string().contains("belongs to another account"));
        }
        assert_eq!(of(&data), Access::Foreign);
        assert_eq!(names(&data), [HISTORY, "scripts"]);
    }

    #[test]
    fn a_file_of_another_account_stops_every_start_until_it_is_gone() {
        let (_dir, data) = open_folder();
        let script = data.join("scripts/a.rhai");
        if !give_away(&script) {
            return;
        }
        for _ in 0..2 {
            let refused = prepare(&data).unwrap_err().to_string();
            assert!(refused.contains("a.rhai"), "{refused}");
            assert!(refused.contains("belongs to another account"), "{refused}");
            assert_eq!(of(&data), Access::Private);
        }
        fs::remove_file(script).unwrap();
        assert_eq!(prepare(&data).unwrap().as_deref(), Some(CLOSED));
        assert_eq!(prepare(&data).unwrap(), None);
        assert_eq!(names(&data), [HISTORY, "scripts"]);
    }

    #[test]
    fn a_start_that_ended_halfway_is_made_up_for() {
        let (_dir, data) = open_folder();
        prepare(&data).unwrap();
        fs::write(data.join(UNCHECKED), "").unwrap();
        open_up(&data.join("scripts"));
        assert_eq!(prepare(&data).unwrap().as_deref(), Some(CLOSED));
        #[cfg(windows)]
        assert_eq!(of(&data.join("scripts")), Access::Private);
        assert_eq!(names(&data), [HISTORY, "scripts"]);
    }

    // `HOARDLING_DATA` can name a folder that a family shares.
    #[test]
    fn a_shared_folder_with_other_files_is_refused_and_stays_shared() {
        let dir = tempfile::tempdir().unwrap();
        open_up(dir.path());
        fs::write(dir.path().join("holiday.jpg"), "sea").unwrap();
        let refused = prepare(dir.path()).unwrap_err().to_string();
        assert!(refused.contains("holds other files"), "{refused}");
        assert_eq!(of(dir.path()), Access::Open);
        assert_eq!(names(dir.path()), ["holiday.jpg"]);
    }

    #[test]
    fn a_link_to_the_folder_is_followed() {
        let (dir, data) = open_folder();
        let at = dir.path().join("link");
        link(&data, &at);
        assert_eq!(prepare(&at).unwrap().as_deref(), Some(CLOSED));
        assert_eq!(of(&data), Access::Private);
    }

    // The person may keep the scripts elsewhere, also in a folder that others use.
    #[test]
    fn a_link_in_the_folder_is_kept_and_not_followed() {
        let (dir, data) = open_folder();
        let other = dir.path().join("other");
        fs::create_dir(&other).unwrap();
        open_up(&other);
        fs::write(other.join("ours"), "x").unwrap();
        fs::write(other.join("theirs"), "x").unwrap();
        give_away(&other.join("theirs"));
        link(&other, &data.join("themes"));
        assert_eq!(prepare(&data).unwrap().as_deref(), Some(CLOSED));
        assert_eq!(of(&other), Access::Open);
        #[cfg(windows)]
        assert_eq!(of(&other.join("ours")), Access::Open);
        assert!(data.join("themes/theirs").exists());
    }

    #[test]
    fn an_open_folder_is_refused_as_administrator() {
        let (_dir, data) = open_folder();
        let refused = prepare_as(&data, true).unwrap_err().to_string();
        assert_eq!(refused, ELEVATED);
        assert_eq!(of(&data), Access::Open);
        assert_eq!(names(&data), [HISTORY, "scripts"]);
        prepare(&data).unwrap();
        assert_eq!(prepare_as(&data, true).unwrap(), None);
    }

    #[test]
    fn many_starts_at_once_all_go_well() {
        for _ in 0..20 {
            let (_dir, data) = open_folder();
            std::thread::scope(|scope| {
                let starts: Vec<_> = (0..8).map(|_| scope.spawn(|| prepare(&data))).collect();
                for start in starts {
                    start.join().unwrap().unwrap();
                }
            });
            assert_eq!(names(&data), [HISTORY, "scripts"]);
        }
    }

    #[test]
    fn a_file_in_its_place_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("data");
        fs::write(&file, "").unwrap();
        assert!(prepare(&file).is_err());
        assert!(prepare(&file.join("inner")).is_err());
    }

    #[test]
    fn every_way_in_closes_the_folder() {
        if lends_rights() {
            return;
        }
        let (_dir, data) = open_folder();
        drop(crate::instance::claim(&data).unwrap());
        assert_eq!(of(&data), Access::Private);
        let (_dir, data) = open_folder();
        crate::startup::check_writable(&data).unwrap();
        assert_eq!(of(&data), Access::Private);
    }

    // It is used all the same: a stick is what the portable copy is for.
    #[cfg(any(windows, target_os = "macos"))]
    fn check_used_with_a_word(dir: &Path) {
        use crate::settings::Settings;
        let data = dir.join("data");
        for _ in 0..2 {
            let told = prepare(&data).unwrap().unwrap();
            assert!(
                told.starts_with(OPEN) && told.contains("cannot keep files private"),
                "{told}"
            );
        }
        let mut loaded = Settings::load(&data);
        loaded.settings.max_clips = Some(5);
        loaded.save(&data).unwrap();
        assert_eq!(names(&data), ["settings.toml"]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_drive_that_ignores_owners_is_used_with_a_word() {
        check_used_with_a_word(&crate::peers::tests::Image::new("ExFAT", "off").path());
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "needs a drive with exFAT, and its path in HOARDLING_EXFAT"]
    fn a_drive_without_access_lists_is_used_with_a_word() {
        let drive = std::env::var("HOARDLING_EXFAT").unwrap();
        check_used_with_a_word(tempfile::tempdir_in(drive).unwrap().path());
    }

    /// Does `work` as the account in HOARDLING_OTHER, written as name:password.
    #[cfg(windows)]
    fn as_another<T>(work: impl FnOnce() -> T) -> T {
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Security::{
            ImpersonateLoggedOnUser, LOGON32_LOGON_INTERACTIVE, LOGON32_PROVIDER_DEFAULT,
            LogonUserW, RevertToSelf,
        };
        use windows::core::{HSTRING, w};
        let account = std::env::var("HOARDLING_OTHER").unwrap();
        let (name, password) = account.split_once(':').unwrap();
        let (name, password) = (HSTRING::from(name), HSTRING::from(password));
        let mut token = HANDLE::default();
        // SAFETY: the texts outlive the call, and the new token has no other owner.
        let _token = unsafe {
            let how = (LOGON32_LOGON_INTERACTIVE, LOGON32_PROVIDER_DEFAULT);
            LogonUserW(&name, w!("."), &password, how.0, how.1, &mut token).unwrap();
            OwnedHandle::from_raw_handle(token.0)
        };
        // SAFETY: the token is open.
        unsafe { ImpersonateLoggedOnUser(token) }.unwrap();
        let result = work();
        // SAFETY: takes nothing.
        unsafe { RevertToSelf() }.unwrap();
        result
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "needs a second account, as name:password in HOARDLING_OTHER"]
    fn another_account_is_kept_out() {
        let (dir, data) = open_folder();
        open_up(dir.path());
        let (history, script) = (data.join(HISTORY), data.join("scripts/a.rhai"));
        assert_eq!(as_another(|| fs::read(&history)).unwrap(), b"clips");
        assert_eq!(prepare(&data).unwrap().as_deref(), Some(CLOSED));
        let new = dir.path().join("new");
        prepare(&new).unwrap();
        fs::write(new.join(HISTORY), "clips").unwrap();
        let denied = as_another(|| {
            [
                fs::read(&history).map(drop),
                fs::write(&script, "theirs"),
                fs::write(data.join("scripts/b.rhai"), "theirs"),
                fs::read_dir(&data).map(drop),
                fs::remove_file(&history),
                fs::read(new.join(HISTORY)).map(drop),
                fs::write(new.join("settings.toml"), "theirs"),
            ]
        });
        for (n, result) in denied.into_iter().enumerate() {
            let kind = result.unwrap_err().kind();
            assert_eq!(kind, io::ErrorKind::PermissionDenied, "{n}");
        }

        // It was there first, and lets everyone in.
        let theirs = dir.path().join("theirs");
        as_another(|| {
            fs::create_dir(&theirs).unwrap();
            fs::write(theirs.join("settings.toml"), "scripts = true").unwrap();
        });
        let refused = prepare(&theirs).unwrap_err().to_string();
        assert!(refused.contains("belongs to another account"), "{refused}");

        // It put a script into ours.
        let (_dir, data) = open_folder();
        let script = data.join("scripts/theirs.rhai");
        as_another(|| fs::write(&script, "theirs")).unwrap();
        let refused = prepare(&data).unwrap_err().to_string();
        assert!(refused.contains("theirs.rhai"), "{refused}");
    }

    #[test]
    #[ignore = "measures, and makes 50,000 files"]
    fn how_long_a_start_takes() {
        use std::time::Instant;
        let (_dir, data) = open_folder();
        for n in 0..50_000 {
            fs::write(data.join(format!("scripts/{n}")), "x").unwrap();
        }
        let start = Instant::now();
        prepare(&data).unwrap();
        println!("closing a folder with 50,000 files: {:?}", start.elapsed());
        let start = Instant::now();
        for _ in 0..1000 {
            prepare(&data).unwrap();
        }
        println!("a start after that: {:?}", start.elapsed() / 1000);
        let usual = tempfile::tempdir().unwrap();
        let start = Instant::now();
        for _ in 0..1000 {
            prepare(usual.path()).unwrap();
        }
        println!("a start in the profile: {:?}", start.elapsed() / 1000);
        let start = Instant::now();
        for _ in 0..1000 {
            fs::create_dir_all(usual.path()).unwrap();
        }
        println!(
            "only creating the folder, as before: {:?}",
            start.elapsed() / 1000
        );
    }
}
