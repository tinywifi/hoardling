// The app is built without an edition of the Slint language, and so are its screens here. Slint warns
// about that with a deprecated constant.
#![allow(deprecated)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use hoardling::help::{self, Control};
use hoardling::hotkeys::{self, Hotkeys, Press, Target};
use hoardling::keymap::{self, Keymap};
use hoardling::lang::Lang;
use hoardling::settings::{CommandHotkey, Settings};
use hoardling_core::ClipId;
use hoardling_sys::{Error, HotkeyProblem};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery, mock_elapsed_time};
use slint::language::ColorScheme;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Key, Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{
    ComponentHandle, LogicalPosition, Model, ModelRc, PhysicalSize, PlatformError, Rgb8Pixel,
    SharedString, VecModel,
};

slint::slint! {
    import { Theme } from "../ui/theme.slint";
    import { Describe, Descriptions, Help } from "../ui/describe.slint";
    import { KeyList, KeyRow, KeyWords, KeysScreen } from "../ui/keys.slint";

    export { Describe, Help, KeyList, KeyRow, KeyWords, Theme }

    export component Frame inherits Window {
        out property <bool> recording: screen.recording;
        out property <bool> can-add: screen.can-add;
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
        add: say("keys.add"),
        remove: say("keys.remove"),
        standard: say("keys.standard"),
        cancel: say("keys.cancel"),
        none: say("keys.none"),
        empty: say("keys.empty"),
    }
}

fn names(names: &[String]) -> ModelRc<SharedString> {
    let names: Vec<SharedString> = names.iter().map(|name| name.as_str().into()).collect();
    ModelRc::new(VecModel::from(names))
}

impl App {
    fn command_help(&self, id: &str) -> Help {
        let (command, which) = id.split_once(':').unwrap_or((id, ""));
        let Some(entry) = help::entry(command) else {
            return Help {
                label: id.into(),
                ..Help::default()
            };
        };
        let label = self.lang.label(entry);
        let label = if which.is_empty() {
            label.to_string()
        } else {
            label
                .replace("1, 2 or 3", which)
                .replace("1, 2 oder 3", which)
        };
        Help {
            label: label.into(),
            description: self.lang.text(entry).into(),
            cost: "".into(),
        }
    }

    fn named(&self, label: &str) -> Help {
        Help {
            label: label.into(),
            ..Help::default()
        }
    }

    fn holder(&self, target: &Target) -> String {
        let say = |key: &str| self.lang.say(key, &[]);
        match target {
            Target::Window => say("keys.holder.window"),
            Target::Clip(_) => say("keys.holder.clip"),
            Target::Group(_) => say("keys.holder.group"),
            Target::Command(id) => {
                let label = self.command_help(id).label;
                self.lang
                    .say("keys.holder.command", &[("name", label.as_str())])
            }
        }
    }

    fn global_row(&self, id: String, help: Help, target: &Target) -> KeyRow {
        let keys = self.table.keys(target);
        let shown = keys.map(|keys| vec![hotkeys::name(keys, |_| None)]);
        let note = self.table.problems();
        let note = note.iter().find(|problem| problem.target == *target);
        let standard = Settings::default().hotkey;
        KeyRow {
            id: id.into(),
            section: "".into(),
            help,
            keys: names(&shown.unwrap_or_default()),
            changed: *target == Target::Window && keys != Some(standard.as_str()),
            note: note.map_or("", |problem| &problem.sentence).into(),
        }
    }

