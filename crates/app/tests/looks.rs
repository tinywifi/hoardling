//! What every look has to do in the same way, in the real window.

mod desk;

use desk::{App, HOTKEY, capture, format, settle, source};
use hoardling::notice_queue::Cause;
use hoardling::settings::{Look, Settings};
use hoardling::shape::{self, Side};
use hoardling::{ClipRow, Clips, KeyHint, KeysGoTo, Place, PreviewKind, Screen, Theme};
use hoardling_core::{Capture, Format, Store};
use hoardling_sys::Event;
use i_slint_backend_testing::{
    AccessibleLiveness, AccessibleRole, ElementHandle, ElementQuery, mock_elapsed_time,
};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{
    ComponentHandle, LogicalPosition, LogicalSize, Model, ModelRc, SharedString, VecModel,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

/// The size of each look at first, and the smallest one.
const SIZES: [(Look, [f32; 2], [f32; 2]); 6] = [
    (Look::Sheet, [832.0, 520.0], [480.0, 260.0]),
    (Look::Menu, [380.0, 460.0], [380.0, 260.0]),
    (Look::Workbench, [860.0, 528.0], [640.0, 260.0]),
    (Look::Glide, [680.0, 580.0], [480.0, 260.0]),
    (Look::Still, [492.0, 426.0], [480.0, 346.0]),
    (Look::Inset, [380.0, 368.0], [380.0, 275.0]),
];

/// These show a preview only on request, in the place of the rows.
const WITH_LARGE_PREVIEW: [Look; 4] = [Look::Menu, Look::Glide, Look::Still, Look::Inset];

fn open(look: Look, texts: &[&str]) -> App {
    let settings = Settings {
        look,
        ..Settings::default()
    };
    let app = App::with(Store::in_memory().unwrap(), settings);
    app.view.on_event(HOTKEY);
    app.until("the first rows", |app| !app.window().get_loading());
    for (n, text) in texts.iter().enumerate() {
        app.copy(text);
        app.until("the copy is listed", |app| app.lines().len() == n + 1);
    }
    app.select(0);
    app
}

fn hint(id: &str, action: &str) -> KeyHint {
    KeyHint {
        id: id.into(),
        action: action.into(),
        ..KeyHint::default()
    }
}

fn hints(entries: &[(&str, &str)]) -> ModelRc<KeyHint> {
    let hints = entries.iter().map(|(id, action)| hint(id, action));
    ModelRc::new(hints.collect::<VecModel<_>>())
}

impl App {
    fn send(&self, event: WindowEvent) {
        self.window().window().dispatch_event(event);
        settle();
    }

    fn let_go(&self, key: impl Into<SharedString>) {
        self.send(WindowEvent::KeyReleased { text: key.into() });
    }

    fn press_with(&self, held: Key, key: impl Into<SharedString>) {
        self.hold(held);
        self.press(key);
        self.let_go(held);
    }

    fn is_open(&self) -> bool {
        self.view.window().is_some()
    }

    /// Copies one more clip and selects it.
    fn copy_as(&self, formats: Vec<Format>) {
        let clips = self.lines().len();
        let clip = Capture {
            formats,
            ..capture("")
        };
        self.fake.copy(clip, vec![source("paint.exe")]);
        self.view.on_event(Event::ClipboardChanged);
        self.until("the copy is listed", |app| app.lines().len() == clips + 1);
        self.select(0);
    }

    fn shows(&self, text: &str) {
        self.until(text, |app| app.window().get_preview().text == text);
    }

    fn rows(&self) -> Vec<ElementHandle> {
        let window = self.window();
        let all = ElementQuery::from_root(&window)
            .match_accessible_role(AccessibleRole::ListItem)
            .find_all();
        // Not the places and the actions.
        let mut rows: Vec<_> = all
            .into_iter()
            .filter(|row| row.accessible_item_index().is_some())
            .collect();
        rows.sort_by(|a, b| a.absolute_position().y.total_cmp(&b.absolute_position().y));
        rows
    }

    fn list(&self) -> ElementHandle {
        let window = self.window();
        let mut found = ElementHandle::find_by_accessible_label(&window, "Clips")
            .filter(|list| list.accessible_role() == Some(AccessibleRole::List));
        found.next().expect("the list of clips")
    }

    fn give_places(&self) {
        let place = |id: &str, group| Place {
            id: id.into(),
            label: id.into(),
            group,
            ..Place::default()
        };
        let places = [
            place("all", false),
            place("kept", false),
            place("1", true),
            place("2", true),
        ];
        let window = self.window();
        let clips = window.global::<Clips>();
        clips.set_places(ModelRc::new(VecModel::from(places.to_vec())));
    }

    fn ask(&self, question: &str) {
        let window = self.window();
        window.set_notice(question.into());
        let clips = window.global::<Clips>();
        clips.set_answers(hints(&[("", "Cancel"), ("", "Delete for good")]));
        clips.set_question(true);
        settle();
    }

    fn resize_to(&self, [width, height]: [f32; 2]) {
        let size = LogicalSize::new(width, height);
        self.window().window().set_size(size);
        self.send(WindowEvent::Resized { size });
    }
}

fn logged<T: 'static>() -> (Rc<RefCell<Vec<T>>>, impl Fn(T) + 'static) {
    let log = Rc::new(RefCell::new(Vec::new()));
    let to = log.clone();
    (log, move |entry| to.borrow_mut().push(entry))
}

#[test]
fn a_new_clip_waits_while_the_digits_are_shown() {
    let texts: Vec<String> = (1..=12).map(|n| format!("clip {n}")).collect();
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    for look in Look::ALL {
        let app = open(look, &texts);
        let window = app.window();
        let clips = window.global::<Clips>();
        app.hold(Key::Control);
        mock_elapsed_time(Duration::from_millis(300));
        assert!(clips.get_held() && clips.get_numbered(), "{look:?}");
        let before = app.lines();
        let shown = clips.get_first_row()..=clips.get_last_row();
        app.copy("a new one");
        app.wait();
        assert_eq!(app.lines(), before, "{look:?}");
        assert_eq!(shown, clips.get_first_row()..=clips.get_last_row());

        let second = before[*shown.start() as usize + 1].clone();
        app.press("2");
        app.until("the paste", |app| app.fake.calls().ends_with(&["paste"]));
        let written = String::from_utf8(app.fake.written()[0].data.clone()).unwrap();
        assert_eq!(written, second, "{look:?}");

        // It is there as soon as the hand is off the keys.
        let app = open(look, &texts);
        app.hold(Key::Control);
        app.copy("a new one");
        app.wait();
        assert_eq!(app.lines().len(), 12);
        app.let_go(Key::Control);
        app.until("the new clip", |app| app.lines().len() == 13);
    }
}

