//! The command line against the running app.

mod desk;

use desk::{App, HOTKEY, alone, capture};
use hoardling::cli::Command;
use hoardling::cli_output::{report, split_note};
use hoardling::settings::{PatternRule, Settings};
use hoardling::worker::Job;
use hoardling_core::{ClipId, Store};
use hoardling_sys::{Blocked, Platform};
use std::thread;
use std::time::Duration;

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

/// Holds up the thread of the history.
fn keep_busy(app: &App, time: Duration) {
    app.view.send(Job::Read(Box::new(move |_| {
        thread::sleep(time);
        Box::new(|_| {})
    })));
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
    let one = id(&app, 1);
    assert_eq!(app.answer(Command::Copy(one)), Ok(Vec::new()));
    assert_eq!(written(&app), b"one");
    // Also the clipboard's own event makes no second clip.
    app.view.on_event(hoardling_sys::Event::ClipboardChanged);
    app.wait();
    assert_eq!(words(&app, Command::List), ["two", "one"]);
    let none = app.answer(Command::Copy(ClipId(999)));
    assert_eq!(none, Err("there is no clip 999".into()));
    // The person works in the window, and a command does not take it away.
    assert!(app.view.is_open());
}

#[test]
fn paste_pastes_that_clip() {
    let app = App::open_on_old(&["one", "two"]);
    let one = id(&app, 1);
    app.view.close();
    assert_eq!(app.answer(Command::Paste(one)), Ok(Vec::new()));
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
        .send(Job::Reopen(alone(|| (None, Box::new(|_| {})))));
    app.wait();
    for command in [
        Command::List,
        Command::Search("secret".into()),
        Command::Print(ClipId(1)),
        Command::Copy(ClipId(1)),
        Command::Paste(ClipId(1)),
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

#[test]
fn a_list_in_a_pipe_steers_no_terminal() {
    let app = App::open_with(&["safe\u{1b}[2J\u{1b}]52;c;ZXZpbA==\u{7}\u{202e}x"]);
    for command in [Command::List, Command::Search("safe".into())] {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        report(app.answer(command), false, &mut out, &mut err);
        let out = String::from_utf8(out).unwrap();
        let steers = ['\u{1b}', '\u{7}', '\u{202e}'];
        assert!(out.contains("safe") && !out.contains(steers), "{out:?}");
    }
}

#[test]
fn a_list_or_search_that_is_not_complete_says_so() {
    let mut store = Store::in_memory().unwrap();
    for n in 0..101 {
        store.add(&capture(&format!("apple {n}"))).unwrap();
    }
    store.set_search_budget(Duration::ZERO);
    let app = App::with(store, Settings::default());
    let note = |command: Command| {
        let (answer, note) = split_note(&command, app.answer(command.clone()));
        let lines = String::from_utf8(answer.unwrap()).unwrap();
        assert!(!lines.contains('\0') && lines.lines().count() <= 100);
        note.unwrap_or_default()
    };
    assert!(note(Command::List).contains("only the newest 100"));
    // Two letters are looked for clip by clip, within the time.
    assert!(note(Command::Search("ap".into())).contains("may be missing"));
}

#[test]
fn a_paste_goes_where_the_person_was_at_the_command() {
    let app = App::open_on_old(&["one", "two"]);
    let one = id(&app, 1);
    app.view.close();
    let first = app.fake.target();
    keep_busy(&app, Duration::from_secs(1));
    let answer = app.obey(Command::Paste(one));
    app.wait();
    app.fake.put_in_front(Some(2));
    app.until("an answer", |_| answer.is_finished());
    assert!(answer.join().unwrap().is_err());
    app.wait();
    let mut sent = app.fake.sent().into_iter();
    assert!(sent.all(|sent| Some(&sent.to) == first.as_ref()));
}

#[test]
fn nothing_is_pasted_after_the_command_line_heard_no() {
    let app = App::open_on_old(&["one", "two"]);
    let one = id(&app, 1);
    app.view.close();
    let reads = app.fake.reads();
    let held = app.fake.hold_reads();
    app.copy("slow");
    app.until("the slow copy", |app| app.fake.reads() > reads);
    keep_busy(&app, Duration::from_millis(4500));
    assert!(app.answer(Command::Paste(one)).is_err());
    drop(held);
    app.wait();
    assert!(!app.fake.calls().contains(&"paste"));
}

#[test]
fn nothing_is_added_after_the_command_line_heard_no() {
    let app = App::open_on_old(&["one"]);
    keep_busy(&app, Duration::from_millis(5500));
    assert!(app.answer(Command::Add("late".into())).is_err());
    assert_eq!(words(&app, Command::List), ["one"]);
}

#[test]
fn a_template_is_left_to_the_window() {
    let mut store = Store::in_memory().unwrap();
    store.add(&capture("Dear {name}")).unwrap();
    store.set_template(ClipId(1), true).unwrap();
    let app = App::with(store, Settings::default());
    for command in [Command::Copy(ClipId(1)), Command::Paste(ClipId(1))] {
        let why = app.answer(command).unwrap_err();
        assert!(why.contains("template"), "{why}");
    }
    app.wait();
    assert!(app.fake.written().is_empty());
}

#[test]
fn a_paste_that_failed_is_no_success() {
    let app = App::open_on_old(&["one"]);
    let one = id(&app, 0);
    app.view.close();
    app.fake.block(Blocked::NoTarget);
    assert!(app.answer(Command::Paste(one)).is_err());
}
