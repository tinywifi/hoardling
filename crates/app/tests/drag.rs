//! Clips that are dragged out of the window, and what is dropped on it, on a system that only notes both.

mod clip_screens;
mod desk;

use desk::*;
use hoardling::settings::{ClickDoes, Look, PatternRule, Settings, Theme};
use hoardling::worker::Job;
use hoardling::{Clips, Screen};
use hoardling_core::{Capture, ClipId, Format, GroupId, Store};
use hoardling_sys::Event;
use hoardling_sys::drag::{Dropped, Ended, Load, Over};
use i_slint_backend_testing::{AccessibleRole, ElementQuery, mock_elapsed_time};
use slint::language::KeyboardModifiers;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, Global, LogicalPosition, Model};
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

const LINE_END: &str = if cfg!(windows) { "\r\n" } else { "\n" };
const LET_GO: &str = "Let go to add this to the history.";
const ADDED: &str = "Added to the history.";
const TAKEN: Ended = Ended::Taken { instead: false };

fn with(change: impl FnOnce(&mut Settings)) -> Settings {
    let mut settings = Settings::default();
    change(&mut settings);
    settings
}

/// The runners of GitHub are.
fn is_elevated() -> bool {
    #[cfg(windows)]
    return hoardling_sys::windows::elevate::is_elevated();
    #[cfg(not(windows))]
    false
}

fn looking(look: Look) -> Settings {
    with(|settings| settings.look = look)
}

/// The window is open on these clips, the last one on top and marked.
fn open(settings: Settings, texts: &[&str]) -> App {
    let app = App::with(Store::in_memory().unwrap(), settings);
    app.view.on_event(HOTKEY);
    app.until("the first rows", |app| !app.window().get_loading());
    for text in texts {
        app.copy_these(vec![format("text/plain", text)]);
    }
    app
}

fn text_of(formats: &[Format]) -> String {
    let text = formats.iter().find(|format| format.name == "text/plain");
    String::from_utf8(text.expect("a text").data.clone()).unwrap()
}

fn files(addresses: &str) -> Format {
    format("text/uri-list", addresses)
}

fn dropped(formats: Vec<Format>) -> Over {
    Over::Dropped(Dropped {
        formats,
        private: false,
        from: None,
    })
}

impl App {
    fn send(&self, event: WindowEvent) {
        self.window().window().dispatch_event(event);
        settle();
    }

    fn copy_these(&self, formats: Vec<Format>) {
        let clips = self.lines().len();
        let copied = Capture {
            formats,
            ..capture("")
        };
        self.fake.copy(copied, vec![source("notepad.exe")]);
        self.view.on_event(Event::ClipboardChanged);
        self.until("the copy", |app| app.lines().len() == clips + 1);
        self.window().set_selected(0);
        // Clicks count again.
        mock_elapsed_time(Duration::from_millis(501));
    }

    /// A place on this row.
    fn on_row(&self, row: usize) -> LogicalPosition {
        let window = self.window();
        let rows = ElementQuery::from_root(&window).match_accessible_role(AccessibleRole::ListItem);
        let mut rows = rows.find_all().into_iter();
        let row = rows.find(|found| found.accessible_item_index() == Some(row));
        let row = row.expect("a row");
        let (at, size) = (row.absolute_position(), row.size());
        LogicalPosition::new(at.x + 60.0, at.y + size.height / 2.0)
    }

    fn press_on(&self, position: LogicalPosition, button: PointerEventButton) {
        self.send(WindowEvent::PointerMoved { position });
        self.send(WindowEvent::PointerPressed { position, button });
    }

    fn move_to(&self, position: LogicalPosition) {
        self.send(WindowEvent::PointerMoved { position });
    }

    fn let_go_at(&self, position: LogicalPosition) {
        let button = PointerEventButton::Left;
        self.send(WindowEvent::PointerReleased { position, button });
    }

    /// Presses on this row and moves on, with the button down.
    fn pull(&self, row: usize) -> LogicalPosition {
        let at = self.on_row(row);
        self.press_on(at, PointerEventButton::Left);
        let to = LogicalPosition::new(at.x + 12.0, at.y);
        self.move_to(to);
        to
    }