#[test]
fn a_sentence_waits_while_a_button_is_down() {
    for look in Look::ALL {
        let app = open(look, &["one", "two", "three"]);
        let row = &app.rows()[1];
        let (at, size) = (row.absolute_position(), row.size());
        let position = LogicalPosition::new(at.x + 60.0, at.y + size.height / 2.0);
        let button = PointerEventButton::Left;
        app.send(WindowEvent::PointerMoved { position });
        app.send(WindowEvent::PointerPressed { position, button });
        if look == Look::Glide {
            app.press_with(Key::Control, "p");
            assert!(!app.window().global::<Clips>().get_previewing());
        }
        app.view.tell(Cause::SettingsProblem, "Something happened.");
        settle();
        assert_eq!(app.window().get_notice(), "", "{look:?}");
        app.send(WindowEvent::PointerReleased { position, button });
        assert_eq!(app.window().get_notice(), "Something happened.");
        // It is the row the button went down on, even if the sentence took its place.
        assert_eq!(app.selected_line(), "two", "{look:?}");
    }
}

#[test]
fn a_button_that_comes_up_on_another_clip_picks_nothing() {
    for look in Look::ALL {
        let app = open(look, &["one", "two", "three"]);
        let window = app.window();
        let rows = Rc::new(window.get_rows().iter().collect::<VecModel<_>>());
        window.set_rows(ModelRc::from(rows.clone()));
        settle();
        let of_the_last = |row: &ElementHandle| row.accessible_item_index() == Some(2);
        let row = app.rows().into_iter().find(of_the_last).unwrap();
        let (at, size) = (row.absolute_position(), row.size());
        let position = LogicalPosition::new(at.x + 60.0, at.y + size.height / 2.0);
        let button = PointerEventButton::Left;
        for changes in [true, false] {
            app.send(WindowEvent::PointerMoved { position });
            app.send(WindowEvent::PointerPressed { position, button });
            if changes {
                let other = ClipRow {
                    id: "another".into(),
                    ..rows.row_data(2).unwrap()
                };
                rows.set_row_data(2, other);
            }
            app.send(WindowEvent::PointerReleased { position, button });
            let expected = if changes { 0 } else { 2 };
            assert_eq!(window.get_selected(), expected, "{look:?}, {changes}");
        }
    }
}

#[test]
fn a_question_takes_every_key() {
    for look in Look::ALL {
        let app = open(look, &["one", "two", "three"]);
        let window = app.window();
        let clips = window.global::<Clips>();
        let (answers, log) = logged();
        clips.on_answered(log);
        app.ask("Delete this clip for good?");

        for key in [
            Key::Delete,
            Key::DownArrow,
            Key::PageDown,
            Key::Home,
            Key::Backspace,
        ] {
            app.press(key);
        }
        app.press("a");
        for key in ["1", "p", "k", "z", ","] {
            app.press_with(Key::Control, key);
        }
        app.press_with(Key::Shift, Key::Return);
        app.rows()[2].mock_single_click(PointerEventButton::Left);
        app.wait();
        assert!(app.is_open(), "{look:?}");
        assert_eq!(app.lines().len(), 3, "{look:?}");
        assert_eq!(window.get_query(), "", "{look:?}");
        assert_eq!(window.get_selected(), 0, "{look:?}");
        assert!(!clips.get_previewing() && clips.get_question());
        assert!(answers.take().is_empty(), "{look:?}");

        // Cancel has the focus first.
        app.press(Key::Return);
        app.press(Key::Escape);
        app.press(Key::Tab);
        app.press(Key::Return);
        app.press(Key::Escape);
        app.press(Key::Tab);
        app.press(Key::Space);
        app.press(Key::Backtab);
        app.press(Key::Return);
        assert_eq!(answers.take(), [0, 0, 1, 0, 0, 1], "{look:?}");

        // Holding Enter from before does not answer.
        let text = SharedString::from(Key::Return);
        app.send(WindowEvent::KeyPressRepeated { text });
        assert!(answers.take().is_empty(), "{look:?}");

        clips.set_question(false);
        window.set_notice("".into());
        settle();
        app.press("a");
        assert_eq!(window.get_query(), "a", "the search has the focus again");
    }
}

#[test]
fn a_question_is_read_once() {
    for look in Look::ALL {
        let app = open(look, &["one", "two"]);
        let question = "Delete this clip for good?";
        app.ask(question);
        let window = app.window();
        let all = ElementQuery::from_root(&window).find_all();
        let live: Vec<SharedString> = all
            .iter()
            .filter(|element| {
                !matches!(
                    element.accessible_live_region(),
                    None | Some(AccessibleLiveness::Off)
                )
            })
            .filter_map(|element| element.accessible_label())
            .filter(|label| !label.is_empty())
            .collect();
        let asked = live.iter().filter(|label| label.contains(question));
        assert_eq!(asked.count(), 1, "{look:?}: {live:?}");
        assert!(live.iter().any(|label| label == "Cancel"), "{look:?}");
    }
}

#[test]
fn whoever_asked_hears_that_the_window_closed() {
    let app = open(Look::Glide, &["one", "two"]);
    let window = app.window();
    let (answers, log) = logged();
    window.global::<Clips>().on_answered(log);
    app.ask("Delete this clip for good?");
    app.view.close();
    settle();
    assert_eq!(answers.take(), [0]);
    assert!(!window.global::<Clips>().get_question());
}

#[test]
fn esc_leaves_the_preview_then_the_picks_then_the_search() {
    for look in WITH_LARGE_PREVIEW {
        let app = open(look, &["one", "two", "three"]);
        let window = app.window();
        let clips = window.global::<Clips>();
        app.type_text("o");
        app.until("the search", |app| app.lines().len() == 2);
        app.wait();
        clips.set_picked(window.get_rows());
        app.press_with(Key::Control, "p");
        // On Windows the test sees the real monitor, which may have room beside the menu.
        assert!(clips.get_large() || (look == Look::Menu && clips.get_preview_beside()));

        if clips.get_large() {
            // The digits are out of sight.
            app.press_with(Key::Control, "1");
            app.wait();
            assert!(app.is_open() && clips.get_large(), "{look:?}");
        }

        app.press(Key::Escape);
        assert!(!clips.get_previewing(), "{look:?}");
        assert_eq!(window.get_query(), "o");
        app.press(Key::Escape);
        assert_eq!(window.get_query(), "o", "{look:?}: the picks come first");
        clips.set_picked(ModelRc::default());
        app.press(Key::Escape);
        assert_eq!(window.get_query(), "");
        assert!(app.is_open());
        app.press(Key::Escape);
        assert!(!app.is_open(), "{look:?}");
    }
}

