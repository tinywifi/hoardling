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
    import { Theme } from "../../ui/ui/theme.slint";
    import { Describe, Descriptions, Help } from "../../ui/ui/describe.slint";
    import { KeyList, KeyRow, KeyWords, KeysScreen } from "../../ui/ui/keys.slint";

    export { Describe, Help, KeyList, KeyRow, KeyWords, Theme }

    export component Frame inherits Window {
        out property <bool> recording: screen.recording;
        out property <bool> elsewhere-has-focus <=> other.has-focus;

        public function open() { screen.open(); }
        public function elsewhere() { other.focus(); }

        preferred-width: 720px;
        preferred-height: 360px;
        background: Theme.surface;
        default-font-size: Theme.body;

        Descriptions {
            screen := KeysScreen { }
        }
        // Stands for the rest of the window.
        other := FocusScope {
            x: 0;
            y: 0;
            width: 1px;
            height: 1px;
            focus-on-click: false;
        }
    }
}

// What the feature task copies from here on: how the global is filled and what each callback does.

#[derive(Default)]
struct System {
    refused: RefCell<BTreeMap<String, HotkeyProblem>>,
    /// The system does not give a key back.
    stuck: std::cell::Cell<bool>,
}

impl hotkeys::System for System {
    fn set_hotkey(&self, _: u32, keys: &str) -> Result<(), Error> {
        match self.refused.borrow().get(keys) {
            Some(why) => Err(Error::Hotkey(keys.into(), *why)),
            None => Ok(()),
        }
    }

