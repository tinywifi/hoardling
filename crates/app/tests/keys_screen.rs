// The app is built without an edition of the Slint language, and so are its screens here. Slint warns
// about that with a deprecated constant.
#![allow(deprecated)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use hoardling::help::{self, Control};
use hoardling::hotkeys::{self, Hotkeys, Press, Refusal, Slot, Target};
use hoardling::keymap::{self, Keymap};
use hoardling::lang::Lang;
use hoardling::settings::{CommandHotkey, Settings};
use hoardling::settings_view;
use hoardling_core::ClipId;
use hoardling_sys::{Error, HotkeyProblem};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery, mock_elapsed_time};
use slint::language::ColorScheme;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Key, Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{
    ComponentHandle, LogicalPosition, Model, PhysicalSize, PlatformError, Rgb8Pixel, SharedString,
    VecModel,
};

slint::slint! {
    import { Theme } from "../ui/theme.slint";
    import { Describe, Descriptions, Help } from "../ui/describe.slint";
    import { KeyList, KeyRow, KeyWords, KeysScreen } from "../ui/keys.slint";

    export { Describe, Help, KeyList, KeyRow, KeyWords, Theme }

    export component Frame inherits Window {
        out property <bool> recording: screen.recording;
        out property <bool> can-remove: screen.can-remove;
        out property <bool> can-reset: screen.can-reset;

        public function open() { screen.open(); }

        preferred-width: 720px;
        preferred-height: 360px;
        background: Theme.surface;
        default-font-size: Theme.body;

        Descriptions {
            screen := KeysScreen { }
        }
    }
}

// What the feature task copies from here on: how the global is filled and what each callback does.

#[derive(Default)]
struct System {
    refused: RefCell<BTreeMap<String, HotkeyProblem>>,
}

impl hotkeys::System for System {
    fn set_hotkey(&self, _: u32, keys: &str) -> Result<(), Error> {
        match self.refused.borrow().get(keys) {
            Some(why) => Err(Error::Hotkey(keys.into(), *why)),
            None => Ok(()),
        }
    }

    fn clear_hotkey(&self, _: u32) -> Result<(), Error> {
        Ok(())
    }
}

struct App {
    lang: Lang,
    system: System,
    table: Hotkeys,
    keymap: Keymap,
    settings: Settings,
    clips: Vec<(ClipId, String, String)>,
    groups: Vec<(i64, String, String)>,
    /// The keys that would complete the press that is held.
    held: Option<String>,
    /// The keys that another row has, and that were offered to be taken over.
    offered: Option<String>,
}

const BUFFERS: [&str; 6] = [
    "buffer-copy:1",
    "buffer-copy:2",
    "buffer-copy:3",
    "buffer-paste:1",
    "buffer-paste:2",
    "buffer-paste:3",
];

fn words(lang: &Lang) -> KeyWords {
    let say = |key: &str| SharedString::from(lang.say(key, &[]));
    KeyWords {
        list: say("keys.list"),
        press: say("keys.press"),
        remove: say("keys.remove"),
        standard: say("keys.standard"),
        cancel: say("keys.cancel"),
        replace: say("keys.replace"),
        none: say("keys.none"),
        empty: say("keys.empty"),
    }
}

impl App {
    fn command_help(&self, id: &str) -> Help {
        let command = id.split(':').next().unwrap_or(id);
        let description = help::entry(command).map(|entry| self.lang.text(entry));
        Help {
            label: hotkeys::command_name(id, &self.lang)
                .unwrap_or_else(|| id.into())
                .into(),
            description: description.unwrap_or_default().into(),
            cost: "".into(),
        }
    }

    fn named(&self, label: &str) -> Help {
        Help {
            label: label.into(),
            ..Help::default()
        }
    }

    fn global_row(&self, id: String, help: Help, target: &Target) -> KeyRow {
        let keys = self.table.keys(target);
        let shown = keys.map(|keys| hotkeys::name(keys, |_| None));
        let problems = self.table.problems();
        let problem = problems.iter().find(|problem| problem.target == *target);
        // A warning comes from the key itself, so it is still there after any change.
        let warning = keys.and_then(|keys| keymap::global_hotkey(keys).ok()?.warning);
        let note = match (problem, warning) {
            (Some(problem), _) => problem.why.sentence(&self.lang),
            (None, Some(warning)) => settings_view::hotkey_warning(warning, &self.lang),
            (None, None) => String::new(),
        };
        let standard = Settings::default().hotkey;
        KeyRow {
            id: id.into(),
            section: "".into(),
            help,
            key: shown.unwrap_or_default().into(),
            changed: *target == Target::Window && keys != Some(standard.as_str()),
            note: note.into(),
            broken: problem.is_some(),
        }
    }

