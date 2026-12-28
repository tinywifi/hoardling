//! The three copy buffers with the real window, worker, store and thread of the clipboard, on a
//! clipboard in memory.

mod desk;

use desk::*;
use hoardling::notice_queue::Cause;
use hoardling::settings::{AppKeystrokes, CleanReplace, CommandHotkey, PatternRule, Settings};
use hoardling::view::View;
use hoardling::worker::Job;
use hoardling::{Commands, Frame, Screen, help, log};
use hoardling_core::{Capture, Format, Source, Store};
use hoardling_sys::fake::Fake;
use hoardling_sys::keystroke::Keystroke;
use hoardling_sys::{Blocked, Clipboard, Event};
use i_slint_backend_testing::mock_elapsed_time;
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, Global, Model};
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Duration;

const COPY: &str = if cfg!(target_os = "macos") {
    "Cmd+C"
} else {
    "Ctrl+C"
};
const PASTE: &str = if cfg!(target_os = "macos") {
    "Cmd+V"
} else {
    "Ctrl+V"
};
const COPIES: [&str; 3] = ["buffer-copy:1", "buffer-copy:2", "buffer-copy:3"];
const PASTES: [&str; 3] = ["buffer-paste:1", "buffer-paste:2", "buffer-paste:3"];

/// A hotkey for each of the six commands, from Ctrl+Alt+F1 to Ctrl+Alt+F6.
fn with(change: impl FnOnce(&mut Settings)) -> Settings {
    let commands = COPIES.iter().chain(&PASTES).zip(1..);
    let mut settings = Settings {
        command_hotkeys: commands
            .map(|(id, n)| CommandHotkey {
                command: id.to_string(),
                keys: format!("Ctrl+Alt+F{n}"),
            })
            .collect(),
        ..Settings::default()
    };
    change(&mut settings);
    settings
}

/// The person has copied this. The window has never been open.
fn begin(copied: &str, settings: Settings) -> App {
    begin_on(Store::in_memory().unwrap(), copied, settings)
}

fn begin_on(store: Store, copied: &str, settings: Settings) -> App {
    let app = App::with(store, settings);
    app.copy(copied);
    app.until("the copy", |app| {
        app.texts().iter().any(|text| text == copied)
    });
    app
}

/// `with` and a hotkey for one more command.
fn with_key_for(id: &str) -> Settings {
    with(|s| {
        s.command_hotkeys.push(CommandHotkey {
            command: id.into(),
            keys: "Ctrl+Alt+F7".into(),
        });
    })
}

fn text(formats: &[Format]) -> String {
    let text = formats.iter().find(|format| format.name == "text/plain");
    let text = text.map(|format| String::from_utf8(format.data.clone()).unwrap());
    text.unwrap_or_default()
}

/// A picture without any text.
fn picture() -> Capture {
    Capture {
        formats: vec![Format {
            name: "image/png".into(),
            data: "a picture".into(),
        }],
        ..capture("")
    }
}

/// The name stands in for the path too, which is what counts on macOS.
fn of(program: &str) -> Vec<Source> {
    vec![Source {
        path: Some(program.into()),
        ..source(program)
    }]
}

fn keys(name: &str) -> Vec<Keystroke> {
    vec![Keystroke::parse(name).unwrap()]
}