    /// What the drag of this row offers. It goes on after that.
    fn drag_row(&self, row: usize) -> Load {
        self.pull(row);
        let load = RefCell::new(None);
        self.until("the drag", |app| {
            let mut load = load.borrow_mut();
            *load = load.take().or_else(|| app.fake.dragged());
            load.is_some()
        });
        load.take().unwrap()
    }

    /// The button is down on this row and has moved, and nothing comes of it.
    fn drags_nothing(&self, row: usize) {
        let to = self.pull(row);
        self.wait();
        assert!(!self.fake.calls().contains(&"drag"));
        if self.view.is_open() {
            self.let_go_at(to);
        }
    }

    fn pick(&self, rows: &[i32]) {
        let mut held = KeyboardModifiers::default();
        for row in rows {
            Clips::get(&self.window()).invoke_pick(*row, held);
            held.control = true;
        }
    }

    fn picked(&self) -> usize {
        Clips::get(&self.window()).get_picked().row_count()
    }

    fn says(&self, words: &str) {
        self.until(words, |app| {
            let window = app.view.window();
            window.is_some_and(|window| window.get_notice().contains(words))
        });
    }

    fn change<T: Send + 'static>(&self, work: impl FnOnce(&mut Store) -> T + Send + 'static) -> T {
        let (tell, told) = mpsc::channel();
        self.view.send(Job::With(Box::new(move |store| {
            tell.send(work(store)).unwrap();
            Box::new(|_| {})
        })));
        let done = told.recv_timeout(PATIENCE).unwrap();
        self.catch_up();
        done
    }

    /// The formats of all clips, the newest first.
    fn stored(&self) -> Vec<Vec<Format>> {
        self.change(|store| {
            let rows = store.recent(100, None).unwrap();
            let formats = rows.iter().map(|row| store.formats(row.id).unwrap());
            formats.collect()
        })
    }

    fn id_of(&self, row: usize) -> ClipId {
        let id = self.window().get_rows().row_data(row).unwrap().id;
        ClipId(id.parse().unwrap())
    }

    fn picture_files(&self) -> Vec<PathBuf> {
        let folder = fs::read_dir(self.dir.path().join("pasted"));
        let files = folder
            .into_iter()
            .flatten()
            .map(|file| file.unwrap().path());
        files.collect()
    }

    fn hold_history(&self) -> Sender<()> {
        let (held, wait) = mpsc::channel();
        self.view.send(Job::Read(Box::new(move |_| {
            let _ = wait.recv();
            Box::new(|_| {})
        })));
        held
    }

    /// Another program drags something over the window. It hears of that from a moment after its opening.
    fn drag_over(&self, what: Over) {
        mock_elapsed_time(Duration::from_millis(60));
        self.fake.drag_over(what);
        settle();
    }
}

#[test]
fn a_press_that_moves_becomes_a_drag_in_every_look() {
    for look in Look::ALL {
        let app = open(looking(look), &["one", "two", "three"]);
        let at = app.on_row(1);
        app.press_on(at, PointerEventButton::Left);
        app.move_to(LogicalPosition::new(at.x + 3.0, at.y + 2.0));
        app.wait();
        assert!(!app.fake.calls().contains(&"drag"), "{look:?}");
        assert!(Clips::get(&app.window()).get_held(), "{look:?}");
        app.let_go_at(at);
        assert_eq!(app.selected_line(), "two", "{look:?}");
        app.select(0);
        mock_elapsed_time(Duration::from_millis(501));

        let load = app.drag_row(1);
        assert_eq!(load.formats, [format("text/plain", "two")], "{look:?}");
        assert_eq!(load.instead, load.formats, "{look:?}");
        assert_eq!(load.file_name.as_deref(), Some("two"), "{look:?}");
        // The system has the button now, and the rows move again.
        assert!(!Clips::get(&app.window()).get_held(), "{look:?}");
        assert_eq!(app.selected_line(), "three", "{look:?}");
        app.copy("four");
        app.until("the copy", |app| app.lines().len() == 4);

        for how in [Ended::Here, Ended::Nowhere] {
            app.fake.end_drag(how);
            app.wait();
            assert_eq!(app.lines(), ["four", "three", "two", "one"], "{look:?}");
            app.drag_row(1);
        }
        // The next press is one as before.
        app.fake.end_drag(Ended::Nowhere);
        let at = app.on_row(3);
        app.press_on(at, PointerEventButton::Left);
        app.let_go_at(at);
        assert_eq!(app.selected_line(), "one", "{look:?}");
    }
}