    fn window_row(&self, id: &str) -> KeyRow {
        let chord = self.keymap.chord(id);
        let shown = (!chord.is_empty()).then(|| hotkeys::name(chord, |_| None));
        KeyRow {
            id: format!("window/{id}").into(),
            section: "".into(),
            help: self.command_help(id),
            key: shown.unwrap_or_default().into(),
            changed: chord != Keymap::default().chord(id),
            note: "".into(),
            broken: false,
        }
    }

    /// Every row that has or can have a key, narrowed by what was typed.
    fn rows(&self, typed: &str) -> Vec<KeyRow> {
        let mut everywhere = vec![self.global_row(
            "global/window".into(),
            self.named(&self.lang.say("keys.window", &[])),
            &Target::Window,
        )];
        let mut commands: Vec<String> = ["pause", "skip-next"]
            .iter()
            .chain(&BUFFERS)
            .map(ToString::to_string)
            .collect();
        for hotkey in &self.settings.command_hotkeys {
            if !commands.contains(&hotkey.command) {
                commands.push(hotkey.command.clone());
            }
        }
        for id in &commands {
            everywhere.push(self.global_row(
                format!("global/command/{id}"),
                self.command_help(id),
                &Target::Command(id.clone()),
            ));
        }
        let mut own = Vec::new();
        for (id, title, _) in &self.clips {
            let label = self.lang.say("keys.clip", &[("title", title)]);
            let target = Target::Clip(*id);
            own.push(self.global_row(format!("global/clip/{}", id.0), self.named(&label), &target));
        }
        for (id, name, _) in &self.groups {
            let label = self.lang.say("keys.group", &[("name", name)]);
            let target = Target::Group(*id);
            own.push(self.global_row(format!("global/group/{id}"), self.named(&label), &target));
        }
        let listed = help::ALL.iter().filter(|entry| {
            entry.control == Control::None
                && entry.area != help::Area::CommandLine
                && !entry.id.starts_with("buffer-")
        });
        let window = listed.clone().map(|entry| self.window_row(entry.id));
        let more = listed
            .filter(|entry| !commands.iter().any(|id| id == entry.id))
            .map(|entry| {
                let target = Target::Command(entry.id.into());
                self.global_row(
                    format!("global/command/{}", entry.id),
                    self.command_help(entry.id),
                    &target,
                )
            });

        let typed = typed.to_lowercase();
        let fits = |row: &KeyRow| {
            row.help.label.to_lowercase().contains(&typed)
                || row.key.to_lowercase().contains(&typed)
        };
        let mut rows = Vec::new();
        for (heading, section) in [
            ("keys.everywhere", everywhere),
            ("keys.clips", own),
            ("keys.in-window", window.collect()),
            ("keys.more", more.collect()),
        ] {
            let at = rows.len();
            rows.extend(section.into_iter().filter(|row| fits(row)));
            if let Some(first) = rows.get_mut(at) {
                first.section = self.lang.say(heading, &[]).into();
            }
        }
        rows
    }

    fn wanted(&self) -> Vec<(Target, String)> {
        let clips = self.clips.iter();
        let clips = clips.map(|(id, _, keys)| (Target::Clip(*id), keys.clone()));
        let groups = self.groups.iter();
        let groups = groups.map(|(id, _, keys)| (Target::Group(*id), keys.clone()));
        hotkeys::wanted(&self.settings, clips.chain(groups))
    }

    fn target(&self, id: &str) -> Option<Target> {
        let rest = id.strip_prefix("global/")?;
        match rest.split_once('/') {
            None => Some(Target::Window),
            Some(("command", id)) => Some(Target::Command(id.into())),
            Some(("clip", id)) => id.parse().ok().map(ClipId).map(Target::Clip),
            Some(("group", id)) => id.parse().ok().map(Target::Group),
            Some(_) => None,
        }
    }

