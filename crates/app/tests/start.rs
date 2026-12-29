//! The program itself.
#![cfg(unix)]

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};
#[cfg(target_os = "macos")]
use std::{
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

/// Everybody can read this folder, and it has this file in it.
fn open_folder(file: &str) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(file), "").unwrap();
    fs::set_permissions(dir.path(), Permissions::from_mode(0o755)).unwrap();
    dir
}

fn mode(dir: &Path) -> u32 {
    dir.metadata().unwrap().permissions().mode() & 0o777
}

fn hoardling(data: &Path, args: &[&str]) -> (Output, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_hoardling"))
        .args(args)
        .env("HOARDLING_DATA", data)
        // Without a screen a start that fails ends by itself.
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .unwrap();
    let said = String::from_utf8(output.stderr.clone()).unwrap();
    (output, said)
}

#[test]
fn a_folder_with_other_files_is_left_alone() {
    let dir = open_folder("holiday.jpg");
    let (output, said) = hoardling(dir.path(), &["hide"]);
    assert_eq!((output.status.code(), said.as_str()), (Some(0), ""));

    // Setup sends this one, and it has to work with any folder.
    let (output, said) = hoardling(dir.path(), &["quit"]);
    assert_eq!((output.status.code(), said.as_str()), (Some(0), ""));
    assert_eq!(mode(dir.path()), 0o755);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

// This one and the next would open a window on a Mac.
#[cfg(target_os = "linux")]
#[test]
fn only_a_start_closes_an_open_folder_and_tells_it_once() {
    let dir = open_folder("hoardling.db");
    for command in ["hide", "quit"] {
        let (output, said) = hoardling(dir.path(), &[command]);
        assert_eq!(output.status.code(), Some(0), "{command}");
        assert!(!said.contains("other accounts"), "{said}");
        assert_eq!(mode(dir.path()), 0o755);
    }
    let (_, said) = hoardling(dir.path(), &["--hidden"]);
    assert!(said.contains("open to other accounts"), "{said}");
    assert_eq!(mode(dir.path()), 0o700);
    let (_, said) = hoardling(dir.path(), &["--hidden"]);
    assert!(!said.contains("other accounts"), "{said}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_restarted_copy_uses_the_folder_it_was_given() {
    let dir = open_folder("holiday.jpg");
    let ours = dir.path().join("ours");
    let given = dir.path().to_str().unwrap();
    let (output, said) = hoardling(&ours, &["--elevated", given, "1"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(said.contains("holds other files"), "{said}");
    assert!(!ours.exists());
}

/// How many copies of the app with this identifier run, and how many windows they show.
#[cfg(target_os = "macos")]
const LOOK: &str = r#"
ObjC.import('AppKit');
ObjC.import('CoreGraphics');
function run([id]) {
    const apps = $.NSRunningApplication.runningApplicationsWithBundleIdentifier(id).js;
    const processes = apps.map((app) => app.processIdentifier);
    const all = $.CGWindowListCopyWindowInfo($.kCGWindowListOptionOnScreenOnly, $.kCGNullWindowID);
    const windows = ObjC.deepUnwrap(ObjC.castRefToObject(all));
    const ours = windows.filter((window) => processes.includes(window.kCGWindowOwnerPID));
    return `${processes.length} running, ${ours.length} windows`;
}
"#;

/// As the Finder, Spotlight and the Dock do it. The icon is hidden, so nothing on the screen leads to the
/// window.
#[cfg(target_os = "macos")]
#[test]
fn opening_the_app_again_shows_the_window_of_the_one_that_runs() {
    const ID: &str = "cc.tinywifi.hoardling.test";
    struct Quit<'a>(&'a Path);
    impl Drop for Quit<'_> {
        fn drop(&mut self) {
            hoardling(self.0, &["quit"]);
        }
    }

    let dir = tempfile::Builder::new()
        .prefix("hoardling")
        .tempdir()
        .unwrap();
    let app = dir.path().join("Hoardling.app");
    let programs = app.join("Contents/MacOS");
    fs::create_dir_all(&programs).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_hoardling"), programs.join("hoardling")).unwrap();
    let about = include_str!("../../../packaging/macos/Info.plist")
        .replace("cc.tinywifi.hoardling", ID)
        .replace("VERSION", "1.0");
    fs::write(app.join("Contents/Info.plist"), about).unwrap();
    // A second copy would have a folder of its own and show its window there, not the one of the first.
    let [data, other] = ["data", "other"].map(|name| dir.path().join(name));
    for folder in [&data, &other] {
        fs::create_dir(folder).unwrap();
        fs::set_permissions(folder, Permissions::from_mode(0o700)).unwrap();
        let settings = "tray_icon = false\ncommand_line = true\n";
        fs::write(folder.join("settings.toml"), settings).unwrap();
    }
    let open = |data: &Path| {
        let mut open = Command::new("open");
        open.arg("--env")
            .arg(format!("HOARDLING_DATA={}", data.display()))
            .arg(&app)
            .args(["--args", "--hidden"]);
        assert!(open.status().unwrap().success());
    };
    let look = || {
        let look = Command::new("osascript")
            .args(["-l", "JavaScript", "-e", LOOK, ID])
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&look.stdout).trim().to_string();
        assert!(look.status.success(), "{look:?}");
        said
    };
    let until = |what: &str, done: &dyn Fn() -> bool| {
        let end = Instant::now() + Duration::from_secs(30);
        while !done() {
            assert!(Instant::now() < end, "{what}: {}", look());
            thread::sleep(Duration::from_millis(100));
        }
    };

    let _quit = [Quit(&data), Quit(&other)];
    open(&data);
    until("it never started", &|| {
        hoardling(&data, &["list"]).0.status.success()
    });
    thread::sleep(Duration::from_secs(1));
    assert_eq!(look(), "1 running, 0 windows");
    open(&other);
    until("no window came", &|| look() == "1 running, 1 windows");
}
