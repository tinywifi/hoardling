use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use hoardling::{ClipRow, MainWindow, Palette, PreviewData, PreviewFile, PreviewKind, Theme};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::language::ColorScheme;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{Color, ComponentHandle, LogicalPosition, ModelRc, SharedString, VecModel};

#[derive(Debug, PartialEq)]
enum Call {
    Search(String),
    Chosen(i32, bool),
    Removed(i32),
    Dismissed,
}

struct Fixture {
    window: MainWindow,
    calls: Rc<RefCell<Vec<Call>>>,
}

impl Fixture {
    fn new(rows: Vec<ClipRow>) -> Self {
        i_slint_backend_testing::init_no_event_loop();
        let window = MainWindow::new().unwrap();
        window.set_rows(ModelRc::new(VecModel::from(rows)));

        let calls = Rc::new(RefCell::new(Vec::new()));
        let log = calls.clone();
        window.on_search(move |query| log.borrow_mut().push(Call::Search(query.into())));
        let log = calls.clone();
        window.on_chosen(move |index, plain| log.borrow_mut().push(Call::Chosen(index, plain)));
        let log = calls.clone();
        window.on_removed(move |index| log.borrow_mut().push(Call::Removed(index)));
        let log = calls.clone();
        window.on_dismissed(move || log.borrow_mut().push(Call::Dismissed));

        window.show().unwrap();
        let fixture = Self { window, calls };
        fixture.send(WindowEvent::WindowActiveChanged(true));
        fixture
    }

    fn send(&self, event: WindowEvent) {
        self.window.window().dispatch_event(event);
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1));
    }

    fn press(&self, key: impl Into<SharedString>) {
        let text = key.into();
        self.send(WindowEvent::KeyPressed { text: text.clone() });
        self.send(WindowEvent::KeyReleased { text });
    }

    fn type_text(&self, text: &str) {
        for letter in text.chars() {
            self.press(letter);
        }
    }

    fn scroll(&self, x: f32, y: f32, by: f32) {
        self.send(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(x, y),
            delta_x: 0.0,
            delta_y: by,
        });
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
    }

    fn top_of(&self, label: &str) -> f32 {
        let mut found = ElementHandle::find_by_accessible_label(&self.window, label);
        let element = found.next().unwrap_or_else(|| panic!("no {label}"));
        element.absolute_position().y
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.take()
    }

    fn texts(&self) -> Vec<String> {
        self.with_role(AccessibleRole::Text)
            .iter()
            .filter_map(|text| text.accessible_label())
            .map(String::from)
            .collect()
    }

    fn with_role(&self, role: AccessibleRole) -> Vec<ElementHandle> {
        ElementQuery::from_root(&self.window)
            .match_accessible_role(role)
            .find_all()
    }

    fn built_rows(&self) -> Vec<ElementHandle> {
        self.with_role(AccessibleRole::ListItem)
    }
}

fn clips(count: usize) -> Vec<ClipRow> {
    (1..=count)
        .map(|n| ClipRow {
            age: "3".into(),
            age_unit: "m".into(),
            line: format!("clip {n}").into(),
            ..Default::default()
        })
        .collect()
}

#[test]
fn typing_searches() {
    let fixture = Fixture::new(clips(3));
    fixture.type_text("ab");
    assert_eq!(
        fixture.calls(),
        [Call::Search("a".into()), Call::Search("ab".into())]
    );
    assert_eq!(fixture.window.get_query(), "ab");
}

#[test]
fn enter_chooses_selected() {
    let fixture = Fixture::new(clips(3));
    fixture.press(Key::DownArrow);
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), [Call::Chosen(1, false)]);
}

#[test]
fn shift_enter_chooses_plain() {
    let fixture = Fixture::new(clips(3));
    fixture.send(WindowEvent::KeyPressed {
        text: Key::Shift.into(),
    });
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), [Call::Chosen(0, true)]);
}