#[test]
fn the_large_preview_opens_once_for_each_press_and_ends_with_the_window() {
    for look in WITH_LARGE_PREVIEW {
        let app = open(look, &["one", "two", "three"]);
        let window = app.window();
        let clips = window.global::<Clips>();
        app.hold(Key::Control);
        app.hold("p");
        for _ in 0..3 {
            app.send(WindowEvent::KeyPressRepeated { text: "p".into() });
        }
        app.let_go("p");
        app.let_go(Key::Control);
        assert!(clips.get_previewing(), "{look:?}");
        app.press(if look == Look::Still {
            Key::UpArrow
        } else {
            Key::DownArrow
        });
        assert_eq!(window.get_selected(), 1, "{look:?}");
        assert!(clips.get_previewing());
        app.view.close();
        settle();
        app.view.on_event(HOTKEY);
        app.until("the rows", |app| app.lines().len() == 3);
        assert!(!app.window().global::<Clips>().get_previewing(), "{look:?}");
    }
    // These have one at all times.
    for look in [Look::Sheet, Look::Workbench] {
        let app = open(look, &["one"]);
        app.press_with(Key::Control, "p");
        let window = app.window();
        assert!(!window.global::<Clips>().get_previewing(), "{look:?}");
        assert!(window.get_preview_width() > 0.0, "{look:?}");
    }
}

#[test]
fn enter_pastes_from_the_large_preview() {
    for look in WITH_LARGE_PREVIEW {
        let app = open(look, &["one", "two"]);
        app.press_with(Key::Control, "p");
        app.press(Key::Return);
        app.until("the paste", |app| app.fake.calls().ends_with(&["paste"]));
        assert_eq!(app.fake.written()[0].data, b"two", "{look:?}");
    }
}

#[test]
fn the_keys_go_to_the_places_and_the_actions_and_back() {
    for look in Look::ALL {
        let app = open(look, &["one", "two", "three"]);
        app.give_places();
        let window = app.window();
        let clips = window.global::<Clips>();
        let (visits, log) = logged::<SharedString>();
        clips.on_visit(log);
        let (commands, log) = logged::<SharedString>();
        clips.on_command(log);
        let actions = [
            ("paste-plain", "Paste plain"),
            ("keep", "Keep"),
            ("places", "Places"),
            ("clear", "Close"),
        ];

        app.press(Key::Backtab);
        assert_eq!(clips.get_keys_go_to(), KeysGoTo::Places, "{look:?}");
        assert_eq!(clips.get_place_marked(), "all");
        // Menu shows its places over the button.
        if look != Look::Menu {
            let enter = ElementQuery::from_root(&window)
                .match_accessible_role(AccessibleRole::Button)
                .find_all()
                .into_iter()
                .find(|e| {
                    let label = e.accessible_label().unwrap_or_default();
                    label.split(' ').any(|word| word == "Open")
                });
            enter
                .unwrap_or_else(|| panic!("{look:?}"))
                .mock_single_click(PointerEventButton::Left);
            settle();
            assert_eq!(visits.take(), ["all"], "{look:?}");
            assert!(commands.take().is_empty(), "{look:?}");
            app.press(Key::Backtab);
        }
        app.press(Key::DownArrow);
        let next = match look {
            // Kept clips have a button of their own there.
            Look::Still | Look::Inset => "1",
            _ => "kept",
        };
        assert_eq!(clips.get_place_marked(), next, "{look:?}");
        assert_eq!(window.get_selected(), 0, "{look:?}");
        app.press(Key::Return);
        assert_eq!(visits.take(), [next]);
        assert_eq!(clips.get_keys_go_to(), KeysGoTo::Clips, "{look:?}");

        window.set_keys(hints(&actions));
        app.press(Key::Tab);
        assert_eq!(clips.get_keys_go_to(), KeysGoTo::Actions, "{look:?}");
        assert!(clips.get_at_primary(), "{look:?}");
        for expected in [0, 1, 1] {
            app.press(Key::DownArrow);
            assert_eq!(clips.get_action(), expected, "{look:?}");
        }
        app.press(Key::Return);
        assert_eq!(commands.take(), ["keep"], "{look:?}");
        assert_eq!(clips.get_keys_go_to(), KeysGoTo::Clips, "{look:?}");

        // Esc only comes back, and a letter goes on with the search.
        for to in [Key::Tab, Key::Backtab] {
            app.press(to);
            assert_ne!(clips.get_keys_go_to(), KeysGoTo::Clips);
            app.press(Key::Escape);
            assert_eq!(clips.get_keys_go_to(), KeysGoTo::Clips, "{look:?}");
            assert!(app.is_open());
        }
        app.press(Key::Tab);
        app.press("o");
        assert_eq!(clips.get_keys_go_to(), KeysGoTo::Clips, "{look:?}");
        assert_eq!(window.get_query(), "o");
    }
}

#[test]
fn a_right_click_opens_the_actions_of_that_clip() {
    for look in Look::ALL {
        let app = open(look, &["one", "two", "three"]);
        let clicked = app.rows().into_iter();
        let mut clicked = clicked.filter(|row| row.accessible_item_index() == Some(1));
        let row = clicked.next().unwrap();
        row.mock_single_click(PointerEventButton::Right);
        settle();
        let window = app.window();
        let clips = window.global::<Clips>();
        assert_eq!(app.selected_line(), "two", "{look:?}");
        assert_eq!(clips.get_keys_go_to(), KeysGoTo::Actions, "{look:?}");
    }
}

#[test]
fn the_cross_empties_the_search_whatever_is_picked() {
    let app = open(Look::Sheet, &["one", "two", "three"]);
    app.type_text("o");
    app.until("the search", |app| app.lines().len() == 2);
    let window = app.window();
    let clips = window.global::<Clips>();
    clips.set_picked(window.get_rows());
    let mut found = ElementHandle::find_by_accessible_label(&window, "Clear search");
    found.next().unwrap().invoke_accessible_default_action();
    settle();
    assert_eq!(window.get_query(), "");
    assert_eq!(clips.get_picked().row_count(), 2);
    app.until("all clips", |app| app.lines().len() == 3);
}