    fn clear_hotkey(&self, _: u32) -> Result<(), Error> {
        if self.stuck.get() {
            return Err(Error::Busy);
        }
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
    /// The press that is held: its key, the chord, and whether it may take keys from a row.
    held: Option<(String, String, bool)>,
    /// The keys that another row has, and that were offered to be taken over.
    offered: Option<String>,
    /// What a row has to say since a change, by its id.
    notes: BTreeMap<String, String>,
    /// AltGr is down.
    altgr: bool,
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

    /// The title of a clip or the name of a group.
    fn title(&self, target: &Target) -> Option<String> {
        match target {
            Target::Clip(clip) => {
                let found = self.clips.iter().find(|(id, ..)| id == clip);
                found.map(|(_, title, _)| title.clone())
            }
            Target::Group(group) => {
                let found = self.groups.iter().find(|(id, ..)| id == group);
                found.map(|(_, name, _)| name.clone())
            }
            _ => None,
        }
    }

    /// What a person reads for keys as they are held.
    fn keys_name(&self, keys: &str) -> String {
        hotkeys::localized(&hotkeys::name(keys, |_| None), &self.lang)
    }

    fn global_row(&self, id: String, help: Help, target: &Target) -> KeyRow {
        let keys = self.table.keys(target);
        let shown = keys.map(|keys| self.keys_name(keys));
        let problems = self.table.problems();
        let problem = problems.iter().find(|problem| problem.target == *target);
        // A warning comes from the key itself, so it is still there after any change.
        let warning = keys.and_then(|keys| keymap::global_hotkey(keys).ok()?.warning);
        let said = self.notes.get(&id).filter(|_| keys.is_none());
        let title = |target: &Target| self.title(target);
        let note = match (problem, said, warning) {
            (Some(problem), ..) => problem.why.sentence_with(&self.lang, &title),
            (None, Some(said), _) => said.clone(),
            (None, None, Some(warning)) => settings_view::hotkey_warning(warning, &self.lang),
            (None, None, None) => String::new(),
        };
        // Also after the screen was left, when the note of the change is gone.
        let note = if *target == Target::Window && keys.is_none() && said.is_none() {
            let other = self.window_other();
            format!("{note} {other}").trim_start().to_owned()
        } else {
            note
        };
        let standard = Settings::default().hotkey;
        KeyRow {
            id: id.into(),
            area: "".into(),
            section: "".into(),
            help,
            key: shown.unwrap_or_default().into(),
            changed: *target == Target::Window && keys != Some(standard.as_str()),
            note: note.into(),
            broken: problem.is_some(),
        }
    }

    /// Why the key of a window command does nothing, if a hotkey or another command has it.
    fn used_here(&self, id: &str, chord: &str) -> Option<String> {
        let title = |target: &Target| self.title(target);
        let other = self.keymap.command(chord).filter(|other| *other != id);
        let holder = self.table.holder(chord).cloned();
        let holder = holder.or_else(|| Some(Target::Command(other?.into())))?;
        let holder = hotkeys::holder_name(&holder, &self.lang, &title);
        let keys = self.keys_name(chord);
        let values = [("keys", keys.as_str()), ("holder", &holder)];
        Some(self.lang.say("keys.used-here", &values))
    }

    fn window_row(&self, id: &str) -> KeyRow {
        let chord = self.keymap.chord(id);
        let shown = (!chord.is_empty()).then(|| self.keys_name(chord));
        let row_id = format!("window/{id}");
        let used = (!chord.is_empty())
            .then(|| self.used_here(id, chord))
            .flatten();
        let said = self.notes.get(&row_id).filter(|_| chord.is_empty());
        // Keys that `bind` would not take are not in the map, so this needs no look at them.
        let warned = keymap::window_warning(id, chord)
            .map(|warning| settings_view::hotkey_warning(warning, &self.lang));
        KeyRow {
            broken: used.is_some(),
            note: used
                .or_else(|| said.cloned())
                .or(warned)
                .unwrap_or_default()
                .into(),
            id: row_id.into(),
            area: "".into(),
            section: "".into(),
            help: self.command_help(id),
            key: shown.unwrap_or_default().into(),
            changed: chord != Keymap::default().chord(id),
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
            // These move about in the list of clips, or in what is typed there.
            .filter(|entry| !matches!(entry.area, help::Area::Moving | help::Area::Finding))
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
                // What it says of the key it lost must not leave with it.
                || row.id == "global/window" && row.key.is_empty()
        };
        let mut rows = Vec::new();
        for (heading, section) in [
            ("keys.everywhere", everywhere),
            ("keys.clips", own),
            ("keys.in-window", window.collect()),
            ("keys.more", more.collect()),
        ] {
            let at = rows.len();
            let area = SharedString::from(self.lang.say(heading, &[]));
            rows.extend(section.into_iter().filter(|row| fits(row)).map(|mut row| {
                row.area = area.clone();
                row
            }));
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

    /// The id of the row of a slot.
    fn row_id(slot: &Slot) -> String {
        match slot {
            Slot::Window(id) => format!("window/{id}"),
            Slot::Hotkey(Target::Window) => "global/window".into(),
            Slot::Hotkey(Target::Command(id)) => format!("global/command/{id}"),
            Slot::Hotkey(Target::Clip(id)) => format!("global/clip/{}", id.0),
            Slot::Hotkey(Target::Group(id)) => format!("global/group/{id}"),
        }
    }

    fn slot(&self, id: &str) -> Slot {
        match self.target(id) {
            Some(target) => Slot::Hotkey(target),
            None => Slot::Window(id.strip_prefix("window/").unwrap_or(id).into()),
        }
    }

    /// Sets the key of a row. With `replace` the rows that have it lose it.
    fn take(&mut self, id: &str, chord: &str, replace: bool) -> Result<(), Refusal> {
        let slot = self.slot(id);
        let keymap = &mut self.keymap;
        let lost = self
            .table
            .assign(&self.system, keymap, &slot, chord, replace)?;
        self.notes.remove(id);
        let rows = self.rows("");
        let gained = rows.iter().find(|row| row.id == id);
        let command = gained.map_or_else(String::new, |row| row.help.label.to_string());
        let keys = self.keys_name(chord);
        for slot in lost {
            let values = [("keys", keys.as_str()), ("command", &command)];
            let mut note = self.lang.say("keys.no-key-since", &values);
            if slot == Slot::Hotkey(Target::Window) {
                note = format!("{note} {}", self.window_other());
            }
            self.notes.insert(Self::row_id(&slot), note);
        }
        Ok(())
    }

    /// The other ways to open the window.
    fn window_other(&self) -> String {
        let key = if cfg!(target_os = "macos") {
            "keys.window-other-mac"
        } else {
            "keys.window-other"
        };
        self.lang.say(key, &[])
    }

    fn remove(&mut self, id: &str) {
        self.notes.remove(id);
        match self.target(id) {
            Some(target) => {
                if let Target::Command(command) = &target {
                    let hotkeys = &mut self.settings.command_hotkeys;
                    hotkeys.retain(|hotkey| hotkey.command != *command);
                }
                if let Some(problem) = self.table.remove(&self.system, &target) {
                    let why = problem.why.sentence(&self.lang);
                    self.notes.insert(id.into(), why);
                }
            }
            None => {
                let command = id.strip_prefix("window/").unwrap_or(id);
                let _ = self.keymap.bind(command, None);
            }
        }
    }

    /// The standard key of a row, empty if it has none.
    fn standard(&self, id: &str) -> String {
        match self.target(id) {
            Some(_) => Settings::default().hotkey,
            None => {
                let command = id.strip_prefix("window/").unwrap_or(id);
                Keymap::default().chord(command).to_string()
            }
        }
    }
}

/// Changes the rows in place, so that the focus stays. The marked row keeps its id.
fn refill(frame: &Frame, app: &mut App, model: &VecModel<KeyRow>) {
    let list = frame.global::<KeyList>();
    let marked = model.row_data(list.get_current() as usize);
    let recording = list.get_recording();
    // The row that records can be gone: a group deleted elsewhere, a clip that expired.
    if !recording.is_empty() && !app.rows("").iter().any(|row| row.id == recording) {
        stop(frame, app);
    }
    let rows = app.rows(&list.get_typed());
    let current = marked.and_then(|marked| rows.iter().position(|row| row.id == marked.id));
    model.set_vec(rows);
    list.set_current(current.map_or(0, |at| at as i32));
}

/// Opens the recorder in a row.
fn start(frame: &Frame, app: &mut App, id: &str) {
    let list = frame.global::<KeyList>();
    app.held = None;
    app.offered = None;
    app.altgr = false;
    list.set_recording(id.into());
    list.set_replaceable(false);
    list.set_pressed("".into());
    list.set_message(how(app, id).into());
    list.set_refused(false);
}

/// How the recorder of a row works.
fn how(app: &App, id: &str) -> String {
    let mut message = app.lang.say("keys.how", &[]);
    if id.starts_with("global/") {
        let both = if cfg!(target_os = "macos") {
            "keys.both-sides-mac"
        } else {
            "keys.both-sides"
        };
        message = format!("{message} {}", app.lang.say(both, &[]));
    }
    message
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
///
/// What the frame has to do, while `KeyList.recording` is not empty:
/// - Call this for every key that goes down, modifiers too, and [`release`] for every key that
///   goes up. None of them reaches Slint, and neither a hotkey nor a key of the window runs.
/// - `repeat` is what winit says. A key that was down when the recorder opened only repeats and
///   goes up, so it is never taken.
/// - Leave out the synthetic events that winit sends when the window gets the focus.
/// - A registered hotkey arrives as `Event::Hotkey` and only as a press. Call this and `release`
///   for it. Whether its key-up reaches the window has to be tried on Windows and macOS.
/// - Print Screen comes on Windows only as a release, so make a press up for it.
/// - Fill `virtual_key` on Windows and `typed` everywhere, or a German keyboard records Y for Z.
/// - Call `cancel` when the window is hidden or another screen comes.
fn press(frame: &Frame, app: &mut App, press: Press, repeat: bool) {
    let list = frame.global::<KeyList>();
    if repeat {
        return;
    }
    let bare = !press.ctrl && !press.alt && !press.shift && !press.meta;
    if press.code == "Escape" && bare {
        return stop(frame, app);
    }
    // A second press of the Enter that opened the recorder is not meant as the key.
    if bare
        && matches!(press.code, "Enter" | "NumpadEnter")
        && frame.global::<KeyList>().get_fresh()
    {
        return;
    }
    // AltGr comes without Ctrl and Alt, as a key of its own.
    if press.code == "AltRight" && !press.ctrl && !press.alt {
        app.altgr = true;
    }
    let id = list.get_recording();
    let recorded = match id.strip_prefix("window/") {
        Some(command) => hotkeys::record_window(command, press),
        None => hotkeys::record(press),
    };
    // Only modifiers are down. A key that is held stays held, in whatever order they are let go.
    let Some(recorded) = recorded else {
        if app.held.is_none() {
            let held = [
                (press.ctrl, "Ctrl"),
                (press.alt, "Alt"),
                (press.shift, "Shift"),
                (press.meta, "Cmd"),
            ];
            let held: Vec<_> = held.iter().filter(|h| h.0).map(|h| h.1).collect();
            list.set_pressed(app.keys_name(&held.join("+")).into());
        }
        return;
    };
    let fresh = list.get_fresh();
    let again = matches!(&recorded, Ok(r) if app.offered.as_ref() == Some(&r.chord));
    // The second half of a double press answers an offer that nobody has read.
    if again && fresh {
        app.held = None;
        return;
    }
    app.held = None;
    app.offered = None;
    list.set_replaceable(false);
    list.set_refused(false);
    list.set_message(how(app, &id).into());
    match recorded {
        Ok(recorded) => {
            list.set_pressed(app.keys_name(&recorded.chord).into());
            if let Some(warning) = recorded.warning {
                let warning = settings_view::hotkey_warning(warning, &app.lang);
                list.set_message(warning.into());
            }
            app.held = Some((press.code.into(), recorded.chord, again));
        }
        Err(why) => {
            list.set_pressed("".into());
            let why = match why {
                _ if app.altgr && bare => app.lang.say("keys.refused.altgr", &[]),
                why => why.sentence(&app.lang),
            };
            say_refused(frame, &why);
        }
    }
}

/// A key goes up while the recorder is open, `code` as in [`press`]. Only the key that is held
/// finishes the recording.
fn release(frame: &Frame, app: &mut App, model: &VecModel<KeyRow>, code: &str) {
    if code == "AltRight" {
        app.altgr = false;
    }
    if app.held.as_ref().is_none_or(|(held, ..)| held != code) {
        return;
    }
    if let Some((_, chord, replace)) = app.held.take() {
        set(frame, app, model, chord, replace);
    }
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
            let offer = why.offer(&app.lang, &|target| app.title(target));
            app.offered = offer.is_some().then_some(chord);
            say_refused(frame, &offer.unwrap_or_else(|| why.sentence(&app.lang)));
            list.set_replaceable(app.offered.is_some());
            // A refused move can leave another row without its key.
            refill(frame, app, model);
        }
    }
}

/// Goes back to the standard key. If another row has it, the recorder opens with the offer.
fn reset(frame: &Frame, app: &mut App, model: &VecModel<KeyRow>, id: &str) {
    let standard = app.standard(id);
    if standard.is_empty() {
        app.remove(id);
        return refill(frame, app, model);
    }
    match app.take(id, &standard, false) {
        Ok(()) => refill(frame, app, model),
        Err(_) => {
            start(frame, app, id);
            set(frame, app, model, standard, false);
        }
    }
}

fn connect(frame: &Frame, app: &Rc<RefCell<App>>, model: &Rc<VecModel<KeyRow>>) {
    let list = frame.global::<KeyList>();
    list.set_words(words(&app.borrow().lang));
    model.set_vec(app.borrow().rows(""));
    list.set_rows(model.clone().into());

    let (weak, a, m) = (frame.as_weak(), app.clone(), model.clone());
    list.on_search(move |_| refill(&weak.unwrap(), &mut a.borrow_mut(), &m));
    let (weak, a) = (frame.as_weak(), app.clone());
    list.on_record(move |id| start(&weak.unwrap(), &mut a.borrow_mut(), &id));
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
        let mut app = a.borrow_mut();
        app.remove(&id);
        refill(&weak.unwrap(), &mut app, &m);
    });
    let (weak, a, m) = (frame.as_weak(), app.clone(), model.clone());
    list.on_reset(move |id| {
        reset(&weak.unwrap(), &mut a.borrow_mut(), &m, &id);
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
        notes: BTreeMap::new(),
        altgr: false,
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
        fixture.settle();
        fixture
    }

    /// Past the half second after a change in which nothing is confirmed.
    fn settle(&self) {
        wait(1);
        wait(600);
        wait(1);
    }

    fn list(&self) -> KeyList<'_> {
        self.frame.global::<KeyList>()
    }