    /// Sets the key of a row. With `replace` the rows that have it lose it.
    fn take(&mut self, id: &str, chord: &str, replace: bool) -> Result<(), Refusal> {
        let slot = match self.target(id) {
            Some(target) => Slot::Hotkey(target),
            None => Slot::Window(id.strip_prefix("window/").unwrap_or(id).into()),
        };
        let keymap = &mut self.keymap;
        let set = self
            .table
            .assign(&self.system, keymap, &slot, chord, replace);
        set.map(drop)
    }

    fn remove(&mut self, id: &str) {
        match self.target(id) {
            Some(target) => {
                self.table.remove(&self.system, &target);
            }
            None => {
                let command = id.strip_prefix("window/").unwrap_or(id);
                let _ = self.keymap.bind(command, None);
            }
        }
    }

    fn reset(&mut self, id: &str) {
        match self.target(id) {
            Some(target) => {
                let standard = Settings::default().hotkey;
                let _ = self.table.set(&self.system, target, &standard);
            }
            None => {
                let command = id.strip_prefix("window/").unwrap_or(id);
                let standard = Keymap::default();
                let standard = standard.chord(command);
                let standard = (!standard.is_empty()).then_some(standard);
                let _ = self.keymap.bind(command, standard);
            }
        }
    }
}

/// Changes the rows in place, so that the focus stays. The marked row keeps its id.
fn refill(frame: &Frame, app: &App, model: &VecModel<KeyRow>) {
    let list = frame.global::<KeyList>();
    let marked = model.row_data(list.get_current() as usize);
    let rows = app.rows(&list.get_typed());
    let current = marked.and_then(|marked| rows.iter().position(|row| row.id == marked.id));
    model.set_vec(rows);
    list.set_current(current.map_or(0, |at| at as i32));
}

/// Opens the recorder in a row.
fn start(frame: &Frame, app: &App, id: &str) {
    let list = frame.global::<KeyList>();
    let mut message = app.lang.say("keys.how", &[]);
    if id.starts_with("global/") {
        let both = if cfg!(target_os = "macos") {
            "keys.both-sides-mac"
        } else {
            "keys.both-sides"
        };
        message = format!("{message} {}", app.lang.say(both, &[]));
    }
    list.set_recording(id.into());
    list.set_replaceable(false);
    list.set_pressed("".into());
    list.set_message(message.into());
    list.set_refused(false);
}

fn stop(frame: &Frame, app: &mut App) {
    app.held = None;
    app.offered = None;
    frame.global::<KeyList>().set_recording("".into());
}

fn say_refused(frame: &Frame, sentence: &str) {
    let list = frame.global::<KeyList>();
    list.set_replaceable(false);
    list.set_message(sentence.into());
    list.set_refused(true);
}

/// A key goes down while the recorder is open. The frame takes it from winit before Slint sees it.
fn press(frame: &Frame, app: &mut App, press: Press) {
    let list = frame.global::<KeyList>();
    let bare = !press.ctrl && !press.alt && !press.shift && !press.meta;
    if press.code == "Escape" && bare {
        return stop(frame, app);
    }
    app.held = None;
    let id = list.get_recording();
    let recorded = match id.strip_prefix("window/") {
        Some(command) => hotkeys::record_window(command, press),
        None => hotkeys::record(press),
    };
    // Only modifiers are down.
    let Some(recorded) = recorded else {
        let held = [
            (press.ctrl, "Ctrl"),
            (press.alt, "Alt"),
            (press.shift, "Shift"),
            (press.meta, "Cmd"),
        ];
        let held: Vec<_> = held.iter().filter(|h| h.0).map(|h| h.1).collect();
        list.set_pressed(hotkeys::name(&held.join("+"), |_| None).into());
        return;
    };
    match recorded {
        Ok(recorded) => {
            list.set_pressed(recorded.name.into());
            list.set_refused(false);
            app.held = Some(recorded.chord);
        }
        Err(why) => {
            list.set_pressed("".into());
            say_refused(frame, &why.sentence(&app.lang));
        }
    }
}

/// The key that was held is let go.
fn release(frame: &Frame, app: &mut App, model: &VecModel<KeyRow>) {
    let Some(chord) = app.held.take() else {
        return;
    };
    let replace = app.offered.as_ref() == Some(&chord);
    set(frame, app, model, chord, replace);
}