impl App {
    fn ask<T: Send + 'static>(&self, look: impl FnOnce(&mut Store) -> T + Send + 'static) -> T {
        let (tell, told) = mpsc::channel();
        self.view.send(Job::With(Box::new(move |store| {
            let _ = tell.send(look(store));
            Box::new(|_| {})
        })));
        told.recv_timeout(PATIENCE).unwrap()
    }

    /// The history, the newest first.
    fn texts(&self) -> Vec<String> {
        let rows = self.ask(|store| store.recent(100, None).unwrap());
        rows.into_iter().map(|row| row.preview).collect()
    }

    fn buffer(&self, slot: u8) -> String {
        text(&self.ask(move |store| store.buffer(slot).unwrap()))
    }

    fn holds(&self, slot: u8, text: &str) {
        self.until(text, |app| app.buffer(slot) == text);
    }

    /// What the app in front would paste now.
    fn clipboard(&self) -> String {
        let clipboard = hoardling_sys::Platform::clipboard(&self.fake);
        clipboard.text(1000).unwrap().unwrap_or_default()
    }

    fn selects(&self, text: &str) {
        self.fake.select(capture(text), of("notepad.exe"));
    }

    /// The program in front is this one. Without it the system could not say.
    fn is_in(&self, program: &str) {
        self.fake.set_app(hoardling_core::App {
            program: Some(program.into()),
            path: Some(program.into()),
        });
    }

    /// This program answers the keys for copying only now, and nobody tells us of it.
    fn answers_late(&self, program: &str, text: &str) {
        self.fake.copy(capture(text), of(program));
    }

    /// An ordinary copy in this program.
    fn copies(&self, program: &str, text: &str) {
        self.answers_late(program, text);
        self.view.on_event(Event::ClipboardChanged);
    }

    /// Something from Notepad is in buffer 1, and the person has had the time for the next keys.
    fn has_filled_one(&self) {
        self.is_in("notepad.exe");
        self.selects("chosen");
        self.hotkey("buffer-copy:1");
        self.holds(1, "chosen");
        self.until("the clipboard", |app| app.clipboard() == "before");
        thread::sleep(Duration::from_millis(400));
    }

    /// The hotkey of this command, pressed in another app.
    fn hotkey(&self, id: &str) {
        let hotkeys = self.view.settings().command_hotkeys;
        let hotkey = hotkeys.iter().find(|hotkey| hotkey.command == id).unwrap();
        let mut held = self.fake.hotkeys().into_iter();
        let (number, _) = held.find(|(_, keys)| *keys == hotkey.keys).expect(id);
        self.view.on_event(Event::Hotkey(number));
    }

    /// The same, until the keys have reached the app in front.
    fn sends(&self, id: &str) {
        let before = self.fake.sent().len();
        self.hotkey(id);
        self.until(id, |app| app.fake.sent().len() > before);
    }

    /// The system tells of what has changed on the clipboard.
    fn hears(&self) {
        self.view.on_event(Event::ClipboardChanged);
        self.wait();
    }

    /// The window says this once it is open.
    fn says(&self, words: &str) {
        self.wait();
        self.view.open();
        self.until(words, |app| app.window().get_notice().contains(words));
        self.view.close();
    }

    /// The history does nothing until the answer is dropped, as during an import.
    fn hold_history(&self) -> Sender<()> {
        let (held, wait) = mpsc::channel();
        self.view.send(Job::Read(Box::new(move |_| {
            let _ = wait.recv();
            Box::new(|_| {})
        })));
        held
    }

    /// The person copies the picture. Afterwards it is on top.
    fn copies_picture(&self) {
        let clips = self.texts().len();
        self.fake.copy(picture(), of("paint.exe"));
        self.view.on_event(Event::ClipboardChanged);
        self.until("the copy", |app| app.texts().len() == clips + 1);
    }

    /// Opens the window and marks the clip on top.
    fn opens(&self, clips: usize) {
        self.view.on_event(HOTKEY);
        self.until("the rows", |app| app.lines().len() == clips);
        self.window().set_selected(0);
        mock_elapsed_time(Duration::from_millis(501));
    }

    /// Enter with this key held, for a paste as a path.
    fn enters_with(&self, key: Key) {
        let window = self.window();
        self.hold(key);
        self.press(Key::Return);
        // `release` finds no window any more.
        let text = key.into();
        window
            .window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    }

    /// The clip on top is the picture, and this is the path that its app gets.
    fn pastes_path(&self, clips: usize, key: Key) -> String {
        let before = self.fake.sent().len();
        self.opens(clips);
        self.enters_with(key);
        self.until("the path", |app| app.fake.sent().len() > before);
        text(&self.fake.sent()[before].clipboard)
    }

    /// The files that were made of pictures.
    fn files(&self) -> Vec<PathBuf> {
        let folder = fs::read_dir(self.dir.path().join("pasted"));
        let files = folder.into_iter().flatten();
        files.map(|file| file.unwrap().path()).collect()
    }

    /// Enter on the command in the command list, and then on a buffer.
    fn chooses(&self, id: &str, downs: usize) {
        let lang = self.view.lang();
        let name = lang.label(help::entry(id).unwrap());
        self.view.on_event(HOTKEY);
        self.until("the rows", |app| !app.window().get_loading());
        self.type_text(&format!(">{name}"));
        self.until(id, |app| {
            let marked = Commands::get(&app.window()).get_marked_id();
            app.view.shown() == Screen::Commands && marked == id
        });
        mock_elapsed_time(Duration::from_millis(501));
        self.press(Key::Return);
        self.until("the question", |app| {
            Frame::get(&app.window())
                .get_hint()
                .contains("which buffer?")
        });
        let labels = Commands::get(&self.window()).get_rows();
        let labels: Vec<String> = labels.iter().map(|row| row.label.into()).collect();
        assert_eq!(labels, ["Buffer 1", "Buffer 2", "Buffer 3"]);
        mock_elapsed_time(Duration::from_millis(501));
        for _ in 0..downs {
            self.press(Key::DownArrow);
        }
        self.press(Key::Return);
    }
}

#[test]
fn a_hotkey_fills_a_buffer_and_another_one_pastes_it() {
    let app = begin("before", with(|_| {}));
    app.selects("chosen");
    app.hotkey("buffer-copy:2");
    app.holds(2, "chosen");
    assert_eq!(app.fake.sent()[0].keys, keys(COPY));
    // The clipboard is as it was, with every format.
    assert_eq!(app.fake.written(), capture("before").formats);
    app.hears();
    assert_eq!(app.texts(), ["before"]);
    assert_eq!([app.buffer(1), app.buffer(3)], ["", ""]);

    app.sends("buffer-paste:2");
    let paste = &app.fake.sent()[1];
    assert_eq!(paste.keys, keys(PASTE));
    assert_eq!(paste.clipboard, capture("chosen").formats);
    app.hears();
    // It stays there, and it is not recorded again.
    assert_eq!(app.clipboard(), "chosen");
    assert_eq!(app.texts(), ["before"]);
    assert!(!app.view.is_open());

    // The next copy of the person is an ordinary one.
    app.copy("after");
    app.until("the copy", |app| app.texts() == ["after", "before"]);
    assert_eq!(app.buffer(2), "chosen");
}