#[test]
fn an_empty_menu_is_one_sentence_high_until_the_first_copy() {
    let app = open(Look::Menu, &[]);
    let size = || {
        let window = app.window();
        let size = window.window().size();
        (size.width, size.height)
    };
    settle();
    assert_eq!(size(), (380, 120));
    app.copy("the first");
    app.until("the copy is listed", |app| app.lines().len() == 1);
    assert_eq!(size(), (380, 460));

    // A size that the person chose stays.
    app.resize_to([500.0, 300.0]);
    app.copy("the second");
    app.until("the copy is listed", |app| app.lines().len() == 2);
    assert_eq!(size(), (500, 300));

    for look in Look::ALL {
        let app = open(look, &[]);
        let window = app.window();
        let mut found = ElementHandle::find_by_accessible_label(&window, "Nothing copied yet");
        assert!(found.next().is_some(), "{look:?}");
    }
}

#[test]
fn the_preview_opens_beside_the_menu_and_the_menu_stays() {
    let app = open(Look::Menu, &["one", "two", "three"]);
    let window = app.window();
    let clips = window.global::<Clips>();
    app.resize_to([380.0, 460.0]);
    let at = |app: &App| {
        let at = app.rows()[1].absolute_position();
        (at.x, at.y)
    };
    let before = at(&app);
    // On the left the window moves by as much as the rows, but the windows of the tests have no place.
    for (side, moved) in [(Side::Right, 0.0), (Side::Left, 400.0)] {
        clips.set_previewing(true);
        shape::unfold(&window, side);
        settle();
        assert_eq!(window.window().size().width, 780);
        assert!(!clips.get_large(), "the rows stay in sight");
        assert!(window.get_preview_width() > 300.0, "{side:?}");
        assert_eq!(at(&app), (before.0 + moved, before.1), "{side:?}");
        app.press(Key::DownArrow);
        app.press(Key::UpArrow);
        assert_eq!(window.get_selected(), 0);

        app.press(Key::Escape);
        assert!(!clips.get_previewing() && !clips.get_preview_beside());
        assert_eq!(window.window().size().width, 380);
        assert_eq!(at(&app), before, "{side:?}");
    }

    // The next opening is at the size of the menu.
    clips.set_previewing(true);
    shape::unfold(&window, Side::Right);
    app.view.close();
    settle();
    app.view.on_event(HOTKEY);
    app.until("the rows", |app| app.lines().len() == 3);
    assert_eq!(app.window().window().size().width, 380);
    assert!(!app.window().global::<Clips>().get_preview_beside());
}

#[test]
fn another_look_in_the_settings_gets_its_own_size() {
    let app = open(Look::Sheet, &["one", "two"]);
    app.resize_to([832.0, 520.0]);
    let change = |look| {
        let mut settings = app.view.settings();
        settings.look = look;
        app.view.change_settings(settings);
        settle();
        let size = app.window().window().size();
        (size.width, size.height)
    };
    assert_eq!(change(Look::Menu), (380, 460));
    assert_eq!(change(Look::Workbench), (860, 528));
    app.resize_to([700.0, 600.0]);
    assert_eq!(change(Look::Glide), (700, 600));
    assert_eq!(change(Look::Inset), (700, 600));
    assert_eq!(app.lines().len(), 2);
    for look in Look::ALL {
        change(look);
        app.until("the rows", |app| app.rows().len() == 2);
    }
}

#[test]
fn every_look_fits_at_every_size_and_scale() {
    let rows: Vec<ClipRow> = (0..60)
        .map(|n| ClipRow {
            id: n.to_string().into(),
            line: format!(
                "clip {n} with a line that is longer than most windows are wide, so it is cut"
            )
            .into(),
            source: "Thunderbird".into(),
            size: "216 characters".into(),
            age: "14".into(),
            age_unit: "m".into(),
            pinned: n < 3,
            starts_section: n == 0 || n == 3,
            ..ClipRow::default()
        })
        .collect();
    for (look, first, least) in SIZES {
        for (scale, lines) in [(1.0, 1), (1.25, 1), (2.0, 1), (1.0, 3), (1.25, 3)] {
            for (size, is_first) in [(first, true), (least, false)] {
                let what = format!("{look:?} at {size:?} times {scale}, {lines} lines");
                let app = open(look, &["one"]);
                let window = app.window();
                window.global::<Theme>().set_scale(scale);
                window.global::<Clips>().set_lines(lines);
                window.set_rows(ModelRc::new(VecModel::from(rows.clone())));
                app.resize_to(size.map(|side| side * scale));
                let (width, height) = (size[0] * scale, size[1] * scale);
                let clips = window.global::<Clips>();
                for selected in [0, 1, 30, 59] {
                    window.set_selected(selected);
                    settle();
                    app.rows();
                    settle();
                    let list = app.list();
                    let (top, tall) = (list.absolute_position().y, list.size().height);
                    assert!(top >= -0.5 && top + tall <= height + 0.5, "{what}");
                    let mut end = f32::MIN;
                    let (mut whole, mut seen) = (0, false);
                    for row in app.rows() {
                        let (at, size) = (row.absolute_position(), row.size());
                        assert!(at.y >= end - 0.5, "{what}: a row lies on another");
                        end = at.y + size.height;
                        assert!(at.x >= 0.0 && at.x + size.width <= width + 0.5, "{what}");
                        let in_sight = at.y >= top - 1.0 && end <= top + tall + 1.0;
                        whole += u32::from(in_sight);
                        if row.accessible_item_index() == Some(selected as usize) {
                            seen = true;
                            // One of three lines can be higher than the smallest window has room for.
                            let fills = at.y <= top + 1.0 && end >= top + tall - 1.0;
                            let sight =
                                format!("{selected} from {} to {end} in {top} {tall}", at.y);
                            assert!(in_sight || (lines > 1 && fills), "{what}: {sight}");
                        }
                    }
                    assert!(seen, "{what}: {selected} is out of sight");
                    let shown = clips.get_last_row() - clips.get_first_row() + 1;
                    // A row that fills the list may count, but is not whole.
                    let least = if lines == 1 { whole } else { whole.max(1) };
                    let counts = (whole..=least).contains(&(shown as u32));
                    assert!(counts, "{what}: {selected}, {shown} and {whole}");
                    if is_first && selected == 0 {
                        // The kept clips, and some of the others.
                        assert_eq!(clips.get_first_row(), 0, "{what}");
                        let expected = if lines == 1 { 5 } else { 3 };
                        assert!(whole >= expected, "{what}: {whole} rows");
                    }
                }
                let field = ElementQuery::from_root(&window)
                    .match_accessible_role(AccessibleRole::TextInput)
                    .find_all();
                let (at, size) = (field[0].absolute_position(), field[0].size());
                assert!(at.x > 0.0 && at.x + size.width < width, "{what}");
                assert!(at.y >= 0.0 && at.y + size.height <= height + 0.5, "{what}");
                assert!(size.width >= 60.0 * scale, "{what}: {} wide", size.width);
            }
        }
    }
}