fn set(frame: &Frame, app: &mut App, model: &VecModel<KeyRow>, chord: String, replace: bool) {
    let list = frame.global::<KeyList>();
    let id = list.get_recording();
    match app.take(&id, &chord, replace) {
        Ok(()) => {
            stop(frame, app);
            refill(frame, app, model);
        }
        Err(why) => {
            let offer = why.offer(&app.lang);
            app.offered = offer.is_some().then_some(chord);
            say_refused(frame, &offer.unwrap_or_else(|| why.sentence(&app.lang)));
            list.set_replaceable(app.offered.is_some());
        }
    }
}

fn connect(frame: &Frame, app: &Rc<RefCell<App>>, model: &Rc<VecModel<KeyRow>>) {
    let list = frame.global::<KeyList>();
    list.set_words(words(&app.borrow().lang));
    model.set_vec(app.borrow().rows(""));
    list.set_rows(model.clone().into());

    let (weak, a, m) = (frame.as_weak(), app.clone(), model.clone());
    list.on_search(move |_| refill(&weak.unwrap(), &a.borrow(), &m));
    let (weak, a) = (frame.as_weak(), app.clone());
    list.on_record(move |id| start(&weak.unwrap(), &a.borrow(), &id));
    let (weak, a, m) = (frame.as_weak(), app.clone(), model.clone());
    list.on_replace(move || {
        let mut app = a.borrow_mut();
        if let Some(chord) = app.offered.clone() {
            set(&weak.unwrap(), &mut app, &m, chord, true);
        }
    });
    let (weak, a) = (frame.as_weak(), app.clone());
    list.on_cancel(move || stop(&weak.unwrap(), &mut a.borrow_mut()));
    let (weak, a, m) = (frame.as_weak(), app.clone(), model.clone());
    list.on_remove(move |id, _| {
        a.borrow_mut().remove(&id);
        refill(&weak.unwrap(), &a.borrow(), &m);
    });
    let (weak, a, m) = (frame.as_weak(), app.clone(), model.clone());
    list.on_reset(move |id| {
        a.borrow_mut().reset(&id);
        refill(&weak.unwrap(), &a.borrow(), &m);
    });
}

// What the tests and the pictures need.

fn app(language: &str) -> App {
    let settings = Settings {
        command_hotkeys: vec![
            CommandHotkey {
                command: "pause".into(),
                keys: "Ctrl+Alt+P".into(),
            },
            CommandHotkey {
                command: "buffer-copy:1".into(),
                keys: "Ctrl+Shift+F1".into(),
            },
            CommandHotkey {
                command: "buffer-paste:1".into(),
                keys: "Ctrl+Shift+F2".into(),
            },
        ],
        ..Settings::default()
    };
    let mut app = App {
        lang: Lang::new(language, &[]),
        system: System::default(),
        table: Hotkeys::default(),
        keymap: Keymap::default(),
        settings,
        clips: vec![(
            ClipId(7),
            "Best regards, Mira Holub".into(),
            "Ctrl+Shift+F5".into(),
        )],
        groups: vec![(3, "Invoices".into(), "Ctrl+Shift+F6".into())],
        held: None,
        offered: None,
    };
    let wanted = app.wanted();
    app.table.fill(&app.system, &wanted);
    app
}

struct Fixture {
    frame: Frame,
    app: Rc<RefCell<App>>,
    model: Rc<VecModel<KeyRow>>,
    removed: Rc<RefCell<Vec<(String, String)>>>,
}

impl Fixture {
    fn new() -> Self {
        i_slint_backend_testing::init_no_event_loop();
        Self::on_this_platform("en")
    }

    fn on_this_platform(language: &str) -> Self {
        let frame = Frame::new().unwrap();
        let app = Rc::new(RefCell::new(app(language)));
        let model = Rc::new(VecModel::default());
        connect(&frame, &app, &model);
        frame.show().unwrap();
        let fixture = Fixture {
            frame,
            app,
            model,
            removed: Rc::default(),
        };
        fixture.send(WindowEvent::WindowActiveChanged(true));
        fixture.frame.invoke_open();
        wait(1);
        fixture
    }

