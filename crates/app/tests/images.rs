//! The two commands for pictures, in the real window.

mod desk;

use desk::{App, HOTKEY, capture};
use hoardling::images::{SaveError, save};
use hoardling::settings::Settings;
use hoardling_core::{Capture, Format, Origin, Store};
use hoardling_sys::Error;
use std::cell::OnceCell;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Duration;

const BYTES: &[u8] = b"\x89PNG\r\n\x1a\n not a real one";
// 2026-12-25 14:30:05 UTC.
const AT: i64 = 1_798_209_005_250;
const SAVED: &str = "The picture was saved.";

fn picture() -> Capture {
    Capture {
        formats: vec![Format {
            name: "image/png".into(),
            data: BYTES.to_vec(),
        }],
        source_app: None,
        at: AT,
        origin: Origin::default(),
    }
}

/// The window is open, and the clip on top is a picture.
fn app_with(older: &[&str]) -> App {
    let mut store = Store::in_memory().unwrap();
    for text in older {
        store.add(&capture(text)).unwrap();
    }
    store.add(&picture()).unwrap();
    let app = App::with(store, Settings::default());
    app.view.on_event(HOTKEY);
    app.until("the clips", |app| app.lines().len() == older.len() + 1);
    app.select(0);
    app
}

fn app() -> App {
    app_with(&[])
}

fn notice(app: &App) -> String {
    app.window().get_notice().into()
}

fn until_told(app: &App, words: &str) {
    app.until(words, |app| notice(app).contains(words));
}

/// Saves the marked picture where `chosen` says, and gives the name that was proposed.
fn save_as(app: &App, chosen: Result<Option<PathBuf>, Error>) -> String {
    let (tx, rx) = mpsc::channel();
    app.view
        .save_picture(&app.view.marked(), move |_, name, then| {
            tx.send(name.to_string()).unwrap();
            chosen.map(|path| then(Ok(path)))
        });
    let name = OnceCell::new();
    app.until("the question", |_| {
        rx.try_recv().is_ok_and(|asked| name.set(asked).is_ok())
    });
    name.into_inner().unwrap()
}

#[test]
fn a_picture_is_saved_as_the_person_says() {
    let app = app();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.png");
    let name = save_as(&app, Ok(None));
    // The day depends on where the computer is.
    assert!(
        name.starts_with("2026-12-2") && name.ends_with(".png"),
        "{name}"
    );
    app.wait();
    assert_eq!(notice(&app), "");

    // The system has asked about this file.
    fs::write(&path, "old").unwrap();
    save_as(&app, Ok(Some(path.clone())));
    until_told(&app, SAVED);
    assert_eq!(fs::read(&path).unwrap(), BYTES);

    save_as(&app, Ok(Some(dir.path().join("gone").join("a.png"))));
    until_told(&app, "The picture was not saved");
    save_as(&app, Err(Error::Os("nobody was asked".into())));
    until_told(&app, "Nobody was asked.");
    save_as(&app, Ok(Some(path)));
    until_told(&app, SAVED);
}

#[test]
fn the_person_is_asked_for_one_file_at_a_time() {
    let app = app();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.png");
    let (tx, rx) = mpsc::channel();
    for _ in 0..2 {
        let tx = tx.clone();
        app.view
            .save_picture(&app.view.marked(), move |_, _, then| {
                tx.send(then).unwrap();
                Ok(())
            });
    }
    app.wait();
    let then = rx.try_recv().unwrap();
    assert!(rx.try_recv().is_err());
    // It is the picture that was marked, also when the clip has gone.
    assert!(app.view.run("delete", false));
    let chosen = path.clone();
    thread::spawn(move || then(Ok(Some(chosen))))
        .join()
        .unwrap();
    until_told(&app, SAVED);
    assert_eq!(fs::read(&path).unwrap(), BYTES);
}

/// A picture on a drive that takes until something is sent.
fn save_slowly(app: &App, path: PathBuf) -> Sender<()> {
    let (go_on, waits) = mpsc::channel::<()>();
    let ui = thread::current().id();
    app.view.write_picture(move || -> Result<(), SaveError> {
        assert_ne!(thread::current().id(), ui);
        let _ = waits.recv();
        save(&path, &picture().formats, true)
    });
    go_on
}

#[test]
fn a_slow_drive_does_not_hold_up_the_window() {
    let app = app();
    let dir = tempfile::tempdir().unwrap();
    let go_on = save_slowly(&app, dir.path().join("a.png"));
    app.copy("copied meanwhile");
    app.until("the copy", |app| app.lines().len() == 2);
    drop(go_on);
    until_told(&app, SAVED);
}

#[test]
fn the_end_of_the_session_waits_for_a_picture() {
    let app = app();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.png");
    let go_on = save_slowly(&app, path.clone());
    let later = thread::spawn(move || {
        thread::sleep(Duration::from_millis(300));
        drop(go_on);
    });
    app.view.finish();
    assert_eq!(fs::read(&path).unwrap(), BYTES);
    later.join().unwrap();
}