#[test]
fn only_the_left_button_drags() {
    let app = open(Settings::default(), &["one", "two"]);
    for button in [PointerEventButton::Middle, PointerEventButton::Right] {
        let at = app.on_row(1);
        app.press_on(at, button);
        let position = LogicalPosition::new(at.x + 30.0, at.y);
        app.move_to(position);
        app.send(WindowEvent::PointerReleased { position, button });
        app.wait();
        assert!(!app.fake.calls().contains(&"drag"), "{button:?}");
    }
}

#[test]
fn a_drag_is_no_click_when_the_button_comes_up_before_it_began() {
    let app = open(with(|s| s.click_does = ClickDoes::Paste), &["one", "two"]);
    let held = app.hold_history();
    let to = app.pull(1);
    app.let_go_at(to);
    drop(held);
    app.wait();
    assert!(!app.fake.calls().contains(&"drag"));
    assert!(app.fake.sent().is_empty());
    assert_eq!(app.window().get_notice(), "");
    assert_eq!(app.selected_line(), "two");

    // The clips of the press before are not for this one.
    let held = app.hold_history();
    let to = app.pull(1);
    app.let_go_at(to);
    app.pull(0);
    drop(held);
    app.until("the drag", |app| app.fake.calls().contains(&"drag"));
    assert_eq!(text_of(&app.fake.dragged().unwrap().formats), "two");
    assert_eq!(app.lines(), ["two", "one"]);
}

#[test]
fn a_press_that_moves_where_nothing_can_be_dragged_is_still_a_click() {
    let app = open(with(|s| s.stay_open = true), &["one", "two"]);
    let held = app.hold_history();
    app.press(Key::Return);
    let to = app.pull(1);
    app.let_go_at(to);
    assert_eq!(app.selected_line(), "one", "a paste is under way");
    drop(held);
    app.until("the paste", |app| !app.fake.sent().is_empty());
    app.wait();
    assert!(!app.fake.calls().contains(&"drag"));
}

#[test]
fn one_of_the_picked_clips_takes_all_and_another_one_only_itself() {
    let app = open(Settings::default(), &["one", "two", "three"]);
    app.pick(&[2, 0]);
    let load = app.drag_row(0);
    assert_eq!(text_of(&load.formats), format!("one{LINE_END}three"));
    assert_eq!(text_of(&load.instead), format!("one{LINE_END}three"));
    assert_eq!(load.file_name.as_deref(), Some("one"));
    app.fake.end_drag(Ended::Nowhere);
    assert_eq!(app.picked(), 2);

    assert_eq!(text_of(&app.drag_row(1).formats), "two");
    app.fake.end_drag(Ended::Nowhere);
    assert_eq!(app.picked(), 2);
}

#[test]
fn a_file_gives_its_path_with_shift_and_so_does_the_file_of_a_picture() {
    let app = open(Settings::default(), &[]);
    app.copy_these(vec![files("file:///home/a%20b.txt")]);
    let load = app.drag_row(0);
    assert_eq!(load.formats, [files("file:///home/a%20b.txt")]);
    assert_eq!(load.instead, [format("text/plain", "/home/a b.txt")]);
    assert_eq!(load.file_name, None);
    app.fake.end_drag(Ended::Nowhere);

    app.copy_these(vec![format("image/png", "a picture")]);
    let load = app.drag_row(0);
    let [file] = &app.picture_files()[..] else {
        panic!("one file");
    };
    assert_eq!(fs::read(file).unwrap(), b"a picture");
    assert_eq!(load.formats[0], format("image/png", "a picture"));
    let address = String::from_utf8(load.formats[1].data.clone()).unwrap();
    assert_eq!(load.formats[1].name, "text/uri-list");
    assert!(address.starts_with("file://") && address.ends_with(".png"));
    assert_eq!(text_of(&load.instead), file.to_str().unwrap());
    assert_eq!(load.instead.len(), 1);
}

