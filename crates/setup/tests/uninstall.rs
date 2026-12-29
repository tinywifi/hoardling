//! The last step of uninstalling, with the real program.

use std::fs;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

#[test]
fn the_copy_waits_for_the_uninstaller_and_removes_its_folder() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("Hoardling");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("uninstall.exe"), "not a real program").unwrap();
    let mut copy = Command::new(env!("CARGO_BIN_EXE_hoardling-setup"))
        .arg("finish_uninstall")
        .arg(&folder)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    // Its input is open as long as the uninstaller runs.
    thread::sleep(Duration::from_secs(1));
    assert!(copy.try_wait().unwrap().is_none());
    assert!(folder.join("uninstall.exe").exists());
    drop(copy.stdin.take());
    assert!(copy.wait().unwrap().success());
    assert!(!folder.exists());
}