    fn list(&self) -> KeyList<'_> {
        self.frame.global::<KeyList>()
    }

    fn send(&self, event: WindowEvent) {
        self.frame.window().dispatch_event(event);
        wait(1);
    }

    fn press(&self, key: impl Into<SharedString>) {
        let text = key.into();
        self.send(WindowEvent::KeyPressed { text: text.clone() });
        self.send(WindowEvent::KeyReleased { text });
    }

    fn with(&self, held: Key, key: impl Into<SharedString>) {
        self.send(WindowEvent::KeyPressed { text: held.into() });
        self.press(key);
        self.send(WindowEvent::KeyReleased { text: held.into() });
    }

    fn record(&self, code: &str, ctrl: bool, alt: bool, shift: bool) {
        let virtual_key = None;
        let chord = Press {
            code,
            virtual_key,
            ctrl,
            alt,
            shift,
            ..Press::default()
        };
        press(&self.frame, &mut self.app.borrow_mut(), chord);
    }

    fn release(&self) {
        release(&self.frame, &mut self.app.borrow_mut(), &self.model);
        wait(1);
    }

    fn marked(&self) -> KeyRow {
        let current = self.list().get_current() as usize;
        self.model.row_data(current).unwrap()
    }

    /// Marks a row with the arrow keys.
    fn go_to(&self, id: &str) {
        let at = self.model.iter().position(|row| row.id == id).unwrap();
        self.press(Key::Home);
        for _ in 0..at {
            self.press(Key::DownArrow);
        }
        assert_eq!(self.marked().id, id);
    }

    fn key(&self, id: &str) -> String {
        let row = self.model.iter().find(|row| row.id == id).unwrap();
        row.key.into()
    }

    fn rows_in_view(&self) -> Vec<ElementHandle> {
        ElementQuery::from_root(&self.frame)
            .match_accessible_role(AccessibleRole::ListItem)
            .find_all()
    }

    fn note_removals(&self) {
        let removed = self.removed.clone();
        self.list().on_remove(move |id, was| {
            removed.borrow_mut().push((id.into(), was.into()));
        });
    }
}

fn wait(millis: u64) {
    mock_elapsed_time(Duration::from_millis(millis));
}

#[test]
fn the_keyboard_records_removes_and_goes_back() {
    let fixture = Fixture::new();
    fixture.press(Key::DownArrow);
    assert_eq!(fixture.marked().id, "global/command/pause");
    fixture.press(Key::Return);
    assert_eq!(fixture.list().get_recording(), "global/command/pause");
    assert!(fixture.frame.get_recording());

    // Neither Tab nor the arrows nor Delete act on anything while it records.
    fixture.press(Key::Tab);
    fixture.press(Key::DownArrow);
    fixture.press(Key::Delete);
    assert_eq!(fixture.list().get_recording(), "global/command/pause");
    assert_eq!(fixture.marked().id, "global/command/pause");
    assert_eq!(fixture.key("global/command/pause"), "Ctrl+Alt+P");

    fixture.press(Key::Escape);
    assert_eq!(fixture.list().get_recording(), "");
    assert_eq!(fixture.key("global/command/pause"), "Ctrl+Alt+P");

    fixture.press(Key::Delete);
    assert_eq!(fixture.key("global/command/pause"), "");
    assert!(!fixture.frame.get_can_remove());

    fixture.go_to("window/paste");
    fixture.press(Key::Delete);
    assert_eq!(fixture.key("window/paste"), "");
    assert!(fixture.frame.get_can_reset());
    fixture.with(Key::Control, "r");
    assert_eq!(fixture.key("window/paste"), "Enter");
    assert!(!fixture.frame.get_can_reset());

    fixture.press(Key::End);
    assert_eq!(
        fixture.list().get_current() as usize,
        fixture.model.row_count() - 1
    );
    fixture.press(Key::Home);
    assert_eq!(fixture.marked().id, "global/window");
}

#[test]
fn the_recorder_shows_what_is_held_and_takes_it_on_release() {
    let fixture = Fixture::new();
    fixture.go_to("global/command/skip-next");
    fixture.press(Key::Return);
    fixture.record("ControlLeft", true, false, false);
    assert_eq!(
        fixture.list().get_pressed(),
        hotkeys::name("Ctrl", |_| None)
    );
    fixture.record("F13", true, false, true);
    assert_eq!(
        fixture.list().get_pressed(),
        hotkeys::name("Ctrl+Shift+F13", |_| None)
    );
    assert_eq!(fixture.key("global/command/skip-next"), "");
    fixture.release();
    assert_eq!(fixture.list().get_recording(), "");
    assert_ne!(fixture.key("global/command/skip-next"), "");
    assert_eq!(fixture.marked().id, "global/command/skip-next");
}