    fn send(&self, event: WindowEvent) {
        self.frame.window().dispatch_event(event);
        wait(1);
    }

    /// A press of a key, and the time a person takes before the next one.
    fn press(&self, key: impl Into<SharedString>) {
        self.tap(key);
        self.settle();
    }

    fn tap(&self, key: impl Into<SharedString>) {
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
        self.down(code, ctrl, alt, shift, false);
    }

    fn down(&self, code: &str, ctrl: bool, alt: bool, shift: bool, repeat: bool) {
        let virtual_key = None;
        let chord = Press {
            code,
            virtual_key,
            ctrl,
            alt,
            shift,
            ..Press::default()
        };
        press(&self.frame, &mut self.app.borrow_mut(), chord, repeat);
        wait(1);
    }

    /// With the key that a window's commands are held with: Command on a Mac.
    fn record_command(&self, code: &str, shift: bool) {
        let mac = cfg!(target_os = "macos");
        let chord = Press {
            code,
            ctrl: !mac,
            meta: mac,
            shift,
            ..Press::default()
        };
        press(&self.frame, &mut self.app.borrow_mut(), chord, false);
        wait(1);
    }

    /// Lets go of the key that is held, and waits.
    fn release(&self) {
        let code = self.app.borrow().held.as_ref().map(|held| held.0.clone());
        self.up(&code.unwrap_or_default());
        self.settle();
    }