#[test]
fn rows_grow_with_their_lines_in_every_look() {
    for look in Look::ALL {
        let app = open(look, &["one\ntwo\nthree\nfour", "other"]);
        let with = |row_height| {
            app.view.change_settings(Settings {
                row_height,
                ..app.view.settings()
            });
            let lines = row_height.min(4) as usize;
            app.until("the lines", |app| {
                app.lines().len() == 2 && app.lines()[1].lines().count() == lines
            });
            settle();
            app.rows()
        };
        let heights = |rows: &[ElementHandle]| -> Vec<f32> {
            rows.iter().map(|row| row.size().height).collect()
        };
        // One line is drawn like the start of the text, with all of it in one line.
        let low = {
            app.rows();
            settle();
            heights(&app.rows())
        };
        let high = heights(&with(3));
        let more = app.window().global::<Clips>().get_more_lines();
        assert!(more >= 30.0, "{look:?}: {more}");
        for (low, high) in low.iter().zip(&high) {
            assert_eq!(high - low, more, "{look:?}: {low} and {high}");
        }

        // The most that the settings allow. Such a row can be higher than the window.
        with(10);
        let list = app.list();
        let (top, end) = (list.absolute_position().y, list.size().height);
        let end = top + end;
        let index = Some(app.window().get_selected() as usize);
        let rows = app.rows();
        let row = rows.iter().find(|row| row.accessible_item_index() == index);
        let row = row.unwrap_or_else(|| panic!("{look:?}: nothing is selected"));
        let at = row.absolute_position().y;
        let seen = (at + row.size().height).min(end) - at.max(top);
        assert!(seen > 100.0, "{look:?}: {seen}");
    }
}

#[test]
fn the_preview_is_as_wide_as_the_setting_says() {
    let wide = |app: &App, preview_width| {
        app.view.change_settings(Settings {
            preview_width,
            ..app.view.settings()
        });
        settle();
        app.window().get_preview_width()
    };
    for (look, first, least) in SIZES {
        if WITH_LARGE_PREVIEW.contains(&look) {
            continue;
        }
        let app = open(look, &["a = 1;"]);
        for size in [first, least] {
            app.resize_to(size);
            let widths = [20, 60, 80].map(|percent| wide(&app, percent));
            assert!(widths[0] >= 180.0, "{look:?} at {size:?}: {widths:?}");
            // The smallest window has no room for a choice.
            assert!(
                size == least || widths[0] < widths[1],
                "{look:?}: {widths:?}"
            );
            assert!(widths.is_sorted(), "{look:?} at {size:?}: {widths:?}");
            assert!(app.list().size().width >= 200.0, "{look:?} at {size:?}");
        }
    }

    let app = open(Look::Menu, &["one"]);
    app.resize_to([380.0, 460.0]);
    let beside = |percent| {
        wide(&app, percent);
        let window = app.window();
        let clips = window.global::<Clips>();
        assert!(!clips.get_preview_beside(), "it closed with the change");
        assert_eq!(window.window().size().width, 380);
        clips.set_previewing(true);
        shape::unfold(&window, Side::Right);
        settle();
        window.window().size().width - 380
    };
    assert_eq!([60, 80, 20].map(beside), [400, 533, 240]);
}

#[test]
fn text_in_a_fixed_width_font_is_still_called_text() {
    let app = open(Look::Sheet, &["one", "a = 1;"]);
    app.view.change_settings(Settings {
        fixed_width: true,
        ..app.view.settings()
    });
    let window = app.window();
    for (index, name) in [(0, "Code"), (1, "Text")] {
        app.select(index);
        let shown = app.lines()[index as usize].clone();
        app.until("the preview", |app| {
            app.window().get_preview().text == shown.as_str()
        });
        assert_eq!(window.get_preview().kind, PreviewKind::Code);
        for word in ["Code", "Text"] {
            let count = ElementHandle::find_by_accessible_label(&window, word).count();
            assert_eq!(count > 0, word == name, "{word} for {shown}");
        }
    }
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Grayscale);
    let mut writer = encoder.write_header().unwrap();
    let pixels = vec![200; (width * height) as usize];
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    out
}

#[test]
fn an_image_becomes_larger_in_every_look_and_can_be_moved() {
    let data = png(3000, 2000);
    for look in Look::ALL {
        let app = open(look, &["one"]);
        app.copy_as(vec![Format {
            name: "image/png".into(),
            data: data.clone(),
        }]);
        let window = app.window();
        let clips = window.global::<Clips>();
        let zoom = || {
            assert!(app.view.run("image-zoom", false));
            settle();
        };
        if WITH_LARGE_PREVIEW.contains(&look) {
            zoom();
            assert!(clips.get_previewing(), "{look:?}: it opens first");
        }
        let wide = |app: &App| app.window().get_preview().image.size().width;
        let shown = || {
            let mut found = ElementHandle::find_by_accessible_label(&window, "Copied image");
            let picture = found.next().expect("the image");
            (picture.size(), picture.absolute_position())
        };
        // The room for an image is another one than that for the text before it.
        app.until("an image that fills its room", |app| {
            let window = app.window();
            let (width, height) = (window.get_preview_width(), window.get_preview_height());
            (wide(app) as f32 - width.min(height * 1.5)).abs() < 2.0
        });
        settle();
        let (pixels, (small, place)) = (wide(&app), shown());
        assert!(small.width >= 200.0, "{look:?}: {small:?}");
        for times in [2, 4] {
            zoom();
            let moved = (times == 4).then(|| {
                let before = shown().1.y;
                assert!(app.view.run("scroll-page-down", false));
                settle();
                let after = shown().1.y;
                assert!(after < before - 20., "{look:?}");
                after
            });
            // Each size is rounded to whole pixels by itself.
            app.until("a sharper copy", |app| wide(app) > (pixels - 2) * times);
            let (size, at) = shown();
            if let Some(y) = moved {
                assert!((at.y - y).abs() < 8., "{look:?}: {y} to {at:?}");
            }
            let expected = small.width * times as f32;
            assert!(
                (size.width - expected).abs() < 8.0,
                "{look:?}, {times}: {small:?} {size:?}"
            );
            assert!(at.x < place.x - 50.0, "{look:?}: its middle stays");
        }
        for (key, by) in [(Key::RightArrow, -20.0), (Key::LeftArrow, 20.0)] {
            let before = shown().1.x;
            app.press(key);
            settle();
            assert!((shown().1.x - before) / by > 1.0, "{look:?}: {key:?}");
        }

        zoom();
        let (size, at) = shown();
        assert_eq!(at, place, "{look:?}");
        assert!((size.width - small.width).abs() < 1.0, "{look:?}: {size:?}");
        zoom();
        app.select(1);
        assert_eq!(clips.get_zoom(), 1, "{look:?}: another clip");
        assert!(!app.view.run("image-zoom", false), "{look:?}: a text");

        app.select(0);
        zoom();
        app.view.close();
        settle();
        assert_eq!(
            (clips.get_zoom(), window.get_preview().image.size().width),
            (1, 0)
        );
    }
}