#[test]
fn a_refused_key_says_why_and_the_recorder_stays() {
    let fixture = Fixture::new();
    fixture.go_to("global/command/skip-next");
    fixture.press(Key::Return);

    // Taken by another command, which is named.
    fixture.record("KeyP", true, true, false);
    fixture.release();
    assert!(fixture.list().get_refused());
    let message = fixture.list().get_message();
    assert!(message.contains("Pause recording"), "{message}");

    // Refused by the system.
    let taken = "Ctrl+Shift+J".to_string();
    let why = HotkeyProblem::Reserved;
    fixture
        .app
        .borrow()
        .system
        .refused
        .borrow_mut()
        .insert(taken, why);
    fixture.record("KeyJ", true, false, true);
    fixture.release();
    assert!(
        fixture
            .list()
            .get_message()
            .contains("reserved by the system")
    );
    assert_eq!(fixture.list().get_recording(), "global/command/skip-next");

    // Needed in other apps.
    fixture.record("Tab", false, false, false);
    assert!(
        fixture
            .list()
            .get_message()
            .contains("needed in other apps")
    );
    fixture.record("Escape", false, false, false);
    assert_eq!(fixture.list().get_recording(), "");
}

#[test]
fn a_character_of_altgr_stays_warned_about_after_the_list_changes() {
    let fixture = Fixture::new();
    fixture.go_to("global/command/skip-next");
    fixture.press(Key::Return);
    fixture.record("KeyE", true, true, false);
    fixture.release();
    let warned = !cfg!(target_os = "macos");
    assert_eq!(fixture.marked().note.contains("AltGr"), warned);
    fixture.list().set_typed("skip".into());
    wait(1);
    fixture.list().set_typed("".into());
    wait(1);
    fixture.go_to("global/command/skip-next");
    assert_eq!(fixture.marked().note.contains("AltGr"), warned);
}

#[test]
fn keys_of_the_window_take_escape_with_a_modifier_and_name_the_holder() {
    let fixture = Fixture::new();
    fixture.go_to("window/preview");
    fixture.press(Key::Return);
    fixture.record("Enter", false, false, false);
    fixture.release();
    // Enter pastes, so no other command can have it.
    assert!(fixture.list().get_message().contains("Enter only pastes"));
    fixture.record("K", true, false, false);
    fixture.release();
    assert!(fixture.list().get_message().contains("already used"));
    fixture.record("Escape", false, false, true);
    fixture.release();
    assert_eq!(fixture.key("window/preview"), "Shift+Escape");
}

fn replace_the_taken_key(by_word: bool) {
    let fixture = Fixture::new();
    let keys = fixture.key("global/window");
    fixture.go_to("global/command/skip-next");
    fixture.press(Key::Return);
    let again = |fixture: &Fixture| {
        fixture.record("V", false, true, true);
        fixture.release();
    };
    again(&fixture);
    assert!(fixture.list().get_replaceable());
    assert!(fixture.list().get_message().contains("replace"));
    assert_eq!(fixture.key("global/window"), keys);
    if by_word {
        let word = words(&fixture.app.borrow().lang).replace;
        ElementHandle::find_by_accessible_label(&fixture.frame, &word)
            .next()
            .unwrap()
            .invoke_accessible_default_action();
        wait(1);
    } else {
        again(&fixture);
    }
    assert_eq!(fixture.list().get_recording(), "");
    assert_eq!(fixture.key("global/command/skip-next"), keys);
    assert_eq!(fixture.key("global/window"), "");
}

#[test]
fn a_taken_key_is_replaced_by_pressing_it_again() {
    replace_the_taken_key(false);
}

#[test]
fn a_taken_key_is_replaced_with_the_word() {
    replace_the_taken_key(true);
}

#[test]
fn clips_and_groups_have_a_section_of_their_own() {
    let fixture = Fixture::new();
    let heading = fixture.app.borrow().lang.say("keys.clips", &[]);
    let first = fixture
        .model
        .iter()
        .find(|row| row.section == heading.as_str())
        .unwrap();
    assert!(first.id.starts_with("global/clip/"), "{}", first.id);
}