#[test]
fn a_key_in_the_window_works_in_the_app_behind_it() {
    let settings = with(|s| {
        s.keys.bind("buffer-copy:3", Some("F8")).unwrap();
        s.keys.bind("buffer-paste:3", Some("F9")).unwrap();
    });
    let app = begin("before", settings);
    app.selects("chosen");
    app.view.on_event(HOTKEY);
    app.until("the rows", |app| app.lines() == ["before"]);
    app.press(Key::F8);
    app.holds(3, "chosen");
    assert_eq!(app.clipboard(), "before");
    app.wait();
    assert!(!app.view.is_open());
    app.view.on_event(HOTKEY);
    app.until("the rows", |app| app.lines() == ["before"]);
    assert_eq!(app.window().get_notice(), "");
    app.press(Key::F9);
    app.until("the paste", |app| app.fake.sent().len() == 2);
    assert_eq!(text(&app.fake.sent()[1].clipboard), "chosen");
}

#[test]
fn the_command_list_asks_for_the_buffer() {
    let app = begin("before", Settings::default());
    app.selects("chosen");
    app.chooses("buffer-copy", 1);
    app.holds(2, "chosen");
    assert_eq!(app.clipboard(), "before");
    app.wait();
    app.chooses("buffer-paste", 1);
    app.until("the paste", |app| app.fake.sent().len() == 2);
    assert_eq!(text(&app.fake.sent()[1].clipboard), "chosen");
}

#[test]
fn buffers_have_no_keys_until_the_person_gives_them_some() {
    let settings = Settings::default();
    assert_eq!(settings.command_hotkeys, []);
    for id in COPIES.iter().chain(&PASTES) {
        assert_eq!(settings.keys.chord(id), "", "{id}");
    }
    let app = App::new();
    assert_eq!(app.fake.hotkeys().len(), 1);
}

#[test]
fn an_empty_buffer_says_so_and_leaves_the_clipboard_alone() {
    let app = begin("before", with(|_| {}));
    app.hotkey("buffer-paste:1");
    app.says("Buffer 1 is empty. Use Copy to buffer 1 first.");
    assert!(app.fake.sent().is_empty());
    assert_eq!(app.clipboard(), "before");
}

#[test]
fn buffers_outlive_clearing_the_history_and_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let app = begin_on(Store::open(&path).unwrap().store, "before", with(|_| {}));
    app.selects("chosen");
    app.hotkey("buffer-copy:1");
    app.holds(1, "chosen");
    app.view.open();
    assert!(app.view.run("clear-history", false));
    app.until("no clips", |app| app.texts().is_empty());
    app.view.finish();

    let app = App::with(Store::open(&path).unwrap().store, with(|_| {}));
    app.sends("buffer-paste:1");
    assert_eq!(text(&app.fake.sent()[0].clipboard), "chosen");
}

#[test]
fn a_private_copy_goes_into_no_buffer() {
    let app = begin("before", with(|_| {}));
    app.selects("first");
    app.hotkey("buffer-copy:1");
    app.holds(1, "first");
    // Right after it the mark could be about the copy before, which the same program has made.
    thread::sleep(Duration::from_millis(600));
    let source = vec![source("notepad.exe")];
    app.fake.select_private(capture("hunter2"), source);
    app.sends("buffer-copy:1");
    app.says("This copy is private or your rules leave it out.");
    assert_eq!(app.buffer(1), "first");
    assert_eq!(app.clipboard(), "before");
    app.hears();
    assert_eq!(app.texts(), ["before"]);
}

#[test]
fn an_app_that_is_left_out_fills_no_buffer() {
    let settings = with(|s| s.skip_apps = vec!["Vault".into()]);
    let app = begin("before", settings);
    app.fake.select(capture("hunter2"), vec![source("Vault")]);
    app.sends("buffer-copy:1");
    app.says("This copy is private or your rules leave it out.");
    assert_eq!(app.buffer(1), "");
    assert_eq!(app.clipboard(), "before");
    app.hears();
    assert_eq!(app.texts(), ["before"]);
}

/// The cleaned text only comes half a second after the copy, or later.
#[test]
fn a_copy_that_was_put_back_is_still_replaced_by_its_cleaned_text() {
    let settings = with(|s| {
        s.clean_line_ends = true;
        s.clean_clipboard = true;
    });
    let app = begin("before", settings);
    app.is_in("notepad.exe");
    app.selects("chosen");
    app.copies("notepad.exe", "a word  ");
    app.hotkey("buffer-copy:1");
    app.holds(1, "chosen");
    app.until("the cleaned text", |app| app.clipboard() == "a word");
    app.hears();
    assert_eq!(app.texts(), ["a word", "before"]);
}