#[test]
fn the_html_of_a_clip_takes_the_place_of_its_text_and_goes_again() {
    let html = "<b>two</b>";
    for look in Look::ALL {
        let app = open(look, &["one"]);
        app.copy_as(vec![format("text/plain", "two"), format("text/html", html)]);
        let switch = || {
            assert!(app.view.run("show-source", false));
            settle();
        };
        switch();
        app.shows(html);
        let preview = app.window().get_preview();
        assert_eq!(preview.kind, PreviewKind::Code);
        let start = "HTML source, 10 characters, ";
        assert!(preview.detail.starts_with(start), "{}", preview.detail);
        app.window()
            .window()
            .set_size(LogicalSize::new(900.0, 700.0));
        app.wait();
        app.shows(html);

        switch();
        app.shows("two");
        switch();
        app.shows(html);
        app.select(1);
        app.shows("one");
        app.select(0);
        app.shows("two");

        switch();
        app.shows(html);
        app.view.close();
        app.view.on_event(HOTKEY);
        app.until("the rows", |app| app.lines().len() == 2);
        if WITH_LARGE_PREVIEW.contains(&look) {
            app.view.run("preview", false);
        }
        app.shows("two");
    }
}

#[test]
fn the_html_of_a_clip_is_hidden_with_its_text() {
    let app = open(Look::Sheet, &["one"]);
    app.copy_as(vec![
        format("text/plain", "a secret"),
        format("text/html", "<b>a secret</b>"),
    ]);
    app.view.change_settings(Settings {
        hide_text: true,
        ..app.view.settings()
    });
    app.until("the hidden rows", |app| {
        app.lines().len() == 2 && !app.lines()[0].contains("secret")
    });
    assert!(app.view.run("show-source", false));
    app.until("the source", |app| {
        let detail = app.window().get_preview().detail;
        detail.starts_with("HTML source")
    });
    assert!(!app.window().get_preview().text.contains("secret"));
}

#[test]
fn a_clip_without_html_says_so_and_keeps_its_preview() {
    let app = open(Look::Glide, &["one"]);
    app.copy_as(vec![format("text/plain", "two")]);
    assert!(app.view.run("show-source", false));
    app.until("the reason", |app| {
        app.window().get_notice() == "This clip has no HTML."
    });
    app.shows("two");
}

#[test]
fn the_command_list_opens_the_preview_where_there_is_none() {
    for look in Look::ALL {
        let app = open(look, &["one"]);
        app.press('>');
        app.until("the commands", |app| app.view.shown() == Screen::Commands);
        app.type_text("large prev");
        app.wait();
        // Right after a change of page no key does anything.
        mock_elapsed_time(Duration::from_millis(500));
        let window = app.window();
        let rows = window.global::<hoardling::Commands>().get_rows();
        let is_there = rows.iter().any(|row| row.id == "preview");
        assert_eq!(is_there, WITH_LARGE_PREVIEW.contains(&look), "{look:?}");
        if is_there {
            app.press(Key::Return);
            app.until("the clips", |app| app.view.shown() == Screen::Clips);
            app.shows("one");
            assert!(window.global::<Clips>().get_previewing(), "{look:?}");
        }
    }
}

fn twelve(look: Look, size: [f32; 2]) -> App {
    let texts: Vec<String> = (1..=12).map(|n| format!("clip {n}")).collect();
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    let app = open(look, &texts);
    app.resize_to(size);
    app
}

/// The row of this clip. Inset numbers its actions like the clips.
fn row_of(app: &App, index: i32) -> Option<ElementHandle> {
    let line = app.lines()[index as usize].clone();
    app.rows().into_iter().find(|row| {
        let label = row.accessible_label().unwrap_or_default();
        row.accessible_item_index() == Some(index as usize) && label.starts_with(&*line)
    })
}

fn overlap(a: &ElementHandle, b: &ElementHandle) -> bool {
    let (p, s) = (a.absolute_position(), a.size());
    let (q, t) = (b.absolute_position(), b.size());
    let down = p.y + 4.0 < q.y + t.height && q.y + 4.0 < p.y + s.height;
    down && p.x + 4.0 < q.x + t.width && q.x + 4.0 < p.x + s.width
}

/// What Control and this digit paste, if they paste anything.
fn pasted_by(app: &App, digit: i32) -> Option<String> {
    let window = app.window();
    app.hold(Key::Control);
    app.press(digit.to_string());
    app.wait();
    // The window may be closed by now, and Slint keeps the held keys for the next one.
    window.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Control.into(),
    });
    let pasted = app.fake.calls().contains(&"paste");
    pasted.then(|| String::from_utf8(app.fake.written()[0].data.clone()).unwrap())
}

fn read_aloud(app: &App) -> Vec<SharedString> {
    let window = app.window();
    let all = ElementQuery::from_root(&window).find_all();
    all.iter()
        .filter(|element| {
            !matches!(
                element.accessible_live_region(),
                None | Some(AccessibleLiveness::Off)
            )
        })
        .filter_map(|element| element.accessible_label())
        .collect()
}