    fn up(&self, code: &str) {
        release(&self.frame, &mut self.app.borrow_mut(), &self.model, code);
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

/// What a person reads differs on a Mac.
fn on(other: &'static str, mac: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        mac
    } else {
        other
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
    assert_eq!(
        fixture.key("global/command/pause"),
        on("Ctrl+Alt+P", "Control+Option+P")
    );

    fixture.press(Key::Escape);
    assert_eq!(fixture.list().get_recording(), "");
    assert_eq!(
        fixture.key("global/command/pause"),
        on("Ctrl+Alt+P", "Control+Option+P")
    );

    fixture.press(Key::Delete);
    assert_eq!(fixture.key("global/command/pause"), "");
    assert!(!fixture.list().get_can_remove());

    fixture.go_to("window/paste");
    fixture.press(Key::Delete);
    assert_eq!(fixture.key("window/paste"), "");
    assert!(fixture.list().get_can_reset());
    fixture.with(Key::Control, "r");
    assert_eq!(fixture.key("window/paste"), "Enter");
    assert!(!fixture.list().get_can_reset());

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
    fixture.record_command("K", false);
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

fn note(fixture: &Fixture, id: &str) -> String {
    let row = fixture.model.iter().find(|row| row.id == id).unwrap();
    row.note.into()
}

/// Opens the recorder of a row and presses Ctrl+Alt+P, which "Pause recording" has.
fn press_the_key_of_pause(fixture: &Fixture, id: &str) {
    fixture.go_to(id);
    fixture.press(Key::Return);
    fixture.record("KeyP", true, true, false);
    fixture.release();
}

#[test]
fn the_offer_to_replace_ends_with_its_row() {
    let fixture = Fixture::new();
    press_the_key_of_pause(&fixture, "global/command/skip-next");
    assert!(fixture.list().get_replaceable());
    fixture
        .list()
        .invoke_record("global/command/buffer-copy:2".into());
    fixture.settle();
    assert!(!fixture.list().get_replaceable());
    fixture.record("KeyP", true, true, false);
    fixture.release();
    assert_eq!(fixture.key("global/command/buffer-copy:2"), "");
    assert_ne!(fixture.key("global/command/pause"), "");

    // Another refusal ends it as well.
    fixture.record("Tab", false, false, false);
    assert!(!fixture.list().get_replaceable());
    fixture.release();
    fixture.record("KeyP", true, true, false);
    fixture.release();
    assert_ne!(fixture.key("global/command/pause"), "");
    assert!(fixture.list().get_replaceable());
}

#[test]
fn a_second_press_at_once_takes_no_key_from_another_row() {
    let fixture = Fixture::new();
    fixture.go_to("global/command/skip-next");
    fixture.press(Key::Return);
    for _ in 0..3 {
        fixture.record("KeyP", true, true, false);
        fixture.up("KeyP");
    }
    assert_ne!(fixture.key("global/command/pause"), "");
    assert!(fixture.list().get_replaceable());
    // Nor does a click on the word, which has only just appeared.
    let word = words(&fixture.app.borrow().lang).replace;
    let at = ElementHandle::find_by_accessible_label(&fixture.frame, &word)
        .next()
        .unwrap();
    let (from, size) = (at.absolute_position(), at.size());
    let position = LogicalPosition::new(from.x + size.width / 2.0, from.y + size.height / 2.0);
    let button = PointerEventButton::Left;
    fixture.send(WindowEvent::PointerPressed { position, button });
    fixture.send(WindowEvent::PointerReleased { position, button });
    wait(5);
    assert_ne!(fixture.key("global/command/pause"), "");
}

#[test]
fn a_row_that_lost_its_key_says_so() {
    let fixture = Fixture::new();
    fixture.go_to("global/command/skip-next");
    fixture.press(Key::Return);
    fixture.record("KeyV", false, true, true);
    fixture.release();
    let offer = fixture.list().get_message();
    assert!(
        offer.ends_with("Then opening the window has no key."),
        "{offer}"
    );
    fixture.record("KeyV", false, true, true);
    fixture.release();
    let said = note(&fixture, "global/window");
    assert!(said.contains("Skip the next copy"), "{said}");
    assert!(said.contains("start it again"), "{said}");

    // A group is named.
    fixture.press(Key::Return);
    fixture.record("F6", true, false, true);
    fixture.release();
    let offer = fixture.list().get_message();
    assert!(offer.contains("the group “Invoices”"), "{offer}");
}

#[test]
fn a_standard_key_that_is_taken_is_offered() {
    let fixture = Fixture::new();
    let keys = fixture.key("global/window");
    fixture.go_to("global/command/skip-next");
    fixture.press(Key::Return);
    for _ in 0..2 {
        fixture.record("KeyV", false, true, true);
        fixture.release();
    }
    fixture.list().invoke_reset("global/window".into());
    fixture.settle();
    assert_eq!(fixture.list().get_recording(), "global/window");
    assert!(fixture.list().get_replaceable());
    assert_eq!(fixture.key("global/command/skip-next"), keys);
}

#[test]
fn the_recorder_closes_when_its_row_is_gone() {
    let fixture = Fixture::new();
    fixture.go_to("global/group/3");
    fixture.press(Key::Return);
    fixture.app.borrow_mut().groups.clear();
    refill(
        &fixture.frame,
        &mut fixture.app.borrow_mut(),
        &fixture.model,
    );
    wait(1);
    assert_eq!(fixture.list().get_recording(), "");
}

#[test]
fn keys_are_recorded_in_whatever_order_they_are_let_go() {
    let fixture = Fixture::new();
    fixture.go_to("global/command/skip-next");
    fixture.press(Key::Return);
    // An Enter that is still held from opening the recorder only repeats.
    fixture.down("Enter", false, false, false, true);
    fixture.up("Enter");
    assert!(!fixture.list().get_refused());
    fixture.record("KeyK", true, false, true);
    // Shift goes up first.
    fixture.record("ShiftLeft", true, false, false);
    fixture.up("ShiftLeft");
    fixture.up("KeyK");
    assert_eq!(
        fixture.key("global/command/skip-next"),
        on("Ctrl+Shift+K", "Control+Shift+K")
    );
}

#[test]
fn the_recorder_ends_when_the_focus_leaves_and_tab_stays_in_it() {
    let fixture = Fixture::new();
    fixture.press(Key::Return);
    fixture.press(Key::Tab);
    assert!(!fixture.frame.get_elsewhere_has_focus());
    assert_eq!(fixture.list().get_recording(), "global/window");
    fixture.frame.invoke_elsewhere();
    wait(5);
    assert_eq!(fixture.list().get_recording(), "");
}

#[test]
fn the_marked_row_and_what_its_recorder_says_stay_in_view() {
    let fixture = Fixture::new();
    fixture.press(Key::End);
    let marked = || {
        let mut rows = fixture.rows_in_view().into_iter();
        let row = rows.find(|row| row.accessible_item_selected() == Some(true))?;
        Some(row.absolute_position().y + row.size().height)
    };
    assert!(marked().is_some_and(|end| end <= 360.0), "{:?}", marked());
    fixture.press(Key::Return);
    fixture.record("KeyP", true, true, false);
    fixture.release();
    let message = fixture.list().get_message();
    let said = ElementHandle::find_by_accessible_label(&fixture.frame, &message)
        .next()
        .unwrap();
    let end = said.absolute_position().y + said.size().height;
    assert!(end <= 360.0, "{end}");
}

#[test]
fn a_window_key_that_a_hotkey_has_says_that_it_does_nothing() {
    let fixture = Fixture::new();
    fixture.app.borrow_mut().settings.command_hotkeys = vec![CommandHotkey {
        command: "pause".into(),
        keys: "Ctrl+P".into(),
    }];
    let wanted = fixture.app.borrow().wanted();
    {
        let app = &mut *fixture.app.borrow_mut();
        app.table.fill(&app.system, &wanted);
    }
    refill(
        &fixture.frame,
        &mut fixture.app.borrow_mut(),
        &fixture.model,
    );
    wait(1);
    if cfg!(not(target_os = "macos")) {
        let said = note(&fixture, "window/preview");
        assert!(said.contains("does nothing here"), "{said}");
    }
}

#[test]
fn a_hotkey_that_the_file_names_twice_can_be_removed() {
    let fixture = Fixture::new();
    let twice = |keys: &str| CommandHotkey {
        command: "quit".into(),
        keys: keys.into(),
    };
    {
        let app = &mut *fixture.app.borrow_mut();
        app.settings.command_hotkeys = vec![twice("Ctrl+Alt+F1"), twice("Ctrl+Alt+F2")];
        let wanted = app.wanted();
        app.table.fill(&app.system, &wanted);
    }
    refill(
        &fixture.frame,
        &mut fixture.app.borrow_mut(),
        &fixture.model,
    );
    wait(1);
    fixture.go_to("global/command/quit");
    fixture.press(Key::Delete);
    assert_eq!(note(&fixture, "global/command/quit"), "");
    assert_eq!(fixture.key("global/command/quit"), "");
}

#[test]
fn altgr_is_named_and_its_warning_shows_while_the_keys_are_held() {
    let fixture = Fixture::new();
    fixture.go_to("global/command/skip-next");
    fixture.press(Key::Return);
    fixture.record("KeyE", true, true, false);
    if cfg!(not(target_os = "macos")) {
        assert!(fixture.list().get_message().contains("AltGr"));
    }
    fixture.record("Escape", false, false, false);
    fixture.settle();
    fixture.press(Key::Return);
    fixture.record("AltRight", false, false, false);
    fixture.record("KeyE", false, false, false);
    let said = fixture.list().get_message();
    assert!(said.starts_with("AltGr cannot"), "{said}");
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
    refill(
        &fixture.frame,
        &mut fixture.app.borrow_mut(),
        &fixture.model,
    );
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
    fixture.settle();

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
        on(
            "Open the window, In every app, Alt+Shift+V",
            "Open the window, In every app, Option+Shift+V"
        )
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
    assert!(
        shown
            .iter()
            .all(|row| row.size().height == fixture.frame.global::<Theme>().get_row())
    );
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

/// Gives the key of the window to "Skip the next copy", and marks the row that lost it.
fn replace_the_window_key(fixture: &Fixture) {
    fixture.go_to("global/command/skip-next");
    fixture.press(Key::Return);
    for _ in 0..2 {
        fixture.record("KeyV", false, true, true);
        fixture.release();
    }
    fixture.go_to("global/window");
}

/// Takes the window's key for "Skip the next copy".
fn take_the_window_key(fixture: &Fixture) {
    fixture.go_to("global/command/skip-next");
    fixture.press(Key::Return);
    for _ in 0..2 {
        fixture.record("KeyV", false, true, true);
        fixture.release();
    }
}

fn hover_word(fixture: &Fixture, row: usize, word: &str) -> LogicalPosition {
    let row = &fixture.rows_in_view()[row];
    let at = row.absolute_position();
    fixture.send(WindowEvent::PointerMoved {
        position: LogicalPosition::new(at.x + 80.0, at.y + row.size().height / 2.0),
    });
    let word = ElementHandle::find_by_accessible_label(&fixture.frame, word)
        .next()
        .unwrap();
    let (at, size) = (word.absolute_position(), word.size());
    LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0)
}

fn click_at(fixture: &Fixture, position: LogicalPosition) {
    let button = PointerEventButton::Left;
    fixture.send(WindowEvent::PointerMoved { position });
    fixture.send(WindowEvent::PointerPressed { position, button });
    fixture.send(WindowEvent::PointerReleased { position, button });
}

#[test]
fn a_refused_move_shows_on_the_row_that_is_left_without_its_key() {
    let fixture = Fixture::new();
    // The system is asked for the chord as the settings hold it, on every system.
    let keys = Settings::default().hotkey;
    // The system hands the key to nobody once the window has given it up.
    fixture
        .app
        .borrow()
        .system
        .refused
        .borrow_mut()
        .insert(keys, HotkeyProblem::Taken);
    take_the_window_key(&fixture);
    assert!(fixture.list().get_message().contains("another program"));
    let window = fixture.model.row_data(0).unwrap();
    assert!(window.broken, "{}", window.note);
}

#[test]
fn a_standard_key_by_mouse_opens_the_recorder_in_view() {
    let fixture = Fixture::new();
    // The window loses its key, and then another row is marked, far from it.
    take_the_window_key(&fixture);
    fixture.go_to("global/command/skip-next");
    let standard = words(&fixture.app.borrow().lang).standard;
    let at = hover_word(&fixture, 0, &standard);
    click_at(&fixture, at);
    fixture.settle();
    assert_eq!(fixture.list().get_recording(), "global/window");
    assert_eq!(fixture.marked().id, "global/window");
}

#[test]
fn a_second_click_does_not_hit_the_word_that_moved_under_the_pointer() {
    let fixture = Fixture::new();
    let standard = fixture.key("global/window");
    fixture.go_to("global/window");
    fixture.press(Key::Return);
    fixture.record("KeyJ", true, false, true);
    fixture.release();
    // "Remove" moves to where "Standard key" was.
    let word = words(&fixture.app.borrow().lang).standard;
    let at = hover_word(&fixture, 0, &word);
    click_at(&fixture, at);
    wait(100);
    click_at(&fixture, at);
    wait(5);
    assert_eq!(fixture.key("global/window"), standard);
}

#[test]
fn a_click_on_another_row_ends_the_recorder() {
    let fixture = Fixture::new();
    fixture.press(Key::Return);
    let row = &fixture.rows_in_view()[2];
    let at = row.absolute_position();
    click_at(&fixture, LogicalPosition::new(at.x + 80.0, at.y + 10.0));
    wait(5);
    assert_eq!(fixture.list().get_recording(), "");
}

#[test]
fn a_quick_second_enter_is_not_recorded_as_the_key() {
    let fixture = Fixture::new();
    // Nobody has Enter.
    fixture.go_to("window/paste");
    fixture.press(Key::Delete);
    fixture.go_to("window/paste-plain");
    fixture.list().invoke_record("window/paste-plain".into());
    wait(5);
    fixture.down("Enter", false, false, false, false);
    fixture.up("Enter");
    assert_eq!(fixture.list().get_recording(), "window/paste-plain");
    assert_eq!(fixture.key("window/paste-plain"), "Shift+Enter");
}

#[test]
fn a_key_that_the_search_field_edits_with_is_taken_with_a_warning() {
    let fixture = Fixture::new();
    fixture.go_to("window/delete");
    fixture.press(Key::Return);
    fixture.record_command("KeyV", false);
    assert!(fixture.list().get_message().contains("text field"));
    fixture.release();
    assert!(note(&fixture, "window/delete").contains("text field"));
}

#[test]
fn the_window_row_says_how_to_open_it_once_its_key_is_removed() {
    let fixture = Fixture::new();
    fixture.press(Key::Delete);
    let said = note(&fixture, "global/window");
    assert!(said.contains("start it again"), "{said}");
}

#[test]
fn a_key_that_cannot_be_released_shows_after_a_refused_move() {
    let fixture = Fixture::new();
    fixture.app.borrow().system.stuck.set(true);
    take_the_window_key(&fixture);
    assert!(fixture.model.row_data(0).unwrap().broken);
    fixture.record("Escape", false, false, false);
    assert!(note(&fixture, "global/window").contains("could not be released"));
}

#[test]
fn a_key_pressed_right_after_the_recorder_opened_is_recorded() {
    let fixture = Fixture::new();
    fixture.go_to("window/preview");
    fixture.tap(Key::Return);
    fixture.record("F7", false, false, false);
    fixture.release();
    assert_eq!(fixture.key("window/preview"), "F7");
}

#[test]
fn a_quick_second_enter_of_the_number_pad_is_not_recorded_either() {
    let fixture = Fixture::new();
    fixture.go_to("window/paste");
    fixture.press(Key::Delete);
    fixture.go_to("window/paste-plain");
    fixture.tap(Key::Return);
    fixture.record("NumpadEnter", false, false, false);
    fixture.up("NumpadEnter");
    assert_eq!(fixture.key("window/paste-plain"), "Shift+Enter");
}

#[test]
fn a_key_that_does_nothing_says_so_before_any_warning() {
    let fixture = Fixture::new();
    let keys = on("Ctrl+V", "Cmd+V");
    {
        let app = &mut *fixture.app.borrow_mut();
        app.keymap.bind("delete", Some(keys)).unwrap();
        app.settings.command_hotkeys = vec![CommandHotkey {
            command: "pause".into(),
            keys: keys.into(),
        }];
        let wanted = app.wanted();
        app.table.fill(&app.system, &wanted);
    }
    refill(
        &fixture.frame,
        &mut fixture.app.borrow_mut(),
        &fixture.model,
    );
    let said = note(&fixture, "window/delete");
    assert!(said.contains("does nothing here"), "{said}");
}

#[test]
fn a_red_row_without_a_key_offers_remove_to_the_mouse() {
    let fixture = Fixture::new();
    let same = |command: &str| CommandHotkey {
        command: command.into(),
        keys: "Ctrl+Alt+F1".into(),
    };
    {
        let app = &mut *fixture.app.borrow_mut();
        app.settings.command_hotkeys = vec![same("pause"), same("skip-next")];
        let wanted = app.wanted();
        app.table.fill(&app.system, &wanted);
    }
    refill(
        &fixture.frame,
        &mut fixture.app.borrow_mut(),
        &fixture.model,
    );
    wait(1);
    let row = fixture.model.row_data(2).unwrap();
    assert!(row.broken && row.key.is_empty(), "{} {}", row.key, row.note);
    let remove = words(&fixture.app.borrow().lang).remove;
    let at = hover_word(&fixture, 2, &remove);
    click_at(&fixture, at);
    assert_eq!(note(&fixture, "global/command/skip-next"), "");
}

#[test]
fn a_key_of_the_system_is_refused_while_it_is_held() {
    let fixture = Fixture::new();
    fixture.go_to("window/delete");
    fixture.press(Key::Return);
    fixture.record("F4", false, true, false);
    assert!(fixture.list().get_refused());
    fixture.release();
    assert_eq!(fixture.key("window/delete"), "Delete");
}

#[test]
fn every_key_that_corrects_the_search_is_warned_about() {
    use hoardling::keymap::Warning::Field;
    let held = on("Ctrl", "Cmd");
    let mut silent = Vec::new();
    for keys in [
        "Backspace",
        "Delete",
        "Left",
        "Right",
        "Shift+Z",
        "Shift+Left",
    ] {
        let chord = match keys.strip_prefix("Shift+") {
            Some(key) => on("Ctrl+Shift+", "Shift+Cmd+").to_string() + key,
            None => format!("{held}+{keys}"),
        };
        if keymap::window_warning("keep", &chord) != Some(Field) {
            silent.push(chord);
        }
    }
    assert!(silent.is_empty(), "{silent:?}");
}

#[test]
fn the_window_row_stays_in_a_narrowed_list_when_it_loses_its_key() {
    let fixture = Fixture::new();
    let keys = fixture.key("global/window");
    fixture.list().set_typed(keys.into());
    wait(1);
    fixture.press(Key::Delete);
    let row = fixture.model.iter().find(|row| row.id == "global/window");
    assert!(row.is_some_and(|row| row.note.contains("start it again")));
}

#[test]
fn a_refused_editing_key_leads_to_no_other_editing_key() {
    let fixture = Fixture::new();
    fixture.go_to("window/delete");
    fixture.press(Key::Return);
    fixture.record("Backspace", false, false, false);
    let said = fixture.list().get_message();
    assert!(said.ends_with("Choose another key."), "{said}");
    assert!(!said.contains("Ctrl") && !said.contains("Cmd"), "{said}");
}

#[test]
fn the_window_row_says_how_to_open_it_after_the_screen_was_left() {
    let fixture = Fixture::new();
    fixture.press(Key::Delete);
    fixture.app.borrow_mut().notes.clear();
    refill(
        &fixture.frame,
        &mut fixture.app.borrow_mut(),
        &fixture.model,
    );
    let said = note(&fixture, "global/window");
    assert!(said.contains("start it again"), "{said}");
}

#[test]
fn the_footer_is_told_when_the_marked_row_changes() {
    let fixture = Fixture::new();
    let told = Rc::new(std::cell::Cell::new(0));
    let count = told.clone();
    fixture
        .list()
        .on_marked_changed(move || count.set(count.get() + 1));
    fixture.press(Key::DownArrow);
    assert_eq!(told.get(), 1);
    fixture.press(Key::Delete);
    assert!(told.get() > 1);
}

fn draw(screen: &MinimalSoftwareWindow) -> Vec<Rgb8Pixel> {
    slint::platform::update_timers_and_animations();
    screen.request_redraw();
    let size = screen.size();
    let mut pixels = vec![Rgb8Pixel::default(); (size.width * size.height) as usize];
    screen.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, size.width as usize);
    });
    pixels
}