#[test]
fn enter_does_nothing_without_a_clip() {
    let fixture = Fixture::new(Vec::new());
    fixture.press(Key::Return);
    fixture.press(Key::Delete);

    fixture
        .window
        .set_rows(ModelRc::new(VecModel::from(clips(2))));
    fixture.window.set_selected(2);
    fixture.press(Key::Return);
    fixture.press(Key::Delete);
    assert_eq!(fixture.calls(), []);
}

#[test]
fn arrows_stop_at_both_ends() {
    let fixture = Fixture::new(clips(3));
    fixture.press(Key::UpArrow);
    assert_eq!(fixture.window.get_selected(), 0);
    for _ in 0..5 {
        fixture.press(Key::DownArrow);
    }
    assert_eq!(fixture.window.get_selected(), 2);
}

#[test]
fn moving_the_selection_is_reported_once() {
    let fixture = Fixture::new(clips(3));
    let moves = Rc::new(RefCell::new(Vec::new()));
    let log = moves.clone();
    fixture
        .window
        .on_moved(move |index| log.borrow_mut().push(index));

    fixture.press(Key::DownArrow);
    fixture.press(Key::DownArrow);
    fixture.press(Key::DownArrow);
    assert_eq!(moves.take(), [1, 2]);
}

#[test]
fn esc_clears_then_dismisses() {
    let fixture = Fixture::new(clips(3));
    fixture.type_text("a");
    fixture.calls();

    fixture.press(Key::Escape);
    assert_eq!(fixture.calls(), [Call::Search(String::new())]);
    assert_eq!(fixture.window.get_query(), "");

    fixture.press(Key::Escape);
    assert_eq!(fixture.calls(), [Call::Dismissed]);
}

#[test]
fn delete_removes_selected() {
    let fixture = Fixture::new(clips(3));
    fixture.type_text("ab");
    fixture.calls();
    fixture.press(Key::Delete);
    assert_eq!(fixture.calls(), [Call::Removed(0)]);
}

#[test]
fn delete_edits_the_search_when_text_follows_the_cursor() {
    let fixture = Fixture::new(clips(3));
    fixture.type_text("a\u{e9}\u{4e16}b");
    fixture.press(Key::LeftArrow);
    fixture.press(Key::LeftArrow);
    fixture.calls();

    fixture.press(Key::Delete);
    assert_eq!(fixture.calls(), [Call::Search("a\u{e9}b".into())]);
    fixture.press(Key::Delete);
    assert_eq!(fixture.calls(), [Call::Search("a\u{e9}".into())]);
    fixture.press(Key::Delete);
    assert_eq!(fixture.calls(), [Call::Removed(0)]);
}

#[test]
fn holding_delete_removes_one_clip() {
    let fixture = Fixture::new(clips(3));
    let text = SharedString::from(Key::Delete);
    fixture.send(WindowEvent::KeyPressed { text: text.clone() });
    for _ in 0..5 {
        fixture.send(WindowEvent::KeyPressRepeated { text: text.clone() });
    }
    assert_eq!(fixture.calls(), [Call::Removed(0)]);
}

#[test]
fn tab_stays_in_the_search() {
    let fixture = Fixture::new(clips(3));
    fixture.press(Key::Tab);
    fixture.type_text("a");
    assert_eq!(fixture.calls(), [Call::Search("a".into())]);
}

#[test]
fn losing_focus_dismisses() {
    let fixture = Fixture::new(clips(3));
    fixture.send(WindowEvent::WindowActiveChanged(false));
    assert_eq!(fixture.calls(), [Call::Dismissed]);
}

#[test]
fn clicking_selects_and_double_clicking_chooses() {
    let fixture = Fixture::new(clips(3));
    let row = &fixture.built_rows()[1];
    row.mock_single_click(PointerEventButton::Left);
    assert_eq!(fixture.window.get_selected(), 1);
    assert_eq!(fixture.calls(), []);

    row.mock_single_click(PointerEventButton::Left);
    assert_eq!(fixture.calls(), [Call::Chosen(1, false)]);
}