#[test]
fn what_is_typed_narrows_the_list_and_the_marked_row_keeps_its_id() {
    let fixture = Fixture::new();
    let all = fixture.model.row_count();
    fixture.list().set_typed("buffer".into());
    wait(1);
    assert!(fixture.model.row_count() < all);
    assert_eq!(fixture.model.row_count(), 6);
    fixture.list().set_typed("nothing like this".into());
    wait(1);
    assert_eq!(fixture.model.row_count(), 0);
    let empty = words(&fixture.app.borrow().lang).empty;
    assert_eq!(
        ElementHandle::find_by_accessible_label(&fixture.frame, &empty).count(),
        1
    );
    fixture.list().set_typed("".into());
    wait(1);
    assert_eq!(fixture.model.row_count(), all);
    // The focus stayed through every change.
    fixture.press(Key::DownArrow);
    assert_eq!(fixture.list().get_current(), 1);

    // A row that went in front of the marked one does not move the mark to another command.
    fixture.go_to("window/delete");
    fixture
        .app
        .borrow_mut()
        .groups
        .push((9, "Recipes".into(), "Ctrl+Alt+R".into()));
    refill(&fixture.frame, &fixture.app.borrow(), &fixture.model);
    wait(1);
    assert_eq!(fixture.marked().id, "window/delete");
    fixture.note_removals();
    fixture.press(Key::Delete);
    assert_eq!(fixture.removed.borrow()[0].0, "window/delete");
}

#[test]
fn the_mouse_records_and_the_words_under_the_pointer_work() {
    let fixture = Fixture::new();
    fixture.note_removals();
    let row = &fixture.rows_in_view()[1];
    let (at, size) = (row.absolute_position(), row.size());
    let position = LogicalPosition::new(at.x + 80.0, at.y + size.height / 2.0);
    fixture.send(WindowEvent::PointerMoved { position });
    let remove = words(&fixture.app.borrow().lang).remove;
    let word = ElementHandle::find_by_accessible_label(&fixture.frame, &remove)
        .next()
        .unwrap();
    let (at, size) = (word.absolute_position(), word.size());
    let position = LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0);
    let button = PointerEventButton::Left;
    fixture.send(WindowEvent::PointerMoved { position });
    fixture.send(WindowEvent::PointerPressed { position, button });
    fixture.send(WindowEvent::PointerReleased { position, button });
    assert_eq!(fixture.removed.borrow()[0].0, "global/command/pause");

    // A click on the keys themselves records in their place.
    let right = LogicalPosition::new(720.0 - 40.0, row_middle(&fixture, 0));
    fixture.send(WindowEvent::PointerMoved { position: right });
    fixture.send(WindowEvent::PointerPressed {
        position: right,
        button,
    });
    fixture.send(WindowEvent::PointerReleased {
        position: right,
        button,
    });
    assert_eq!(fixture.list().get_recording(), "global/window");
}

fn row_middle(fixture: &Fixture, index: usize) -> f32 {
    let row = &fixture.rows_in_view()[index];
    row.absolute_position().y + row.size().height / 2.0
}

#[test]
fn a_screen_reader_gets_names_states_and_descriptions() {
    let fixture = Fixture::new();
    let list = ElementQuery::from_root(&fixture.frame)
        .match_accessible_role(AccessibleRole::List)
        .find_first()
        .unwrap();
    assert_eq!(list.accessible_label().unwrap(), "Keys");
    assert_eq!(
        list.accessible_item_count(),
        Some(fixture.model.row_count())
    );
    let rows = fixture.rows_in_view();
    assert_eq!(
        rows[0].accessible_label().unwrap(),
        "Open the window, Alt+Shift+V"
    );
    assert_eq!(rows[0].accessible_item_selected(), Some(true));
    assert_eq!(rows[1].accessible_item_selected(), Some(false));
    let pause = help::entry("pause").unwrap().text;
    // Outside macOS the key of pause is a character with AltGr, and the warning is read with it.
    let described = rows[1].accessible_description().unwrap();
    assert!(described.starts_with(pause), "{described}");
    assert!(rows[2].accessible_label().unwrap().ends_with(", no key"));
    rows[1].invoke_accessible_default_action();
    wait(1);
    assert_eq!(fixture.list().get_recording(), "global/command/pause");
}