#[test]
fn another_look_shows_the_clips_at_once() {
    for look in Look::ALL {
        let from = if look == Look::Menu {
            Look::Sheet
        } else {
            Look::Menu
        };
        let app = open(from, &["one", "two"]);
        let mut settings = app.view.settings();
        settings.look = look;
        app.view.change_settings(settings);
        app.until("the rows", |app| app.lines().len() == 2);
        app.wait();
        assert_eq!(app.rows().len(), 2, "{from:?} to {look:?}");
    }
}

#[test]
fn a_digit_never_pastes_a_clip_under_a_sentence() {
    let long =
        "Copied, but the system did not bring that window to the front, so paste it yourself.";
    for (look, size, least) in SIZES {
        for size in [size, least] {
            for (from, at) in [(11, 0), (11, 5), (11, 8), (0, 5), (0, 8)] {
                let app = twelve(look, size);
                // Far away, so that the row is built because it is chosen. It is at the edge it came from.
                app.select(from);
                app.select(at);
                app.view.tell(Cause::SettingsProblem, long);
                settle();
                let window = app.window();
                let clips = window.global::<Clips>();
                let mut said = ElementHandle::find_by_accessible_label(&window, long);
                let said = said.next().expect("the sentence");
                let is_covered = |index| row_of(&app, index).is_none_or(|row| overlap(&row, &said));
                let (first, last) = (clips.get_first_row(), clips.get_last_row());
                assert!(first <= last, "{look:?}, open {at}");
                for index in first..=last.min(first + 8) {
                    assert!(!is_covered(index), "{look:?}, open {at}: {index}");
                }
                assert!(!is_covered(at), "{look:?}, {size:?}: the chosen clip {at}");
                let expected = app.lines()[first as usize].clone();
                assert_eq!(pasted_by(&app, 1), Some(expected), "{look:?}, open {at}");
            }
        }
    }
}

#[test]
fn a_digit_never_pastes_a_clip_under_the_places_or_the_actions() {
    for (look, size, least) in SIZES {
        for size in [size, least] {
            for key in [Key::Backtab, Key::Tab] {
                let app = twelve(look, size);
                app.give_places();
                app.press(key);
                let window = app.window();
                let clips = window.global::<Clips>();
                let first = clips.get_first_row();
                let all = ElementQuery::from_root(&window)
                    .match_accessible_role(AccessibleRole::List)
                    .find_all();
                // The whole list, since its ground hides the rows below its last entry too.
                let mut others = all.into_iter().filter(|list| {
                    let label = list.accessible_label().unwrap_or_default();
                    label != "Clips"
                });
                let row = row_of(&app, first);
                let covered = row.is_none_or(|row| others.any(|other| overlap(&row, &other)));
                let expected = (!covered).then(|| app.lines()[first as usize].clone());
                let what = format!("{look:?}, {size:?}, {key:?}");
                assert_eq!(pasted_by(&app, 1), expected, "{what}");
                if covered {
                    // The rows are in sight now, and the next press is for them.
                    assert_eq!(clips.get_keys_go_to(), KeysGoTo::Clips, "{what}");
                    let expected = app.lines()[clips.get_first_row() as usize].clone();
                    assert_eq!(pasted_by(&app, 1), Some(expected), "{what}");
                }
            }
        }
    }
}

#[test]
fn every_action_the_keys_reach_is_in_sight() {
    for (look, size, least) in SIZES {
        for size in [size, least] {
            let app = open(look, &["one", "two", "three"]);
            app.resize_to(size);
            app.wait();
            let window = app.window();
            let clips = window.global::<Clips>();
            // With an open group there is one more.
            let mut keys: Vec<KeyHint> = clips.get_keys().iter().collect();
            let offers_preview = keys.iter().any(|key| key.id == "preview");
            assert_eq!(offers_preview, WITH_LARGE_PREVIEW.contains(&look));
            keys.insert(0, hint("active-group", "Paste the group"));
            clips.set_keys(ModelRc::new(VecModel::from(keys)));
            app.press(Key::Tab);
            let mut before = -2;
            while clips.get_action() != before {
                before = clips.get_action();
                if before >= 0 {
                    let action = clips.get_keys().row_data(before as usize).unwrap().action;
                    let all = ElementQuery::from_root(&window).find_all();
                    let height = window.window().size().height as f32;
                    let seen = all.iter().any(|element| {
                        let label = element.accessible_label().unwrap_or_default();
                        let (at, size) = (element.absolute_position(), element.size());
                        label.contains(action.as_str())
                            && size.height > 4.0
                            && at.y >= 0.0
                            && at.y + size.height <= height + 1.0
                    });
                    assert!(seen, "{look:?}, {size:?}: {action}");
                }
                app.press(Key::DownArrow);
            }
            assert!(before >= 2, "{look:?}: {before}");
        }
    }
}

#[test]
fn a_screen_reader_hears_which_place_and_which_action_is_marked() {
    for look in Look::ALL {
        let app = open(look, &["one", "two"]);
        app.give_places();
        let window = app.window();
        let clips = window.global::<Clips>();
        app.press(Key::Backtab);
        assert!(read_aloud(&app).contains(&"all".into()), "{look:?}");
        app.press(Key::DownArrow);
        let marked = clips.get_place_marked();
        assert!(read_aloud(&app).contains(&marked), "{look:?}: {marked}");
        app.press(Key::Escape);
        let clip = |heard: Vec<SharedString>| heard.iter().any(|label| label.starts_with("two"));
        assert!(clip(read_aloud(&app)), "{look:?}");

        app.press(Key::Tab);
        let first = clips.get_primary().action;
        assert!(read_aloud(&app).contains(&first), "{look:?}: {first}");
        app.press(Key::DownArrow);
        let next = clips.get_keys().row_data(0).unwrap().action;
        assert!(read_aloud(&app).contains(&next), "{look:?}: {next}");
    }
}

#[test]
fn inset_names_the_open_place_and_esc_leaves_it() {
    let app = open(Look::Inset, &["one", "two"]);
    app.give_places();
    let window = app.window();
    let clips = window.global::<Clips>();
    let (visits, log) = logged::<SharedString>();
    clips.on_visit(log);
    let heads = |name: &str| {
        let found = ElementHandle::find_by_accessible_label(&window, name);
        let heads = found.filter(|e| e.accessible_role() == Some(AccessibleRole::Text));
        // What is only read aloud says the marked place too.
        let heads = heads.filter(|e| {
            matches!(
                e.accessible_live_region(),
                None | Some(AccessibleLiveness::Off)
            )
        });
        heads.filter(|e| e.absolute_position().y < 30.0).count()
    };
    app.press(Key::Backtab);
    assert_eq!((heads("all"), heads("Kept")), (1, 0));
    app.press(Key::Escape);
    clips.set_place("1".into());
    settle();
    assert_eq!((heads("1"), heads("Kept")), (1, 0));
    app.press(Key::Escape);
    assert!(app.is_open());
    assert_eq!(visits.take(), ["all"]);
    clips.set_place("all".into());
    app.press(Key::Escape);
    assert!(!app.is_open());
}