/// It could not give the original back.
#[test]
fn a_buffer_holds_what_was_copied_and_not_what_a_rule_would_make_of_it() {
    let settings = with(|s| {
        s.clean_replace = vec![CleanReplace {
            pattern: "x".into(),
            replace: "y".into(),
            ..CleanReplace::default()
        }];
    });
    let app = begin("before", settings);
    app.selects("a box");
    app.hotkey("buffer-copy:1");
    app.holds(1, "a box");
}

/// Nothing can be told apart then, so not even the keys are sent.
#[test]
fn rules_that_cannot_be_used_let_nothing_into_a_buffer() {
    let settings = with(|s| {
        s.skip_patterns = vec![PatternRule {
            pattern: "(".into(),
            app: None,
        }];
    });
    let app = App::with(Store::in_memory().unwrap(), settings);
    app.selects("chosen");
    app.hotkey("buffer-copy:1");
    app.wait();
    // That one stands before every other.
    app.view.end_notice(Cause::BrokenRule);
    app.says("Not copied: your rules cannot be used right now");
    assert!(app.fake.sent().is_empty());
    assert_eq!(app.buffer(1), "");
}

#[test]
fn buffers_work_in_a_pause_and_nothing_from_it_is_recorded_afterwards() {
    let app = App::with(Store::in_memory().unwrap(), with(|_| {}));
    app.view.pause(true);
    app.copy("in the pause");
    app.selects("chosen");
    app.hotkey("buffer-copy:1");
    app.holds(1, "chosen");
    assert_eq!(app.clipboard(), "in the pause");
    app.sends("buffer-paste:1");
    assert_eq!(text(&app.fake.sent()[1].clipboard), "chosen");
    app.selects("another");
    app.hotkey("buffer-copy:2");
    app.holds(2, "another");
    app.resume();
    app.hears();
    assert!(app.texts().is_empty());
    app.copy("after");
    app.until("the copy", |app| app.texts() == ["after"]);
}

#[test]
fn only_a_paste_from_a_buffer_runs_scripts() {
    let dir = tempfile::tempdir().unwrap();
    let scripts = dir.path().join("scripts");
    fs::create_dir(&scripts).unwrap();
    let louder = "// use: copy\nclip.text += \"!\";\n";
    fs::write(scripts.join("louder.rhai"), louder).unwrap();
    let sign = "// use: paste\nclip.text += \" -m\";\n";
    fs::write(scripts.join("sign.rhai"), sign).unwrap();
    say_yes(dir.path());
    let mut loaded = Settings::load(dir.path());
    loaded.settings = with(|s| s.scripts = true);
    let app = App::in_dir(dir, Fake::default(), Store::in_memory().unwrap(), loaded);
    app.selects("chosen");
    app.hotkey("buffer-copy:1");
    app.holds(1, "chosen");
    app.sends("buffer-paste:1");
    assert_eq!(text(&app.fake.sent()[1].clipboard), "chosen -m");
    assert_eq!(app.buffer(1), "chosen");

    let wrong = "// use: paste\nclip.text = clip.text.no_such();\n";
    let file = app.dir.path().join("scripts/sign.rhai");
    fs::write(file, wrong).unwrap();
    say_yes(app.dir.path());
    app.hotkey("buffer-paste:1");
    app.says("Script “sign” failed at line 2");
}

#[test]
fn hotkeys_for_buffers_are_off_where_hotkeys_are_off() {
    let settings = with(|s| s.hotkeys_off_in = vec!["mstsc.exe".into()]);
    let app = App::with(Store::in_memory().unwrap(), settings);
    let in_front = |program: &str| {
        app.view.on_app_in_front(hoardling_core::App {
            program: Some(program.into()),
            path: None,
        });
        app.fake.hotkeys().len()
    };
    assert_eq!(in_front("mstsc.exe"), 0);
    assert_eq!(in_front("notepad.exe"), 7);
}

#[test]
fn a_window_of_an_administrator_is_refused_as_for_a_paste() {
    let app = begin("before", with(|_| {}));
    app.selects("chosen");
    app.hotkey("buffer-copy:1");
    app.holds(1, "chosen");
    app.selects("another");
    app.fake.block(Blocked::ElevatedTarget);
    app.hotkey("buffer-copy:1");
    app.says("That window runs as administrator, so Hoardling cannot send keys to it.");
    assert_eq!(app.buffer(1), "chosen");
    assert_eq!(app.clipboard(), "before");
    app.hotkey("buffer-paste:1");
    app.says("Copied, but that window runs as administrator");
    assert_eq!(app.clipboard(), "chosen");
    assert_eq!(app.fake.sent().len(), 1);
}

#[test]
fn nothing_selected_is_told_and_changes_nothing() {
    let app = begin("before", with(|_| {}));
    app.sends("buffer-copy:1");
    app.says("Nothing was copied. Select something and try again.");
    assert_eq!(app.buffer(1), "");
    assert_eq!(app.clipboard(), "before");
    // It was not even written again.
    assert!(!app.fake.calls().contains(&"write"));
    app.hears();
    assert_eq!(app.texts(), ["before"]);
}