#[test]
fn the_file_of_a_picture_stays_only_if_somebody_took_it() {
    let app = open(with(|s| s.stay_open = true), &["one"]);
    app.copy_these(vec![format("image/png", "a picture")]);
    for how in [Ended::Here, Ended::Nowhere] {
        app.drag_row(0);
        assert_eq!(app.picture_files().len(), 1);
        app.fake.end_drag(how);
        app.until("the file is gone", |app| app.picture_files().is_empty());
    }

    // The button comes up while its clip is on the way.
    let held = app.hold_history();
    let to = app.pull(0);
    app.let_go_at(to);
    drop(held);
    app.wait();
    assert_eq!(app.picture_files(), [] as [PathBuf; 0]);

    app.fake.refuse("drag");
    let calls = app.fake.calls().len();
    let to = app.pull(0);
    app.until("the refusal", |app| app.fake.calls().len() > calls);
    app.until("the file is gone", |app| app.picture_files().is_empty());
    app.let_go_at(to);
    app.says("Not dragged: ");
    app.fake.refuse_nothing();

    app.drag_row(0);
    app.fake.end_drag(TAKEN);
    app.wait();
    assert_eq!(app.picture_files().len(), 1);
    // What a program has got does not go with the next drag.
    app.drag_row(0);
    app.fake.end_drag(Ended::Nowhere);
    app.wait();
    assert_eq!(app.picture_files().len(), 1);
}

#[test]
fn the_file_of_a_picture_goes_if_the_history_answers_too_late() {
    let app = open(with(|s| s.stay_open = true), &["one"]);
    app.copy_these(vec![format("image/png", "a picture")]);
    let first = app.hold_history();
    let to = app.pull(0);
    // The clip has been asked for by then, and the file comes behind this.
    std::thread::sleep(Duration::from_millis(300));
    let second = app.hold_history();
    drop(first);
    // Nobody waits longer than two seconds.
    std::thread::sleep(Duration::from_millis(2500));
    drop(second);
    app.wait();
    app.let_go_at(to);
    app.says("it took too long");
    assert!(!app.fake.calls().contains(&"drag"));
    assert_eq!(app.picture_files(), [] as [PathBuf; 0]);
}

#[test]
fn the_file_of_a_picture_goes_if_the_program_ends_in_its_drag() {
    let app = open(Settings::default(), &[]);
    app.copy_these(vec![format("image/png", "a picture")]);
    app.drag_row(0);
    assert_eq!(app.picture_files().len(), 1);
    app.view.quit();
    app.until("the file is gone", |app| app.picture_files().is_empty());
    app.fake.end_drag(Ended::Nowhere);
    settle();
}

#[test]
fn a_deletion_while_the_button_is_down_never_puts_another_clip_into_the_drag() {
    let app = open(with(|s| s.stay_open = true), &["one", "two", "three"]);
    let at = app.on_row(1);
    app.press_on(at, PointerEventButton::Left);
    app.select(0);
    app.view.run("delete", false);
    app.until("two rows", |app| app.lines().len() == 2);
    app.move_to(LogicalPosition::new(at.x + 12.0, at.y));
    app.wait();
    let text = app.fake.dragged().map(|load| text_of(&load.formats));
    assert!(text.is_none_or(|text| text == "two"));
}

#[test]
fn files_and_pictures_and_texts_go_together() {
    let app = open(Settings::default(), &["one"]);
    app.copy_these(vec![files("file:///home/a.txt\r\nfile:///home/b.txt")]);
    app.copy_these(vec![format("image/png", "first")]);
    app.copy_these(vec![format("image/png", "second")]);
    app.pick(&[2, 1, 0]);
    let load = app.drag_row(0);
    let [together] = &load.formats[..] else {
        panic!("only files");
    };
    assert_eq!(together.name, "text/uri-list");
    let addresses = String::from_utf8(together.data.clone()).unwrap();
    let addresses: Vec<&str> = addresses.split("\r\n").collect();
    assert_eq!(addresses[..2], ["file:///home/a.txt", "file:///home/b.txt"]);
    assert_eq!(addresses.len(), 4);
    assert_eq!(app.picture_files().len(), 2);
    let paths = text_of(&load.instead);
    let paths: Vec<&str> = paths.split(LINE_END).collect();
    assert_eq!(paths[..2], ["/home/a.txt", "/home/b.txt"]);
    assert_eq!(fs::read(paths[3]).unwrap(), b"second");
    app.fake.end_drag(Ended::Nowhere);
    app.until("the files are gone", |app| app.picture_files().is_empty());

    // Whoever takes only text gets the text.
    app.pick(&[3, 2]);
    let load = app.drag_row(3);
    assert_eq!(text_of(&load.formats), "one");
    assert_eq!(load.formats[1].name, "text/uri-list");
    let lines = ["one", "/home/a.txt", "/home/b.txt"].join(LINE_END);
    assert_eq!(load.instead, [format("text/plain", &lines)]);
}