#[test]
fn rows_stay_between_two_clicks_with_control() {
    for look in Look::ALL {
        let app = open(look, &["one", "two", "three"]);
        let row = row_of(&app, 1).unwrap();
        let (at, size) = (row.absolute_position(), row.size());
        let position = LogicalPosition::new(at.x + 60.0, at.y + size.height / 2.0);
        let button = PointerEventButton::Left;
        app.hold(Key::Control);
        app.send(WindowEvent::PointerMoved { position });
        app.send(WindowEvent::PointerPressed { position, button });
        app.send(WindowEvent::PointerReleased { position, button });
        let before = app.lines();
        app.copy("four");
        app.wait();
        assert_eq!(app.lines(), before, "{look:?}");
        app.let_go(Key::Control);
        app.until("the new clip", |app| app.lines().len() == 4);

        // Long enough for no double click.
        mock_elapsed_time(Duration::from_secs(1));
        // The key comes up before the button.
        app.hold(Key::Control);
        app.send(WindowEvent::PointerPressed { position, button });
        app.let_go(Key::Control);
        app.send(WindowEvent::PointerReleased { position, button });
        app.copy("five");
        app.until("the next clip", |app| app.lines().len() == 5);
    }
}

#[test]
fn esc_and_enter_are_named_for_what_they_do() {
    for look in Look::ALL {
        let app = open(look, &[]);
        app.wait();
        let window = app.window();
        let clips = window.global::<Clips>();
        let offers = |word: &str| {
            let all = ElementQuery::from_root(&window).find_all();
            let mut labels = all.iter().filter_map(|e| e.accessible_label());
            labels.any(|label| label.contains(word))
        };
        assert_eq!(clips.get_primary().action, "Close", "{look:?}");
        assert!(!offers("Paste"), "{look:?}");

        for (n, text) in ["one", "two", "three"].iter().enumerate() {
            app.copy(text);
            app.until("the copy", |app| app.lines().len() == n + 1);
        }
        app.select(1);
        let esc = || clips.get_keys().iter().last().unwrap();
        assert_eq!((esc().key, esc().action), ("Esc".into(), "Close".into()));
        assert!(clips.get_primary().action.starts_with("Paste"), "{look:?}");
        app.press_with(Key::Shift, Key::DownArrow);
        assert_eq!(clips.get_picked().row_count(), 2, "{look:?}");
        assert_eq!(
            (esc().id, esc().action),
            ("clear".into(), "Clear selection".into())
        );
        app.press(Key::Escape);
        assert!(
            app.is_open() && clips.get_picked().row_count() == 0,
            "{look:?}"
        );
        assert_eq!(esc().action, "Close", "{look:?}");
    }
}

#[test]
fn still_gives_a_long_question_room_above_cancel() {
    let app = open(Look::Still, &["one"]);
    for width in [380., 900.] {
        app.resize_to([width, 560.]);
        app.ask("Delete the clips? ".repeat(16).as_str());
        let window = app.window();
        let words = ElementHandle::find_by_element_id(&window, "Message::words")
            .next()
            .unwrap();
        let cancel = ElementHandle::find_by_accessible_label(&window, "Cancel")
            .next()
            .unwrap();
        assert!(words.size().height > 40.);
        assert!(
            words.absolute_position().y + words.size().height <= cancel.absolute_position().y + 0.5
        );
    }
}

#[test]
fn small_pictures_grow_with_the_row() {
    for look in Look::ALL {
        let app = open(look, &["one", "two"]);
        let window = app.window();
        let image = slint::Image::from_rgb8(slint::SharedPixelBuffer::new(64, 64));
        let mut rows: Vec<_> = window.get_rows().iter().collect();
        rows[1].kind = PreviewKind::Image;
        rows[1].thumbnail = image;
        window.set_rows(ModelRc::new(VecModel::from(rows)));
        let clips = window.global::<Clips>();
        let height = |lines| {
            clips.set_lines(lines);
            settle();
            let row = app
                .rows()
                .into_iter()
                .find(|row| row.accessible_item_index() == Some(1))
                .unwrap();
            let photo = row
                .query_descendants()
                .match_inherits("Image")
                .find_first()
                .unwrap();
            assert!(photo.size().height <= row.size().height);
            photo.size().height
        };
        let one = height(1);
        let three = height(3);
        assert_eq!(three - one, clips.get_more_lines(), "{look:?}");
    }
}

#[test]
fn row_details_are_not_separate_screen_reader_stops() {
    for look in [Look::Menu, Look::Glide, Look::Inset, Look::Workbench] {
        let app = open(look, &["one", "two"]);
        let window = app.window();
        let mut rows: Vec<_> = window.get_rows().iter().collect();
        for row in &mut rows {
            row.age = "17".into();
            row.age_unit = "m".into();
            row.source = "Paint".into();
        }
        window.set_rows(ModelRc::new(VecModel::from(rows)));
        app.hold(Key::Control);
        for row in app.rows() {
            for text in row
                .query_descendants()
                .match_accessible_role(AccessibleRole::Text)
                .find_all()
            {
                let label = text.accessible_label().unwrap_or_default();
                assert!(
                    !label.contains("Paint") && !matches!(label.as_str(), "17m" | "1" | "2"),
                    "{look:?}: {label}"
                );
            }
        }
    }
}

#[test]
fn inset_ends_its_list_after_a_whole_tall_row() {
    let app = open(Look::Inset, &["one"]);
    let window = app.window();
    window.global::<Clips>().set_lines(3);
    window.set_rows(ModelRc::new(VecModel::from(vec![ClipRow::default(); 40])));
    for width in [380., 900.] {
        app.resize_to([width, 560.]);
        settle();
        let list = app.list();
        let bottom = list.absolute_position().y + list.size().height;
        let end = app
            .rows()
            .iter()
            .map(|r| r.absolute_position().y + r.size().height)
            .filter(|y| *y <= bottom + 0.5)
            .fold(0., f32::max);
        assert!((bottom - end).abs() <= 6.5, "{end} of {bottom}");
    }
}