#[test]
fn a_late_answer_goes_into_the_buffer_even_in_a_pause() {
    for is_paused in [false, true] {
        let app = begin("before", with(|_| {}));
        app.view.pause(is_paused);
        app.is_in("notepad.exe");
        app.sends("buffer-copy:1");
        app.answers_late("notepad.exe", "chosen");
        app.holds(1, "chosen");
        assert_eq!(app.clipboard(), "before");
        app.says("The app answered late or copied again.");
        app.hears();
        assert_eq!(app.texts(), ["before"], "{is_paused}");
    }
}

#[test]
fn a_copy_from_another_app_after_the_keys_is_an_ordinary_one() {
    let app = begin("before", with(|_| {}));
    app.is_in("notepad.exe");
    app.sends("buffer-copy:1");
    app.answers_late("mail.exe", "a letter");
    app.view.on_event(Event::ClipboardChanged);
    app.until("the copy", |app| app.texts() == ["a letter", "before"]);
    assert_eq!(app.clipboard(), "a letter");
    assert_eq!(app.buffer(1), "");
}

#[test]
fn a_clipboard_that_could_not_be_put_back_is_not_risked() {
    let app = begin("before", with(|_| {}));
    app.selects("chosen");
    app.fake.refuse("keep");
    app.hotkey("buffer-copy:1");
    app.says("could not be put back exactly, so nothing was copied");
    app.fake.refuse_nothing();
    // The same for what a password manager has put there.
    let vault = vec![source("Vault")];
    app.fake.copy_private(capture("hunter2"), vault);
    app.hotkey("buffer-copy:1");
    app.wait();
    assert!(app.fake.sent().is_empty());
    assert_eq!(app.clipboard(), "hunter2");
    assert_eq!(app.buffer(1), "");
}

#[test]
fn a_clipboard_that_does_not_come_back_is_told_and_comes_with_the_next_key() {
    let app = begin("before", with(|_| {}));
    app.selects("chosen");
    // As often as it is tried.
    app.fake.keep_busy(10);
    app.hotkey("buffer-copy:1");
    app.holds(1, "chosen");
    app.says("Your clipboard could not be put back yet. Hoardling still has it.");
    assert_eq!(app.clipboard(), "chosen");
    app.hears();
    assert_eq!(app.texts(), ["before"]);
    app.selects("another");
    app.hotkey("buffer-copy:2");
    app.holds(2, "another");
    assert_eq!(app.clipboard(), "before");
}

#[test]
fn the_end_of_the_program_gives_the_clipboard_back() {
    for tries in [10, 1000] {
        let app = begin("before", with(|_| {}));
        app.selects("chosen");
        app.fake.keep_busy(tries);
        app.hotkey("buffer-copy:1");
        app.holds(1, "chosen");
        assert_eq!(app.clipboard(), "chosen");
        log::keep_in(app.dir.path());
        app.view.finish();
        let is_back = tries == 10;
        assert_eq!(app.clipboard() == "before", is_back);
        let lines = log::recent().join("\n");
        let lost = "Your clipboard could not be put back before Hoardling closed.";
        assert_eq!(lines.contains(lost), !is_back, "{lines}");
        assert!(!lines.contains("chosen"));
    }
}

#[test]
fn an_answer_at_the_end_of_the_program_still_goes_into_its_buffer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let app = begin_on(Store::open(&path).unwrap().store, "before", with(|_| {}));
    app.is_in("notepad.exe");
    app.sends("buffer-copy:1");
    app.answers_late("notepad.exe", "chosen");
    app.view.finish();
    assert_eq!(app.clipboard(), "before");
    let store = Store::open(&path).unwrap().store;
    assert_eq!(text(&store.buffer(1).unwrap()), "chosen");
    assert_eq!(store.recent(10, None).unwrap().len(), 1);
}

#[test]
fn a_history_that_does_not_answer_gets_nothing_later() {
    let app = begin("before", with(|_| {}));
    app.selects("chosen");
    let held = app.hold_history();
    app.sends("buffer-copy:1");
    // Longer than the thread of the clipboard waits for it.
    thread::sleep(Duration::from_millis(2600));
    assert_eq!(app.clipboard(), "before");
    app.says("The buffer could not be saved, so it was not changed.");
    drop(held);
    app.catch_up();
    assert_eq!(app.buffer(1), "");
}

#[test]
fn another_history_has_its_own_buffers() {
    let app = begin("before", with(|_| {}));
    app.is_in("notepad.exe");
    app.sends("buffer-copy:1");
    let is_open = Arc::new(AtomicBool::default());
    let tell = is_open.clone();
    app.view.send(Job::Reopen(Box::new(|_| {
        let store = Store::in_memory().unwrap();
        let done = move |_: &Rc<View>| tell.store(true, Ordering::SeqCst);
        (store.into(), Box::new(done))
    })));
    app.until("the other history", |_| is_open.load(Ordering::SeqCst));
    // The answer to keys that were for a buffer of the history before.
    app.answers_late("notepad.exe", "a letter");
    app.view.on_event(Event::ClipboardChanged);
    app.until("the copy", |app| app.texts() == ["a letter"]);
    assert_eq!(app.buffer(1), "");
    app.hotkey("buffer-paste:1");
    app.says("Buffer 1 is empty.");
}