    fn window_row(&self, id: &str) -> KeyRow {
        let chord = self.keymap.chord(id);
        let shown: Vec<String> = (!chord.is_empty())
            .then(|| hotkeys::name(chord, |_| None))
            .into_iter()
            .collect();
        KeyRow {
            id: format!("window/{id}").into(),
            section: "".into(),
            help: self.command_help(id),
            keys: names(&shown),
            changed: chord != Keymap::default().chord(id),
            note: "".into(),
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
        for (id, title, _) in &self.clips {
            let label = self.lang.say("keys.clip", &[("title", title)]);
            let target = Target::Clip(*id);
            everywhere.push(self.global_row(
                format!("global/clip/{}", id.0),
                self.named(&label),
                &target,
            ));
        }
        for (id, name, _) in &self.groups {
            let label = self.lang.say("keys.group", &[("name", name)]);
            let target = Target::Group(*id);
            everywhere.push(self.global_row(
                format!("global/group/{id}"),
                self.named(&label),
                &target,
            ));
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
                || row
                    .keys
                    .iter()
                    .any(|key| key.to_lowercase().contains(&typed))
        };
        let mut rows = Vec::new();
        for (heading, section) in [
            ("keys.everywhere", everywhere),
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

    /// Sets the keys of a row. `Ok` is the warning to show with it.
    fn take(&mut self, id: &str, chord: &str) -> Result<String, String> {
        if let Some(target) = self.target(id) {
            return match self.table.set(&self.system, target, chord) {
                Ok(hotkey) => {
                    let warning = hotkey.warning;
                    let warning =
                        warning.map(|w| hoardling::settings_view::hotkey_warning(w, &self.lang));
                    Ok(warning.unwrap_or_default())
                }
                Err(refusal) => Err(match refusal.holder {
                    Some(holder) => self.lang.say(
                        "keys.refused.used",
                        &[
                            ("keys", &hotkeys::name(chord, |_| None)),
                            ("holder", &self.holder(&holder)),
                        ],
                    ),
                    None => refusal.sentence,
                }),
            };
        }
        let command = id.strip_prefix("window/").unwrap_or(id).to_string();
        let taken = self.keymap.command(chord).filter(|other| *other != command);
        if let Some(other) = taken {
            let holder = self.holder(&Target::Command(other.into()));
            return Err(self.lang.say(
                "keys.refused.used",
                &[
                    ("keys", &hotkeys::name(chord, |_| None)),
                    ("holder", &holder),
                ],
            ));
        }
        self.keymap.bind(&command, Some(chord))?;
        Ok(String::new())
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
    list.set_pressed("".into());
    list.set_message(message.into());
    list.set_refused(false);
}

fn stop(frame: &Frame, app: &mut App) {
    app.held = None;
    frame.global::<KeyList>().set_recording("".into());
}

fn say_refused(frame: &Frame, sentence: &str) {
    let list = frame.global::<KeyList>();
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
    let global = list.get_recording().starts_with("global/");
    let modifier = ["Control", "Shift", "Alt", "Meta", "Super"]
        .iter()
        .any(|m| press.code.starts_with(m));
    if modifier {
        let held = [
            (press.ctrl, "Ctrl"),
            (press.alt, "Alt"),
            (press.shift, "Shift"),
            (press.meta, "Cmd"),
        ];
        let held: Vec<_> = held.iter().filter(|h| h.0).map(|h| h.1).collect();
        list.set_pressed(hotkeys::name(&held.join("+"), |_| None).into());
        return;
    }
    let recorded = if global {
        hotkeys::record(press).unwrap_or_else(|| Err(String::new()))
    } else {
        window_keys(press)
    };
    match recorded {
        Ok(recorded) => {
            list.set_pressed(recorded.name.into());
            list.set_refused(false);
            app.held = Some(recorded.chord);
        }
        Err(sentence) => {
            list.set_pressed("".into());
            say_refused(frame, &sentence);
        }
    }
}

// The logic records only hotkeys, which need a modifier. This is what it lacks for the window.
fn window_keys(press: Press) -> Result<hotkeys::Recorded, String> {
    let key = press.code.strip_prefix("Key");
    let key = key.or_else(|| press.code.strip_prefix("Digit"));
    let key = key.or_else(|| press.code.strip_prefix("Arrow"));
    let held = [
        (press.ctrl, "Ctrl+"),
        (press.alt, "Alt+"),
        (press.shift, "Shift+"),
        (press.meta, "Cmd+"),
    ];
    let mut chord: String = held.iter().filter(|h| h.0).map(|h| h.1).collect();
    chord.push_str(key.unwrap_or(press.code));
    let name = hotkeys::name(&chord, |_| None);
    Ok(hotkeys::Recorded {
        chord,
        name,
        warning: None::<keymap::Warning>,
    })
}

/// The key that was held is let go.
fn release(frame: &Frame, app: &mut App, model: &VecModel<KeyRow>) {
    let Some(chord) = app.held.take() else {
        return;
    };
    let id = frame.global::<KeyList>().get_recording();
    match app.take(&id, &chord) {
        Ok(warning) => {
            stop(frame, app);
            refill(frame, app, model);
            let current = frame.global::<KeyList>().get_current() as usize;
            if let Some(mut row) = model.row_data(current)
                && !warning.is_empty()
            {
                row.note = warning.into();
                model.set_row_data(current, row);
            }
        }
        Err(sentence) => say_refused(frame, &sentence),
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
    list.on_record(move |id, _| start(&weak.unwrap(), &a.borrow(), &id));
    let (weak, a) = (frame.as_weak(), app.clone());
    list.on_cancel(move || stop(&weak.unwrap(), &mut a.borrow_mut()));
    let (weak, a, m) = (frame.as_weak(), app.clone(), model.clone());
    list.on_remove(move |id, _, _| {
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
            "Ctrl+Alt+M".into(),
        )],
        groups: vec![(3, "Invoices".into(), "Ctrl+Alt+I".into())],
        held: None,
    };
    let wanted = app.wanted();
    app.table.fill(&app.system, &wanted);
    app
}

struct Fixture {
    frame: Frame,
    app: Rc<RefCell<App>>,
    model: Rc<VecModel<KeyRow>>,
    removed: Rc<RefCell<Vec<(String, i32, String)>>>,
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

    fn keys(&self, id: &str) -> Vec<String> {
        let row = self.model.iter().find(|row| row.id == id).unwrap();
        row.keys.iter().map(String::from).collect()
    }

    fn rows_in_view(&self) -> Vec<ElementHandle> {
        ElementQuery::from_root(&self.frame)
            .match_accessible_role(AccessibleRole::ListItem)
            .find_all()
    }

    fn note_removals(&self) {
        let removed = self.removed.clone();
        self.list().on_remove(move |id, slot, was| {
            removed.borrow_mut().push((id.into(), slot, was.into()));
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
    assert_eq!(fixture.keys("global/command/pause"), ["Ctrl+Alt+P"]);

    fixture.press(Key::Escape);
    assert_eq!(fixture.list().get_recording(), "");
    assert_eq!(fixture.keys("global/command/pause"), ["Ctrl+Alt+P"]);

    fixture.press(Key::Delete);
    assert!(fixture.keys("global/command/pause").is_empty());
    assert!(!fixture.frame.get_can_remove());

    fixture.go_to("window/paste");
    fixture.press(Key::Delete);
    assert!(fixture.keys("window/paste").is_empty());
    assert!(fixture.frame.get_can_reset());
    fixture.with(Key::Control, "r");
    assert_eq!(fixture.keys("window/paste"), ["Enter"]);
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
fn a_second_key_is_added_and_chosen_with_left_and_right() {
    let fixture = Fixture::new();
    let slots = Rc::new(RefCell::new(Vec::new()));
    let seen = slots.clone();
    fixture
        .list()
        .on_record(move |_, slot| seen.borrow_mut().push(slot));
    fixture.note_removals();
    assert!(fixture.frame.get_can_add());
    fixture.with(Key::Shift, Key::Return);

    // The logic keeps one key each, so the row with two is made here.
    let mut row = fixture.marked();
    row.keys = names(&["Alt+Shift+V".into(), "F9".into()]);
    fixture.model.set_row_data(0, row);
    wait(1);
    assert!(!fixture.frame.get_can_add());
    fixture.press(Key::RightArrow);
    fixture.press(Key::Return);
    fixture.press(Key::Delete);
    fixture.press(Key::LeftArrow);
    fixture.press(Key::Delete);
    assert_eq!(*slots.borrow(), [1, 1]);
    assert_eq!(
        *fixture.removed.borrow(),
        [
            ("global/window".into(), 1, "F9".into()),
            ("global/window".into(), 0, "Alt+Shift+V".into()),
        ]
    );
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
    assert_eq!(
        fixture.keys("global/command/skip-next"),
        Vec::<String>::new()
    );
    fixture.release();
    assert_eq!(fixture.list().get_recording(), "");
    assert_eq!(fixture.keys("global/command/skip-next").len(), 1);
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
fn a_character_of_altgr_is_warned_about_on_the_row() {
    let fixture = Fixture::new();
    fixture.go_to("global/command/skip-next");
    fixture.press(Key::Return);
    fixture.record("KeyE", true, true, false);
    fixture.release();
    assert_eq!(
        fixture.marked().note.contains("AltGr"),
        !cfg!(target_os = "macos")
    );
}

#[test]
fn keys_of_the_window_take_escape_with_a_modifier_and_name_the_holder() {
    let fixture = Fixture::new();
    fixture.go_to("window/preview");
    fixture.press(Key::Return);
    fixture.record("Enter", false, false, false);
    fixture.release();
    assert!(fixture.list().get_message().contains("Paste"));
    fixture.record("Escape", false, false, true);
    fixture.release();
    assert_eq!(fixture.keys("window/preview"), ["Shift+Escape"]);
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
    assert_eq!(rows[1].accessible_description().unwrap(), pause);
    assert!(rows[2].accessible_label().unwrap().ends_with(", no key"));
    rows[1].invoke_accessible_default_action();
    wait(1);
    assert_eq!(fixture.list().get_recording(), "global/command/pause");
}

#[test]
fn only_the_rows_in_view_are_built_and_long_words_keep_their_height() {
    let fixture = Fixture::new();
    let row = fixture.model.row_data(1).unwrap();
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
        ("two-keys", "en", 720, 360, |f| {
            let mut row = f.marked();
            row.keys = names(&["Alt+Shift+V".into(), "F13".into()]);
            f.model.set_row_data(0, row);
            wait(1);
            f.press(Key::RightArrow);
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