#[test]
fn with_plain_text_by_default_shift_gives_the_formatting() {
    let app = open(with(|s| s.plain_by_default = true), &[]);
    let copied = [
        format("text/plain", "one"),
        format("text/html", "<b>one</b>"),
    ];
    app.copy_these(copied.to_vec());
    let load = app.drag_row(0);
    assert_eq!(load.formats, copied[..1]);
    assert_eq!(load.instead, copied);
    app.fake.end_drag(Ended::Nowhere);

    // The same for several.
    app.copy_these(vec![
        format("text/plain", "two"),
        format("text/html", "<b>two</b>"),
    ]);
    app.pick(&[0, 1]);
    let load = app.drag_row(0);
    let names = |formats: &[Format]| -> Vec<String> {
        formats.iter().map(|format| format.name.clone()).collect()
    };
    assert_eq!(names(&load.formats), ["text/plain"]);
    assert_eq!(names(&load.instead), ["text/plain", "text/html"]);
}

#[test]
fn a_clip_that_was_taken_is_used_like_a_pasted_one() {
    for stay_open in [false, true] {
        for moves_up in [false, true] {
            let settings = with(|s| {
                s.stay_open = stay_open;
                s.paste_moves_up = moves_up;
            });
            let app = open(settings, &["one", "two", "three"]);
            app.drag_row(2);
            // The other program comes to the front while the mouse is over it.
            app.window().invoke_left();
            assert!(app.view.is_open());
            app.fake.end_drag(TAKEN);
            assert_eq!(app.view.is_open(), stay_open);
            app.wait();
            let texts: Vec<String> = app.stored().iter().map(|clip| text_of(clip)).collect();
            let expected = match moves_up {
                true => ["one", "three", "two"],
                false => ["three", "two", "one"],
            };
            assert_eq!(texts, expected);
        }
    }
    let app = open(Settings::default(), &["one"]);
    app.drag_row(0);
    app.fake.end_drag(Ended::Nowhere);
    app.window().invoke_left();
    assert!(!app.view.is_open(), "after a drag it closes as ever");
}

#[test]
fn a_window_that_was_left_during_a_drag_goes_after_it_unless_it_is_in_front_again() {
    for (comes_back, stay_open) in [(false, false), (true, false), (false, true)] {
        let app = open(with(|s| s.stay_open = stay_open), &["one"]);
        app.drag_row(0);
        app.view.on_focus(false);
        app.window().invoke_left();
        assert!(app.view.is_open());
        app.view.on_focus(comes_back);
        app.fake.end_drag(Ended::Nowhere);
        settle();
        assert_eq!(app.view.is_open(), comes_back || stay_open);
    }
}

#[test]
fn a_clip_for_one_paste_goes_once_it_was_taken_as_a_whole() {
    let marked = || {
        let app = open(with(|s| s.stay_open = true), &["one", "secret"]);
        let id = app.id_of(0);
        app.change(move |store| store.set_wipe_after_paste(&[id], true).unwrap());
        app
    };
    let app = marked();
    for how in [Ended::Here, Ended::Nowhere] {
        app.drag_row(0);
        app.fake.end_drag(how);
        app.wait();
        assert_eq!(app.stored().len(), 2, "{how:?}");
    }
    for instead in [false, true] {
        let app = marked();
        app.drag_row(0);
        app.fake.end_drag(Ended::Taken { instead });
        app.until("the clip is gone", |app| app.lines() == ["one"]);
        assert_eq!(app.stored().len(), 1);
    }

    // A program that takes text gets nothing of the files, and nobody hears which it was.
    let app = marked();
    app.copy_these(vec![files("file:///home/a.txt")]);
    app.pick(&[1, 0]);
    app.drag_row(1);
    app.fake.end_drag(TAKEN);
    app.says("The clip stays in the history");
    app.wait();
    assert_eq!(app.stored().len(), 3);
    // With Shift it would get the path, too. But some programs have taken the rest by then.
    app.drag_row(1);
    app.fake.end_drag(Ended::Taken { instead: true });
    app.wait();
    assert_eq!(app.stored().len(), 3);
}