#[test]
fn the_time_until_the_clipboard_is_emptied_goes_on() {
    let app = begin("before", with(|s| s.clear_clipboard_after = Some(1)));
    app.wait();
    app.selects("chosen");
    app.hotkey("buffer-copy:1");
    app.holds(1, "chosen");
    app.hears();
    assert_eq!(app.clipboard(), "before");
    let second = Duration::from_secs(1);
    thread::sleep(second);
    mock_elapsed_time(second);
    app.wait();
    assert_eq!(app.clipboard(), "");
    assert_eq!(app.buffer(1), "chosen");
}

#[test]
fn the_keys_for_copying_are_those_of_the_app() {
    let settings = with(|s| {
        s.app_keystrokes = vec![AppKeystrokes {
            app: "oldterm.exe".into(),
            copy: vec!["Ctrl+Insert".into()],
            paste: Vec::new(),
        }];
    });
    let app = begin("before", settings);
    app.is_in("oldterm.exe");
    app.fake
        .select(capture("chosen"), vec![source("oldterm.exe")]);
    app.sends("buffer-copy:1");
    assert_eq!(app.fake.sent()[0].keys, keys("Ctrl+Insert"));
}

/// Ctrl+C would stop what runs in it.
#[test]
fn an_app_without_known_keys_for_copying_gets_none() {
    let app = begin("before", with(|_| {}));
    app.is_in("MobaXterm.exe");
    app.hotkey("buffer-copy:1");
    app.says("Not copied: no keys for copying are known for this app.");
    assert!(app.fake.sent().is_empty());
}

#[test]
fn keys_that_are_still_held_down_are_told() {
    let app = begin("before", with(|_| {}));
    app.selects("chosen");
    app.fake.hold_modifiers(true);
    app.hotkey("buffer-copy:1");
    app.says("Not copied: the keys were still held down.");
    assert!(app.fake.sent().is_empty());
    assert_eq!(app.buffer(1), "");
}

/// A template takes what the person has copied, as if there had been no buffer.
#[test]
fn a_template_gets_the_text_that_was_put_back() {
    let mut store = Store::in_memory().unwrap();
    store.add(&capture("<{=clipboard}>")).unwrap();
    let id = store.recent(1, None).unwrap()[0].id;
    store.set_template(id, true).unwrap();
    let app = begin_on(store, "before", with(|_| {}));
    app.selects("chosen");
    app.hotkey("buffer-copy:1");
    app.holds(1, "chosen");
    app.view.on_event(HOTKEY);
    app.until("the rows", |app| app.lines().len() == 2);
    mock_elapsed_time(Duration::from_millis(501));
    app.select(1);
    app.press(Key::Return);
    app.until("the paste", |app| app.fake.sent().len() == 2);
    assert_eq!(text(&app.fake.sent()[1].clipboard), "<before>");
}

/// It is no second answer of the app.
#[test]
fn a_copy_right_after_a_buffer_copy_is_an_ordinary_one() {
    for (text, texts) in [
        ("chosen", ["chosen", "before"]),
        ("next", ["next", "before"]),
    ] {
        let app = begin("before", with(|_| {}));
        app.has_filled_one();
        app.copies("notepad.exe", text);
        app.wait();
        assert_eq!(
            (app.clipboard(), app.buffer(1)),
            (text.into(), "chosen".into())
        );
        assert_eq!(app.texts(), texts);
    }
}

#[test]
fn a_copy_that_is_not_to_be_saved_is_not_in_a_buffer_either() {
    let app = begin("before", with(|_| {}));
    app.view.pause(true);
    app.has_filled_one();
    app.copies("notepad.exe", "hunter2");
    app.wait();
    assert_eq!(
        (app.clipboard(), app.buffer(1)),
        ("hunter2".into(), "chosen".into())
    );

    let app = begin("before", with_key_for("skip-next"));
    app.has_filled_one();
    app.hotkey("skip-next");
    app.copies("notepad.exe", "hunter2");
    app.wait();
    assert_eq!(
        (app.clipboard(), app.buffer(1)),
        ("hunter2".into(), "chosen".into())
    );
    assert_eq!(app.texts(), ["before"]);
}

#[test]
fn a_late_answer_with_rules_that_cannot_be_used_goes_into_no_buffer() {
    let app = begin("before", with(|_| {}));
    app.is_in("notepad.exe");
    app.sends("buffer-copy:1");
    let mut settings = app.view.settings();
    settings.skip_patterns = vec![PatternRule {
        pattern: "(".into(),
        app: None,
    }];
    app.view.change_settings(settings);
    app.answers_late("notepad.exe", "hunter2");
    app.hears();
    // A Mac looks for the answer only now and then.
    app.until("the clipboard", |app| app.clipboard() == "before");
    assert_eq!(app.buffer(1), "");
}