#[test]
fn the_note_about_a_key_that_does_not_work_is_red() {
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Screen(screen.clone()))).unwrap();
    let fixture = Fixture::on_this_platform("en");
    screen.set_size(PhysicalSize::new(720, 360));
    fixture
        .frame
        .global::<Theme>()
        .set_wanted(ColorScheme::Light);
    let red = |broken: bool| {
        let mut row = fixture.model.row_data(1).unwrap();
        row.note = "This key does not work.".into();
        row.broken = broken;
        fixture.model.set_row_data(1, row);
        wait(1);
        let pixels = draw(&screen);
        let red = |p: &&Rgb8Pixel| p.r > 140 && p.g < 60 && p.b > 30 && p.b < 90;
        pixels.iter().filter(red).count()
    };
    let plain = red(false);
    assert!(red(true) > plain + 20);
}

fn save(screen: &MinimalSoftwareWindow, path: std::path::PathBuf) {
    let size = screen.size();
    let pixels = draw(screen);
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
    let states: [(&str, &str, u32, u32, Set); 17] = [
        ("clips", "en", 720, 360, |f| f.go_to("global/group/3")),
        ("replaced", "en", 720, 360, |f| replace_the_window_key(f)),
        ("german-replaced", "de", 720, 360, |f| {
            replace_the_window_key(f)
        }),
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
        ("german-stuck", "de", 480, 260, |f| {
            f.app.borrow().system.stuck.set(true);
            take_the_window_key(f);
            f.record("Escape", false, false, false);
            f.go_to("global/window");
        }),
        ("german-field", "de", 480, 260, |f| {
            f.go_to("window/delete");
            f.press(Key::Return);
            f.record_command("KeyV", false);
            f.release();
        }),
        ("german-editing", "de", 480, 260, |f| {
            f.go_to("window/delete");
            f.press(Key::Return);
            f.record("Tab", false, false, false);
        }),
        ("german-no-window-key", "de", 480, 180, |f| {
            f.press(Key::Delete);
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