#[test]
fn a_template_is_filled_in_unless_it_asks() {
    let app = open(Settings::default(), &["{=ask:Name}", "2 {=clipboard} 2"]);
    let ids = [app.id_of(0), app.id_of(1)];
    app.change(move |store| {
        for id in ids {
            store.set_template(id, true).unwrap();
        }
    });
    app.fake
        .copy(capture("the clipboard"), vec![source("notepad.exe")]);
    let written = app.fake.written();
    let load = app.drag_row(0);
    assert_eq!(text_of(&load.formats), "2 the clipboard 2");
    assert_eq!(app.fake.written(), written, "the clipboard stays as it is");
    app.fake.end_drag(Ended::Nowhere);

    let to = app.pull(app.lines().len() - 1);
    app.wait();
    app.let_go_at(to);
    app.says("Not dragged: the template asks for something first. Paste it instead.");
    assert_eq!(
        app.fake
            .calls()
            .iter()
            .filter(|call| **call == "drag")
            .count(),
        1
    );
}

#[test]
fn a_script_for_pastes_sees_what_is_dragged() {
    let app = open(with(|s| s.scripts = true), &["one"]);
    let folder = app.dir.path().join("scripts");
    fs::create_dir_all(&folder).unwrap();
    let script = "// use: paste\nclip.text = `<${clip.text}>`;";
    fs::write(folder.join("a.rhai"), script).unwrap();
    say_yes(app.dir.path());
    let load = app.drag_row(0);
    // It could go to a window with administrator rights.
    let given = if is_elevated() { "one" } else { "<one>" };
    assert_eq!(text_of(&load.formats), given);
    assert_eq!(text_of(&load.instead), given);
}

#[test]
fn an_answer_that_is_asked_for_comes_before_a_drag() {
    let app = open(Settings::default(), &["one"]);
    Clips::get(&app.window()).set_question(true);
    settle();
    app.drags_nothing(0);
    Clips::get(&app.window()).set_question(false);
    app.view.go(Screen::Status, "");
    app.wait();
    let seen = hoardling::Sight::default();
    assert!(!Clips::get(&app.window()).invoke_drag(0, seen));
}

#[test]
fn a_key_that_went_up_over_the_other_program_is_not_held_after_the_drag() {
    let app = open(Settings::default(), &["one", "two"]);
    app.drag_row(1);
    app.hold(Key::Control);
    assert!(Clips::get(&app.window()).get_control_held());
    app.fake.end_drag(Ended::Nowhere);
    settle();
    assert!(!Clips::get(&app.window()).get_held());
    // Else this would pick a second one.
    let at = app.on_row(0);
    app.press_on(at, PointerEventButton::Left);
    app.let_go_at(at);
    assert_eq!(app.picked(), 0);
}

#[test]
fn what_is_dropped_becomes_a_clip_and_the_clipboard_stays_as_it_is() {
    let app = open(Settings::default(), &["one"]);
    let calls = app.fake.calls();
    let own = vec![files("file:///home/a.txt")];
    let formatted = vec![
        format("text/plain", "two"),
        format("text/html", "<i>two</i>"),
    ];
    for (n, formats) in [own, formatted, vec![format("image/png", "a picture")]]
        .into_iter()
        .enumerate()
    {
        app.drag_over(Over::Comes);
        assert!(Clips::get(&app.window()).get_drop_comes());
        assert_eq!(app.window().get_notice(), LET_GO);
        app.drag_over(dropped(formats.clone()));
        assert!(!Clips::get(&app.window()).get_drop_comes());
        app.says(ADDED);
        app.until("the clip", |app| app.lines().len() == n + 2);
        assert_eq!(app.stored()[0], formats);
    }
    assert_eq!(app.fake.calls(), calls);
    assert_eq!(app.fake.written(), []);

    app.drag_over(Over::Comes);
    app.drag_over(Over::Gone);
    assert!(!Clips::get(&app.window()).get_drop_comes());
    assert_ne!(app.window().get_notice(), LET_GO);

    // Nobody says that it is gone if the window closes under it.
    app.drag_over(Over::Comes);
    app.view.close();
    app.view.on_event(HOTKEY);
    app.until("the rows", |app| app.lines().len() == 4);
    assert!(!Clips::get(&app.window()).get_drop_comes());
    assert_ne!(app.window().get_notice(), LET_GO);
}