/// As apps do that show pages with WebView2.
#[test]
fn an_app_that_copies_through_another_program_fills_a_buffer() {
    for (is_theirs, buffer, clipboard) in [(true, "chosen", "before"), (false, "", "chosen")] {
        let app = begin("before", with(|_| {}));
        app.is_in("olk.exe");
        if is_theirs {
            app.fake.copies_through("msedgewebview2.exe");
        }
        app.fake.select(capture("chosen"), of("msedgewebview2.exe"));
        app.sends("buffer-copy:1");
        app.hears();
        // The keys are sent first, and what they bring is dealt with after that.
        if is_theirs {
            app.holds(1, buffer);
            app.until("the clipboard", |app| app.clipboard() == clipboard);
        } else {
            app.says("Something else changed the clipboard");
        }
        assert_eq!(
            (app.buffer(1), app.clipboard()),
            (buffer.into(), clipboard.into())
        );
    }
}

/// Without a selection Ctrl+C would stop what runs in them.
#[test]
fn the_terminals_of_windows_get_other_keys_for_copying() {
    for terminal in [
        "WindowsTerminal.exe",
        "cmd.exe",
        "powershell.exe",
        "pwsh.exe",
        "bash.exe",
    ] {
        let app = begin("before", with(|_| {}));
        app.is_in(terminal);
        app.sends("buffer-copy:1");
        assert_eq!(app.fake.sent()[0].keys, keys("Ctrl+Insert"), "{terminal}");
    }
}

#[test]
fn a_template_gets_what_came_back_later() {
    let mut store = Store::in_memory().unwrap();
    store.add(&capture("<{=clipboard}>")).unwrap();
    let id = store.recent(1, None).unwrap()[0].id;
    store.set_template(id, true).unwrap();
    let app = begin_on(store, "before", with(|_| {}));
    app.selects("chosen");
    app.fake.keep_busy(10);
    app.hotkey("buffer-copy:1");
    app.holds(1, "chosen");
    app.wait();
    assert_eq!(app.clipboard(), "chosen");
    // That one is empty, but every key for a buffer gives the clipboard back.
    app.hotkey("buffer-paste:3");
    app.until("the clipboard", |app| app.clipboard() == "before");
    app.wait();
    app.view.on_event(HOTKEY);
    app.until("the rows", |app| app.lines().len() == 2);
    mock_elapsed_time(Duration::from_millis(501));
    app.select(1);
    app.press(Key::Return);
    app.until("the paste", |app| app.fake.sent().len() == 2);
    assert_eq!(text(&app.fake.sent()[1].clipboard), "<before>");
}

/// As during an import, which can take long.
#[test]
fn copies_while_a_buffer_waits_for_the_history_are_all_saved() {
    let app = begin("before", with(|_| {}));
    app.selects("chosen");
    let held = app.hold_history();
    app.sends("buffer-copy:1");
    app.until("the clipboard", |app| app.clipboard() == "before");
    for text in ["one", "two"] {
        app.copies("mail.exe", text);
        thread::sleep(Duration::from_millis(300));
    }
    drop(held);
    app.wait();
    assert_eq!(app.texts(), ["two", "one", "before"]);
}

#[test]
fn what_could_not_be_replaced_yet_is_not_saved_while_a_buffer_waits() {
    let app = begin("before", with(|_| {}));
    app.selects("chosen");
    app.fake.keep_busy(10);
    let held = app.hold_history();
    app.sends("buffer-copy:1");
    // Longer than it is tried, and not as long as the history is waited for.
    thread::sleep(Duration::from_millis(1200));
    drop(held);
    app.holds(1, "chosen");
    assert_eq!(app.clipboard(), "chosen");
    app.hears();
    assert_eq!(app.texts(), ["before"]);
}

#[test]
fn a_command_for_no_buffer_sends_no_keys() {
    let app = begin("before", with_key_for("buffer-copy:4"));
    app.selects("chosen");
    app.hotkey("buffer-copy:4");
    app.says("There is no such buffer. Use buffer 1, 2 or 3.");
    assert!(app.fake.sent().is_empty());
    assert_eq!(app.clipboard(), "before");
}

#[test]
fn a_german_window_speaks_german_about_buffers() {
    let app = begin("before", with(|s| s.language = "de".into()));
    app.hotkey("buffer-paste:3");
    app.says("Puffer 3 ist leer.");
}

#[test]
fn the_end_or_a_pause_at_any_moment_leaves_the_clipboard_as_it_was() {
    for ends in [true, false] {
        for after in (0..=450).step_by(50) {
            let app = begin("before", with(|_| {}));
            app.selects("chosen");
            app.hotkey("buffer-copy:1");
            thread::sleep(Duration::from_millis(after));
            if ends {
                app.view.finish();
            } else {
                app.view.pause(true);
                app.wait();
                app.wait();
                app.resume();
                app.hears();
                assert_eq!(app.texts(), ["before"], "{after}");
            }
            assert_eq!(app.clipboard(), "before", "{ends} {after}");
        }
    }
}

