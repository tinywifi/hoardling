//! The command line against the running app.

mod desk;

use desk::{App, HOTKEY, capture};
use hoardling::cli::Command;
use hoardling::settings::{PatternRule, Settings};
use hoardling::worker::Job;
use hoardling_core::{ClipId, Store};

fn text(app: &App, command: Command) -> String {
    String::from_utf8(app.answer(command).unwrap()).unwrap()
}

/// The words of each line of `list` or `search`.
fn words(app: &App, command: Command) -> Vec<String> {
    let lines = text(app, command);
    lines
        .lines()
        .map(|line| line.rsplit('\t').next().unwrap().into())
        .collect()
}

fn id(app: &App, n: usize) -> ClipId {
    let lines = text(app, Command::List);
    let line = lines.lines().nth(n).unwrap();
    ClipId(line.split('\t').next().unwrap().parse().unwrap())
}

fn written(app: &App) -> Vec<u8> {
    let written = app.fake.written().into_iter();
    let mut plain = written.filter(|format| format.name == "text/plain");
    plain.next().map_or(Vec::new(), |format| format.data)
}

#[test]
fn same_result_as_in_the_window() {
    let app = App::open_with(&["one", "two", "three"]);
    assert_eq!(words(&app, Command::List), app.lines());
    assert_eq!(words(&app, Command::Search("tw".into())), ["two"]);
}

#[test]
fn print_gives_the_text_and_an_unknown_id_is_an_error() {
    let app = App::open_with(&["one\u{1b}[31m", "two"]);
    let first = id(&app, 1);
    assert_eq!(text(&app, Command::Print(first)), "one\u{1b}[31m");
    let unknown = app.answer(Command::Print(ClipId(999)));
    assert_eq!(unknown, Err("there is no clip 999".into()));
}

#[test]
fn copy_puts_that_clip_on_the_clipboard_and_leaves_the_order() {
    let app = App::open_with(&["one", "two"]);
    assert_eq!(app.answer(Command::Copy(2)), Ok(Vec::new()));
    assert_eq!(written(&app), b"one");
    // Also the clipboard's own event makes no second clip.
    app.view.on_event(hoardling_sys::Event::ClipboardChanged);
    app.wait();
    assert_eq!(words(&app, Command::List), ["two", "one"]);
    let none = app.answer(Command::Copy(3));
    assert_eq!(none, Err("there is no clip number 3".into()));
}

#[test]
fn paste_pastes_that_clip() {
    let app = App::open_on_old(&["one", "two"]);
    app.view.close();
    assert_eq!(app.answer(Command::Paste(2)), Ok(Vec::new()));
    app.until("the paste", |app| app.fake.calls().contains(&"paste"));
    assert_eq!(written(&app), b"one");
}

#[test]
fn add_keeps_the_text_unless_a_rule_leaves_it_out() {
    let settings = Settings {
        skip_patterns: vec![PatternRule {
            pattern: "hunter".into(),
            app: None,
        }],
        ..Settings::default()
    };
    let app = App::with(Store::in_memory().unwrap(), settings);
    app.view.on_event(HOTKEY);
    assert_eq!(app.answer(Command::Add("plain".into())), Ok(Vec::new()));
    app.until("the new clip is listed", |app| app.lines() == ["plain"]);
    let refused = app.answer(Command::Add("hunter2".into())).unwrap_err();
    assert!(!refused.contains("hunter2"), "{refused}");
    assert_eq!(words(&app, Command::List), ["plain"]);
}

#[test]
fn hidden_text_stays_hidden() {
    let settings = Settings {
        hide_text: true,
        ..Settings::default()
    };
    let app = App::with(Store::in_memory().unwrap(), settings);
    let secret = "correct horse battery staple and some more words";
    assert_eq!(app.answer(Command::Add(secret.into())), Ok(Vec::new()));
    for command in [Command::List, Command::Search("horse".into())] {
        let listed = text(&app, command);
        assert!(!listed.contains("staple"), "{listed}");
    }
    let first = id(&app, 0);
    assert!(app.answer(Command::Print(first)).is_err());
}

#[test]
fn a_paused_history_takes_no_text() {
    let app = App::open_with(&["one"]);
    app.view.pause(true);
    assert!(app.answer(Command::Add("two".into())).is_err());
    assert_eq!(words(&app, Command::List), ["one"]);
}

#[test]
fn a_closed_history_gives_and_takes_nothing() {
    let mut store = Store::in_memory().unwrap();
    store.add(&capture("secret")).unwrap();
    let app = App::with(store, Settings::default());
    app.view
        .send(Job::Reopen(Box::new(|| (None, Box::new(|_| {})))));
    app.wait();
    for command in [
        Command::List,
        Command::Search("secret".into()),
        Command::Print(ClipId(1)),
        Command::Copy(1),
        Command::Paste(1),
        Command::Add("more".into()),
    ] {
        let name = format!("{command:?}");
        assert_eq!(
            app.answer(command),
            Err("The history is not open".into()),
            "{name}"
        );
    }
    assert!(app.fake.written().is_empty());
}