#[test]
fn a_drop_goes_into_the_group_that_is_open() {
    let app = open(Settings::default(), &["one"]);
    let group = app.change(|store| store.add_group(None, "Work").unwrap());
    Clips::get(&app.window()).invoke_visit(group.0.to_string().into());
    app.until("the empty group", |app| app.lines().is_empty());
    app.drag_over(dropped(vec![format("text/plain", "two")]));
    app.until("the clip", |app| app.lines() == ["two"]);
    let groups = |app: &App| -> Vec<Option<GroupId>> {
        app.change(|store| {
            let rows = store.recent(100, None).unwrap();
            rows.iter().map(|row| row.group).collect()
        })
    };
    assert_eq!(groups(&app), [Some(group), None]);
}

#[test]
fn what_may_not_be_kept_is_not_added_and_the_reason_is_said() {
    let pattern = PatternRule {
        pattern: "hunter\\d".into(),
        app: None,
    };
    let app = open(with(|s| s.skip_patterns = vec![pattern]), &["one"]);
    let text = |text: &str| vec![format("text/plain", text)];
    app.drag_over(Over::Dropped(Dropped {
        formats: text("a password"),
        private: true,
        from: None,
    }));
    app.says("Not added, because its program marks it as private.");
    app.drag_over(dropped(text("my hunter2")));
    app.says("hunter\\d");
    app.drag_over(dropped(vec![format("text/html", "<b>my hunter2</b>")]));
    app.wait();
    app.drag_over(dropped(text(&"long ".repeat(100_000))));
    app.says("too long to check");
    assert_eq!(app.lines(), ["one"]);

    app.drag_over(Over::Comes);
    app.drag_over(Over::Failed);
    assert!(!Clips::get(&app.window()).get_drop_comes());
    app.says("Not added, because it could not be read or is too large.");

    app.view.pause(true);
    app.drag_over(Over::Failed);
    app.says("Not added, because recording is paused.");
    app.drag_over(Over::Comes);
    assert!(!Clips::get(&app.window()).get_drop_comes());
    app.drag_over(dropped(text("two")));
    app.says("Not added, because recording is paused.");
    app.resume();
    app.wait();
    assert_eq!(app.lines(), ["one"]);
    assert_eq!(app.stored().len(), 1);
    app.drag_over(dropped(text("two")));
    app.until("the clip", |app| app.lines() == ["two", "one"]);
}

#[test]
fn while_the_rules_cannot_be_used_nothing_is_offered_or_taken() {
    let pattern = PatternRule {
        pattern: "(".into(),
        app: None,
    };
    let app = open(with(|s| s.skip_patterns = vec![pattern]), &[]);
    app.drag_over(Over::Comes);
    assert!(!Clips::get(&app.window()).get_drop_comes());
    app.drag_over(dropped(vec![format("text/plain", "two")]));
    app.wait();
    assert_eq!(app.stored().len(), 0);
}

#[test]
fn before_the_first_setup_is_done_nothing_is_taken() {
    let app = App::new();
    app.view.first_start();
    app.view.open();
    app.wait();
    app.drag_over(Over::Comes);
    assert!(!Clips::get(&app.window()).get_drop_comes());
    app.drag_over(dropped(vec![format("text/plain", "two")]));
    app.wait();
    assert_eq!(app.stored().len(), 0);
}

#[test]
fn a_window_asks_for_drops_once_and_only_after_it_is_there() {
    let app = App::new();
    app.wait();
    mock_elapsed_time(Duration::from_millis(60));
    assert_eq!(app.fake.takes_drops(), 0, "at the start");
    app.view.on_event(HOTKEY);
    assert_eq!(app.fake.takes_drops(), 0, "not on the way");
    mock_elapsed_time(Duration::from_millis(60));
    assert_eq!(app.fake.takes_drops(), 1);
    app.view.close();
    app.view.on_event(HOTKEY);
    mock_elapsed_time(Duration::from_millis(60));
    assert_eq!(app.fake.takes_drops(), 1, "the same window");

    app.view.close();
    mock_elapsed_time(Duration::from_secs(61));
    app.wait();
    app.view.on_event(HOTKEY);
    mock_elapsed_time(Duration::from_millis(60));
    assert_eq!(app.fake.takes_drops(), 2, "a new one");
}