#[test]
fn only_the_rows_in_view_are_built_and_long_words_keep_their_height() {
    let fixture = Fixture::new();
    let row = fixture.model.row_data(0).unwrap();
    let rows: Vec<KeyRow> = (0..10_000)
        .map(|at| {
            let mut row = row.clone();
            row.id = format!("global/clip/{at}").into();
            row.help.label = "A label that goes on and on ".repeat(10).into();
            row
        })
        .collect();
    fixture.model.set_vec(rows);
    wait(1);
    let shown = fixture.rows_in_view();
    assert!(shown.len() < 30, "{}", shown.len());
    assert!(shown.iter().all(|row| row.size().height == 28.0));
    fixture.press(Key::End);
    assert_eq!(fixture.list().get_current(), 9999);
    assert!(fixture.rows_in_view().len() < 30);
}

struct Screen(Rc<MinimalSoftwareWindow>);

impl Platform for Screen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
}

fn save(screen: &MinimalSoftwareWindow, path: std::path::PathBuf) {
    slint::platform::update_timers_and_animations();
    screen.request_redraw();
    let size = screen.size();
    let mut pixels = vec![Rgb8Pixel::default(); (size.width * size.height) as usize];
    screen.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, size.width as usize);
    });
    let bytes: Vec<u8> = pixels.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    let file = std::fs::File::create(path).unwrap();
    let mut picture = png::Encoder::new(file, size.width, size.height);
    picture.set_color(png::ColorType::Rgb);
    let mut picture = picture.write_header().unwrap();
    picture.write_image_data(&bytes).unwrap();
}

/// PICTURES=<folder> cargo test -p hoardling --test keys_screen -- --ignored
#[test]
#[ignore = "draws pictures for a person to look at"]
fn pictures() {
    let folder = std::path::PathBuf::from(std::env::var_os("PICTURES").expect("PICTURES is set"));
    std::fs::create_dir_all(&folder).unwrap();
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Screen(screen.clone()))).unwrap();

    type Set = fn(&Fixture);
    let states: [(&str, &str, u32, u32, Set); 11] = [
        ("clips", "en", 720, 360, |f| f.go_to("global/group/3")),
        ("rest", "en", 720, 360, |_| ()),
        ("window-keys", "en", 720, 360, |f| f.go_to("window/paste")),
        ("hover", "en", 720, 360, |f| {
            let y = row_middle(f, 1);
            let position = LogicalPosition::new(200.0, y);
            f.send(WindowEvent::PointerMoved { position });
            wait(600);
        }),
        ("recording", "en", 720, 360, |f| {
            f.go_to("global/command/pause");
            f.press(Key::Return);
            f.record("ControlLeft", true, false, false);
        }),
        ("taken", "en", 720, 360, |f| {
            f.go_to("global/command/skip-next");
            f.press(Key::Return);
            f.record("KeyP", true, true, false);
            f.release();
        }),
        ("altgr", "en", 720, 360, |f| {
            f.go_to("global/command/skip-next");
            f.press(Key::Return);
            f.record("KeyE", true, true, false);
            f.release();
        }),
        ("searched", "en", 720, 360, |f| {
            f.list().set_typed("paste".into());
            wait(1);
        }),
        ("empty", "en", 720, 360, |f| {
            f.list().set_typed("zz".into());
            wait(1);
        }),
        ("german-narrow", "de", 480, 180, |f| {
            f.go_to("global/command/skip-next");
            f.press(Key::Return);
            f.record("KeyP", true, true, false);
            f.release();
        }),
        ("german", "de", 720, 360, |f| {
            f.go_to("global/command/buffer-copy:2")
        }),
    ];
    for (theme, scheme) in [("light", ColorScheme::Light), ("dark", ColorScheme::Dark)] {
        for scale in [1, 2] {
            for (name, language, width, height, set) in states {
                let fixture = Fixture::on_this_platform(language);
                let scale_factor = scale as f32;
                fixture.send(WindowEvent::ScaleFactorChanged { scale_factor });
                screen.set_size(PhysicalSize::new(width * scale, height * scale));
                fixture.frame.global::<Theme>().set_wanted(scheme);
                wait(1);
                set(&fixture);
                wait(1);
                save(
                    &screen,
                    folder.join(format!("{name}-{theme}-{scale}00.png")),
                );
            }
        }
    }
}
