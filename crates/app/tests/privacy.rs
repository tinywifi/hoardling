//! What keeps a copy out of the history, takes it from there again or hides it.

mod desk;

use desk::{App, HOTKEY, PATIENCE, capture};
use hoardling::settings::Settings;
use hoardling::worker::Job;
use hoardling_core::{ClipId, Store};
use hoardling_sys::Blocked;
use slint::platform::Key;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use tempfile::TempDir;

/// The window on a history in a file with these clips, the last one on top.
fn app_on_file(texts: &[&str], settings: Settings) -> (App, TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let mut store = Store::open(&path).unwrap().store;
    for text in texts {
        store.add(&capture(text)).unwrap();
    }
    let app = App::with(store, settings);
    show(&app);
    app.until("the rows", |app| app.lines().len() == texts.len());
    (app, dir, path)
}

/// Then a paste changes nothing in the history by itself.
fn in_place() -> Settings {
    Settings {
        paste_moves_up: false,
        ..Settings::default()
    }
}

fn show(app: &App) {
    if !app.view.is_open() {
        app.view.on_event(HOTKEY);
    }
    app.until("the list", |app| !app.window().get_loading());
}

fn notice(app: &App) -> String {
    app.window().get_notice().into()
}

/// Runs a command that says something in the window.
fn run(app: &App, id: &str) -> String {
    app.window().set_notice("".into());
    assert!(app.view.run(id, false), "{id}");
    app.until("a sentence", |app| !notice(app).is_empty());
    notice(app)
}

/// What the worker finds in the store.
fn ask<T: Send + 'static>(app: &App, look: impl FnOnce(&mut Store) -> T + Send + 'static) -> T {
    let (tell, told) = mpsc::channel();
    app.view.send(Job::With(Box::new(move |store| {
        let _ = tell.send(look(store));
        Box::new(|_| {})
    })));
    told.recv_timeout(PATIENCE).unwrap()
}

fn texts(app: &App) -> Vec<String> {
    let rows = ask(app, |store| store.recent(100, None).unwrap());
    rows.into_iter().map(|row| row.preview).collect()
}

fn first_id(app: &App) -> ClipId {
    ask(app, |store| store.recent(1, None).unwrap()[0].id)
}

fn pastes(app: &App) -> usize {
    let calls = app.fake.calls();
    calls.iter().filter(|call| **call == "paste").count()
}

fn paste(app: &App) {
    let before = pastes(app);
    app.press(Key::Return);
    app.until("the paste", |app| pastes(app) > before);
}

fn is_in(folder: &Path, text: &str) -> bool {
    let files = fs::read_dir(folder).unwrap();
    files.flatten().any(|file| {
        let data = fs::read(file.path()).unwrap_or_default();
        data.windows(text.len()).any(|part| part == text.as_bytes())
    })
}

#[test]
fn wiped_clip_is_not_in_the_file() {
    let (app, dir, _) = app_on_file(&["another clip", "correct horse"], Settings::default());
    let said = run(&app, "wipe-after-paste");
    assert_eq!(
        said,
        "The clip goes from the history for good once Hoardling has pasted it."
    );
    assert!(is_in(dir.path(), "correct horse"));
    paste(&app);
    app.until("the wipe", |app| texts(app) == ["another clip"]);
    app.until("an empty place", |_| !is_in(dir.path(), "correct horse"));
    // The person pastes it, and so it stays there.
    assert!(!app.fake.written().is_empty());
    // Nothing brings it back.
    assert!(ask(&app, |store| store.undo_delete().unwrap()).is_none());
}

#[test]
fn the_mark_is_taken_off_by_the_same_command() {
    let (app, ..) = app_on_file(&["one"], Settings::default());
    run(&app, "wipe-after-paste");
    let said = run(&app, "wipe-after-paste");
    assert_eq!(said, "The clip stays in the history after a paste.");
    paste(&app);
    app.wait();
    assert_eq!(texts(&app), ["one"]);
}

#[test]
fn only_copied_clip_is_not_wiped_yet() {
    let (app, ..) = app_on_file(&["one"], Settings::default());
    run(&app, "wipe-after-paste");
    app.fake.block(Blocked::NoTarget);
    app.press(Key::Return);
    app.until("the window is back", |app| app.view.is_open());
    let said = notice(&app);
    let stays = "yourself. The clip stays in the history until Hoardling has pasted it.";
    assert!(said.ends_with(stays), "{said}");
    app.wait();
    assert_eq!(texts(&app), ["one"]);
}

#[test]
fn a_kept_clip_is_wiped_too() {
    let (app, ..) = app_on_file(&["one"], Settings::default());
    let id = first_id(&app);
    ask(&app, move |store| store.set_keep(&[id], true).unwrap());
    run(&app, "wipe-after-paste");
    paste(&app);
    app.until("the wipe", |app| texts(app).is_empty());
}

/// Something happens to the marked clip after it was read for the paste and before it is pasted.
fn during_a_paste(happens: impl FnOnce(&mut Store, ClipId) + Send + 'static) -> App {
    let (app, ..) = app_on_file(&["one"], Settings::default());
    let id = first_id(&app);
    run(&app, "wipe-after-paste");
    let held = app.fake.hold_reads();
    app.copy("slow");
    app.press(Key::Return);
    app.until("the slow copy", |app| app.fake.reads() == 1);
    ask(&app, move |store| happens(store, id));
    drop(held);
    app.until("the paste", |app| pastes(app) == 1);
    app.wait();
    app
}

#[test]
fn a_clip_that_was_changed_since_is_not_wiped() {
    let app = during_a_paste(|store, id| {
        store.set_text(id, "one and more").unwrap();
    });
    assert!(texts(&app).contains(&"one and more".into()));
    let app = during_a_paste(|store, id| store.set_wipe_after_paste(&[id], false).unwrap());
    assert!(texts(&app).contains(&"one".into()));
}

#[test]
fn a_clip_that_was_deleted_since_can_be_brought_back() {
    let app = during_a_paste(|store, id| {
        store.delete(&[id]).unwrap();
    });
    assert_eq!(texts(&app), ["slow"]);
    assert!(ask(&app, |store| store.undo_delete().unwrap()).is_some());
    assert!(texts(&app).contains(&"one".into()));
}

#[test]
fn a_wipe_waits_for_another_program_and_spares_a_newer_copy() {
    let (app, _dir, path) = app_on_file(&["one"], in_place());
    run(&app, "wipe-after-paste");
    let old = first_id(&app);
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    paste(&app);
    app.wait();
    app.copy("one");
    app.wait();
    other.execute_batch("COMMIT").unwrap();
    drop(other);
    app.until("the newer copy", |app| {
        texts(app) == ["one"] && first_id(app) != old
    });
    let marked = ask(&app, |store| {
        let id = store.recent(1, None).unwrap()[0].id;
        store.details(id).unwrap().unwrap().wipe_after_paste
    });
    assert!(!marked);
}

#[test]
fn a_clip_pasted_right_before_the_end_is_wiped() {
    let (app, _dir, path) = app_on_file(&["one"], in_place());
    run(&app, "wipe-after-paste");
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    paste(&app);
    let freed = thread::spawn(move || {
        thread::sleep(Duration::from_millis(500));
        other.execute_batch("COMMIT").unwrap();
    });
    app.view.finish();
    freed.join().unwrap();
    let store = Store::open(&path).unwrap().store;
    assert!(store.recent(1, None).unwrap().is_empty());
}