/// Also draws the hint in every look, light and dark, and what hangs at the pointer. With `PICTURES` set
/// to a folder they go there.
#[test]
fn a_drag_has_a_picture_of_its_row() {
    let pictures = std::env::var_os("PICTURES").map(PathBuf::from);
    let save = |name: &str, picture: &hoardling_sys::drag::Picture| {
        let Some(folder) = &pictures else { return };
        let file = fs::File::create(folder.join(format!("{name}.png"))).unwrap();
        let mut encoder = png::Encoder::new(file, picture.width, picture.height);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&picture.rgba).unwrap();
    };
    let screen = clip_screens::screen();
    has_platform();
    let sizes = [
        (Look::Sheet, 832, 520),
        (Look::Menu, 380, 460),
        (Look::Workbench, 860, 528),
        (Look::Glide, 680, 580),
        (Look::Still, 492, 426),
        (Look::Inset, 380, 368),
    ];
    let hebrew =
        "פגישה עם הצוות ביום חמישי בשעה שלוש אחר הצהריים בחדר הישיבות הגדול בקומה השנייה של הבניין";
    let texts = [
        hebrew,
        "Meeting notes",
        "https://slint.dev",
        "Thursday at 3 pm",
    ];
    for (look, width, height) in sizes {
        for theme in [Theme::Light, Theme::Dark] {
            if theme == Theme::Dark && pictures.is_none() {
                continue;
            }
            for scale in [1.0, 2.0] {
                let settings = with(|s| {
                    s.look = look;
                    s.theme = theme;
                });
                let app = open(settings, &texts);
                clip_screens::set_size(&screen, width, height, scale);
                let name = format!("{look:?}-{theme:?}-{scale}");
                let of_row = |row| {
                    let picture = app.drag_row(row).picture.expect("a picture");
                    app.fake.end_drag(Ended::Nowhere);
                    picture
                };
                let most = (300.0 * scale) as u32;
                let picture = of_row(1);
                assert!(picture.width > most / 3 && picture.width <= most, "{name}");
                assert!(picture.height as f32 >= 16.0 * scale, "{name}");
                let bytes = picture.width * picture.height * 4;
                assert_eq!(picture.rgba.len(), bytes as usize, "{name}");
                let (x, y) = picture.pointer;
                assert!((0..picture.width as i32).contains(&x), "{name}");
                assert!((0..picture.height as i32).contains(&y), "{name}");
                // Nothing of the window beside the row, and no word that is cut.
                let pixel = |x: u32, y: u32| {
                    let at = 4 * (y * picture.width + x) as usize;
                    &picture.rgba[at..at + 4]
                };
                let ground = pixel(1, picture.height / 2);
                // Between the round corners.
                for y in picture.height / 3..picture.height * 2 / 3 {
                    for x in [0, picture.width - 1] {
                        let mut colours = pixel(x, y).iter().zip(ground);
                        let is_ground = colours.all(|(one, other)| one.abs_diff(*other) <= 2);
                        assert!(is_ground, "{name}: at {x}, {y}");
                    }
                }
                save(&format!("row-{name}"), &picture);

                app.pick(&[0, 1, 2]);
                let several = of_row(1);
                assert_ne!(several.rgba, picture.rgba, "{name}: the number of clips");
                assert!(
                    several.width <= picture.width,
                    "{name}: the number has a gap"
                );
                assert_eq!(Clips::get(&app.window()).get_carried(), "");
                save(&format!("rows-{name}"), &several);

                // Its beginning is on the right.
                app.pick(&[3]);
                let from_right = of_row(3);
                assert!(
                    from_right.width > most / 3 && from_right.width <= most,
                    "{name}"
                );
                if [Look::Glide, Look::Still].contains(&look) {
                    // The pointer is left of the part that is shown.
                    assert!(from_right.pointer.0 < picture.pointer.0, "{name}");
                }
                save(&format!("from-right-{name}"), &from_right);
                app.pick(&[2, 3]);
                save(&format!("rows-from-right-{name}"), &of_row(3));

                app.pick(&[0]);
                app.move_to(LogicalPosition::new(1.0, 1.0));
                app.drag_over(Over::Comes);
                clip_screens::wait(500);
                app.wait();
                if let Some(folder) = &pictures {
                    let path: &Path = &folder.join(format!("hint-{name}.png"));
                    clip_screens::save(&screen, path);
                }
            }
        }
    }
}