#[test]
fn empty_history_says_so() {
    let fixture = Fixture::new(Vec::new());
    assert!(fixture.texts().contains(&"Nothing copied yet".into()));

    fixture.type_text("a");
    let texts = fixture.texts();
    assert!(texts.contains(&"No matches".into()));
    assert!(!texts.contains(&"Nothing copied yet".into()));
}

#[test]
fn footer_lists_the_keys_that_apply() {
    let fixture = Fixture::new(clips(1));
    for action in ["paste", "paste plain", "remove", "close"] {
        assert!(fixture.texts().contains(&action.into()), "{action}");
    }

    fixture.window.set_preview(PreviewData {
        kind: PreviewKind::Image,
        ..Default::default()
    });
    assert!(!fixture.texts().contains(&"paste plain".into()));

    fixture.type_text("a");
    assert!(fixture.texts().contains(&"clear search".into()));

    fixture.window.set_rows(ModelRc::default());
    let texts = fixture.texts();
    assert!(!texts.contains(&"paste".into()));
    assert!(!texts.contains(&"remove".into()));
}

#[test]
fn notice_takes_the_footer() {
    let fixture = Fixture::new(clips(1));
    fixture
        .window
        .set_notice("Copied. Paste it yourself.".into());
    let texts = fixture.texts();
    assert!(texts.contains(&"Copied. Paste it yourself.".into()));
    assert!(!texts.contains(&"remove".into()));
}

#[test]
fn only_visible_rows_are_built() {
    let fixture = Fixture::new(clips(1000));
    let built = fixture.built_rows().len();
    assert!((10..30).contains(&built), "{built} rows");
}

#[test]
fn selection_stays_in_view() {
    let fixture = Fixture::new(clips(1000));
    fixture.window.set_selected(700);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1));

    let height = fixture.window.window().size().height as f32;
    let row = fixture
        .built_rows()
        .into_iter()
        .find(|row| row.accessible_item_selected() == Some(true))
        .expect("the selected row is built");
    let top = row.absolute_position().y;
    assert!(top > 0.0 && top + row.size().height < height, "at {top}");
}

#[test]
fn new_rows_bring_the_selection_back_into_view() {
    let fixture = Fixture::new(clips(1000));
    let top = fixture.top_of("clip 1, 3m");
    fixture.scroll(100.0, 200.0, -5000.0);
    assert!(
        fixture
            .built_rows()
            .iter()
            .all(|row| row.accessible_item_index() != Some(0))
    );

    fixture
        .window
        .set_rows(ModelRc::new(VecModel::from(clips(900))));
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1));
    assert!((fixture.top_of("clip 1, 3m") - top).abs() <= 8.0);
}

#[test]
fn every_preview_starts_at_the_top() {
    let fixture = Fixture::new(clips(1));
    let long = |kind, name: &str| {
        let files = (0..200).map(|n| PreviewFile {
            name: format!("{name} {n}").into(),
            folder: "/tmp".into(),
        });
        PreviewData {
            kind,
            text: format!("{name}\n").repeat(200).into(),
            files: ModelRc::new(files.collect::<VecModel<_>>()),
            ..Default::default()
        }
    };
    let show = |preview| {
        fixture.window.set_preview(preview);
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1));
    };

    show(long(PreviewKind::Files, "old"));
    let top = fixture.top_of("old 0");
    let tenth = fixture.top_of("old 10");
    fixture.scroll(500.0, 200.0, -100.0);
    assert!(fixture.top_of("old 10") < tenth);
    show(long(PreviewKind::Files, "new"));
    assert_eq!(fixture.top_of("new 0"), top);

    show(long(PreviewKind::Prose, "old"));
    let top = fixture.top_of(&"old\n".repeat(200));
    fixture.scroll(500.0, 200.0, -300.0);
    assert!(fixture.top_of(&"old\n".repeat(200)) < top);
    show(long(PreviewKind::Prose, "new"));
    assert_eq!(fixture.top_of(&"new\n".repeat(200)), top);
}