#[test]
fn a_copy_from_another_app_at_any_moment_stays_and_is_saved() {
    for after in (0..=450).step_by(50) {
        let app = begin("before", with(|_| {}));
        app.is_in("notepad.exe");
        app.selects("chosen");
        let number = app.fake.number();
        app.hotkey("buffer-copy:1");
        // Before that, the answer of Notepad would take the place of the letter by itself.
        app.until("the answer", |app| app.fake.number() > number);
        thread::sleep(Duration::from_millis(after));
        app.copies("mail.exe", "a letter");
        app.wait();
        app.wait();
        assert_eq!(app.clipboard(), "a letter", "{after}");
        assert_eq!(app.texts(), ["a letter", "before"], "{after}");
    }
}

#[test]
fn a_late_answer_during_a_paste_leaves_the_clip_on_the_clipboard() {
    let app = begin("before", with(|s| s.paste_delay = 400));
    app.is_in("notepad.exe");
    app.sends("buffer-copy:1");
    app.view.on_event(HOTKEY);
    app.until("the rows", |app| app.lines() == ["before"]);
    mock_elapsed_time(Duration::from_millis(501));
    let number = app.fake.number();
    app.press(Key::Return);
    // An answer right at the write ends the paste, as any other copy does.
    app.until("the clip", |app| app.fake.number() > number);
    thread::sleep(Duration::from_millis(50));
    app.answers_late("notepad.exe", "chosen");
    app.until("the paste", |app| app.fake.sent().len() == 2);
    assert_eq!(text(&app.fake.sent()[1].clipboard), "before");
    app.wait();
    assert_eq!(app.clipboard(), "before");
}

#[test]
fn a_picture_comes_out_of_a_buffer_as_itself_and_out_of_the_list_as_a_path_too() {
    let app = begin("before", with(|_| {}));
    app.is_in("notepad.exe");
    app.fake.select(picture(), of("notepad.exe"));
    app.hotkey("buffer-copy:1");
    app.until("the buffer", |app| {
        app.ask(|store| store.buffer(1).unwrap()) == picture().formats
    });
    app.copies_picture();
    app.sends("buffer-paste:1");
    assert_eq!(app.fake.sent()[1].clipboard, picture().formats);
    assert!(app.files().is_empty());

    // On macOS Slint says Control for Cmd.
    for key in [Key::Shift, Key::Control] {
        let path = app.pastes_path(2, key);
        assert_eq!(app.files(), [PathBuf::from(&path)]);
        assert_eq!(fs::read(path).unwrap(), b"a picture");
    }
    app.sends("buffer-paste:1");
    assert_eq!(app.fake.sent()[4].clipboard, picture().formats);
}

#[test]
fn the_file_of_a_picture_follows_its_clip_and_not_the_buffers() {
    let app = begin("before", with(|_| {}));
    app.is_in("notepad.exe");
    app.fake.select(picture(), of("notepad.exe"));
    for slot in 1..=2 {
        app.hotkey(&format!("buffer-copy:{slot}"));
        app.until("the buffer", |app| {
            app.ask(move |store| store.buffer(slot).unwrap()) == picture().formats
        });
    }
    app.copies_picture();
    app.ask(|store| {
        let id = store.recent(1, None).unwrap()[0].id;
        store.set_keep(&[id], true).unwrap();
    });
    let path = app.pastes_path(2, Key::Shift);
    app.selects("chosen");
    app.hotkey("buffer-copy:1");
    app.holds(1, "chosen");
    app.wait();
    assert_eq!(app.files(), [PathBuf::from(&path)]);

    // The buffer still has the picture, and the clip is kept.
    app.view.open();
    assert!(app.view.run("clear-history", false));
    app.until("the kept clip alone", |app| app.texts().len() == 1);
    assert!(app.files().is_empty());
    app.view.close();
    let sent = app.fake.sent().len();
    app.sends("buffer-paste:2");
    assert_eq!(app.fake.sent()[sent].clipboard, picture().formats);
    assert!(app.files().is_empty());
    let path = app.pastes_path(1, Key::Shift);
    assert_eq!(fs::read(path).unwrap(), b"a picture");
}

/// The history is busy, as during an import, until it is too late for the second answer.
#[test]
fn a_late_answer_during_a_paste_as_a_path_goes_into_its_buffer() {
    for private in [false, true] {
        let app = begin("before", with(|_| {}));
        app.copies_picture();
        app.is_in("notepad.exe");
        if private {
            app.fake
                .select_private(capture("secret"), of("notepad.exe"));
        }
        app.sends("buffer-copy:1");
        app.opens(2);
        let held = app.hold_history();
        app.enters_with(Key::Shift);
        app.answers_late("notepad.exe", "chosen");
        thread::sleep(Duration::from_millis(1200));
        drop(held);
        app.wait();
        assert_eq!(app.buffer(1), "chosen", "{private} {:?}", app.texts());
        app.until("the path", |app| app.fake.sent().len() == 2);
        let [path] = &app.files()[..] else {
            panic!("{private}: no file");
        };
        let path = path.to_str().unwrap();
        assert_eq!(text(&app.fake.sent()[1].clipboard), path, "{private}");
        app.hears();
        assert_eq!(app.clipboard(), path, "{private}");
        assert_eq!(app.texts().len(), 2, "{private}");
    }
}