#[test]
fn kept_clips_sit_under_one_divider() {
    let mut rows = clips(6);
    rows[2].pinned = true;
    rows[3].pinned = true;
    let fixture = Fixture::new(rows);

    let dividers: Vec<_> =
        ElementHandle::find_by_accessible_label(&fixture.window, "kept").collect();
    assert_eq!(dividers.len(), 1);

    let rows = fixture.built_rows();
    let divider = dividers[0].absolute_position().y;
    assert!(rows[1].absolute_position().y < divider);
    assert!(divider < rows[2].absolute_position().y);
}

#[test]
fn ages_end_before_the_text() {
    let mut rows = clips(3);
    rows[0].age = "now".into();
    rows[0].age_unit = "".into();
    let fixture = Fixture::new(rows);

    let ages = ElementHandle::find_by_element_id(&fixture.window, "Clip::age");
    let lines = ElementHandle::find_by_element_id(&fixture.window, "Clip::line");
    let mut checked = 0;
    for (age, line) in ages.zip(lines) {
        assert!(age.absolute_position().x + age.size().width < line.absolute_position().x);
        checked += 1;
    }
    assert_eq!(checked, 3);
}

#[test]
fn text_is_readable_in_both_themes() {
    let fixture = Fixture::new(clips(1));
    let theme = fixture.window.global::<Theme>();
    for scheme in [ColorScheme::Light, ColorScheme::Dark] {
        fixture.window.global::<Palette>().set_color_scheme(scheme);
        let dark = luminance(theme.get_surface()) < 0.2;
        assert_eq!(dark, scheme == ColorScheme::Dark);

        for (text, behind) in [
            (theme.get_text(), theme.get_surface()),
            (theme.get_text(), theme.get_hover()),
            (theme.get_quiet(), theme.get_surface()),
            (theme.get_quiet(), theme.get_hover()),
            (theme.get_on_accent(), theme.get_accent()),
        ] {
            let ratio = contrast(text, behind);
            assert!(ratio >= 4.5, "{text:?} on {behind:?} is {ratio:.2}");
        }
    }
}

/// Contrast ratio as WCAG 2 defines it.
fn contrast(a: Color, b: Color) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn luminance(colour: Color) -> f32 {
    let linear = |channel: u8| {
        let value = f32::from(channel) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(colour.red()) + 0.7152 * linear(colour.green()) + 0.0722 * linear(colour.blue())
}

#[test]
fn every_control_has_an_accessible_name() {
    let mut rows = clips(3);
    rows[2].pinned = true;
    let fixture = Fixture::new(rows);
    let previews = [
        PreviewKind::Nothing,
        PreviewKind::Prose,
        PreviewKind::Code,
        PreviewKind::Colour,
        PreviewKind::Image,
        PreviewKind::Files,
    ];

    assert_named(&fixture);
    for kind in previews {
        fixture.window.set_preview(PreviewData {
            kind,
            text: "text".into(),
            source: "Notes".into(),
            detail: "4 characters".into(),
            files: ModelRc::new(VecModel::from(vec![
                PreviewFile {
                    name: "a.txt".into(),
                    folder: "".into(),
                },
                PreviewFile {
                    name: "b.txt".into(),
                    folder: "/tmp".into(),
                },
            ])),
            ..Default::default()
        });
        for role in [AccessibleRole::TextInput, AccessibleRole::List] {
            assert!(!fixture.with_role(role).is_empty(), "no {role:?}");
        }
        assert_eq!(fixture.built_rows().len(), 3);

        assert_named(&fixture);
    }
}

fn assert_named(fixture: &Fixture) {
    for element in ElementQuery::from_root(&fixture.window).find_all() {
        let role = element.accessible_role().unwrap_or(AccessibleRole::None);
        let name = element.accessible_label().unwrap_or_default();
        assert!(
            role == AccessibleRole::None || !name.trim().is_empty(),
            "{role:?} {:?} without a name",
            element.id()
        );
    }
}
