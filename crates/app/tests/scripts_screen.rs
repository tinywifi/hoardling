// The app is built without an edition of the Slint language, and so are its screens here. Slint warns
// about that with a deprecated constant.
#![allow(deprecated)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use changes::ChangeRows;
use hoardling::edit_view::{Comparison, comparison};
use hoardling::lang::Lang;
use hoardling::scripts::{Listed, Report, Said, Scripts, Switches, Use};
use hoardling_core::script::{Outcome, ScriptClip};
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
    import { Descriptions, Help } from "../ui/describe.slint";
    import { ScriptChange, ScriptList, ScriptRow, ScriptWords, ScriptsScreen } from "../ui/scripts.slint";
    import { ChangeKind, ChangeLine, ChangeRow } from "../ui/changes.slint";

    export { ChangeKind, ChangeLine, ChangeRow, Help, ScriptChange, ScriptList, ScriptRow, ScriptWords, Theme }

    export component Frame inherits Window {
        out property <bool> previewing: screen.previewing;
        out property <bool> can-run: screen.can-run;
        out property <bool> can-edit: screen.can-edit;
        out property <bool> can-switch: screen.can-switch;
        callback escaped();

        public function open() { screen.open(); }

        preferred-width: 720px;
        preferred-height: 360px;
        background: Theme.surface;
        default-font-size: Theme.body;

        Descriptions {
            FocusScope {
                focus-on-click: false;
                focus-on-tab-navigation: false;
                key-pressed(event) => {
                    if event.text == Key.Escape {
                        root.escaped();
                        return accept;
                    }
                    return reject;
                }

                screen := ScriptsScreen { }
            }
        }
    }
}

// The rows of the comparison, as the comparison screen makes them.
#[path = "clip_screens/changes.rs"]
#[allow(dead_code)]
mod changes;

// What the feature task copies from here on: how the global is filled and what each callback does.

struct App {
    lang: Lang,
    language: String,
    scripts: Scripts,
    folder: std::path::PathBuf,
    /// What the settings allow. The names of the scripts that are off are in `off`.
    switches: Switches<'static>,
    off: Vec<String>,
    /// The selected clip.
    clip: ScriptClip,
    /// How the last run of a script ended, and what it told.
    last: HashMap<String, (String, Option<Report>)>,
    /// The settings that a notice asked to open.
    opened: Vec<&'static str>,
    /// A run that waits for a yes.
    pending: Option<(String, ScriptClip)>,
}

/// The longest text of a clip that the question shows.
const SHOWN: usize = 4000;

fn help(label: String, description: String) -> Help {
    Help {
        label: label.into(),
        description: description.into(),
        cost: "".into(),
    }
}

fn words(lang: &Lang) -> ScriptWords {
    let say = |key: &str| SharedString::from(lang.say(key, &[]));
    ScriptWords {
        list: say("scripts.list"),
        empty: say("scripts.empty"),
        off: say("scripts.off"),
        run: say("scripts.run"),
        edit: say("scripts.edit"),
        now: say("scripts.now"),
        after: say("scripts.after"),
        change: say("scripts.change"),
    }
}

impl App {
    fn say(&self, key: &str) -> String {
        self.lang.say(key, &[])
    }

    fn row(&self, listed: Listed) -> ScriptRow {
        let used = match listed.used {
            Some(Use::Copy) => "copy",
            Some(Use::Paste) => "paste",
            Some(Use::Demand) => "demand",
            None => "unknown",
        };
        let problem = listed.problem.map(|fault| fault.sentence(&self.lang));
        let (result, said) = self.last.get(&listed.name).cloned().unwrap_or_default();
        let said = said.map_or_else(String::new, |report| report.sentence(&self.lang));
        let failed = result == self.say("scripts.result.failed");
        let cannot_run = problem.is_some().then(|| self.say("scripts.cannot-run"));
        ScriptRow {
            help: help(listed.name, self.say(&format!("scripts.runs.{used}"))),
            used: self.say(&format!("scripts.use.{used}")).into(),
            state: cannot_run.clone().unwrap_or_default().into(),
            result: result.into(),
            wrong: cannot_run.is_some() || failed,
            on: listed.on,
            can_run: self.switches.scripts
                && listed.on
                && problem.is_none()
                && listed.used == Some(Use::Demand),
            problem: problem.unwrap_or(said).into(),
        }
    }

    fn rows(&mut self) -> Result<Vec<ScriptRow>, Said> {
        let listed = self.scripts.list(Instant::now(), &self.off)?;
        Ok(listed.into_iter().map(|listed| self.row(listed)).collect())
    }

    /// What the settings and the process allow, in words.
    fn notice(&self) -> String {
        if !self.switches.scripts {
            String::new()
        } else if self.switches.elevated {
            self.say("scripts.elevated")
        } else if !self.switches.outside_programs {
            self.say("scripts.no-programs")
        } else {
            String::new()
        }
    }
}

/// Changes the rows in place, so that the focus stays. The marked script keeps the mark.
fn refill(frame: &Frame, app: &mut App, model: &VecModel<ScriptRow>) {
    let list = frame.global::<ScriptList>();
    let marked = model.row_data(list.get_current() as usize);
    list.set_off(!app.switches.scripts);
    list.set_notice(app.notice().into());
    list.set_notice_opens(app.switches.scripts && !app.switches.elevated);
    match app.rows() {
        Ok(rows) => {
            let current = marked.and_then(|marked| {
                rows.iter()
                    .position(|row| row.help.label == marked.help.label)
            });
            model.set_vec(rows);
            list.set_current(current.map_or(0, |at| at as i32));
        }
        Err(why) => list.set_message(why.sentence(&app.lang).into()),
    }
}

fn shown(text: Option<String>) -> String {
    let text = text.unwrap_or_default();
    match text.char_indices().nth(SHOWN) {
        Some((end, _)) => format!("{}\u{2026}", &text[..end]),
        None => text,
    }
}

/// Runs a script on a copy of the selected clip and asks before anything changes.
fn run(frame: &Frame, app: &mut App, model: &VecModel<ScriptRow>, name: &str) {
    let list = frame.global::<ScriptList>();
    let programs = |_: &str, _: &str| Err("the program could not be started".to_string());
    let clip = app.clip.clone();
    let switches = Switches {
        off: &app.off,
        ..app.switches
    };
    let ran = app
        .scripts
        .on_demand(name, clip.clone(), switches, &programs, &Instant::now);
    let named = |key: &str| app.lang.say(key, &[("name", name)]);
    let mut changes = Vec::new();
    let mut lines = None;
    let mut drops = false;
    let mut heading = String::new();
    // An error stands on the row, so the line under the list does not say it again.
    let mut message = String::new();
    let mut result = "failed";
    if !ran.failed && ran.error.is_none() {
        match ran.outcome {
            Outcome::Skip => {
                drops = true;
                heading = named("scripts.would-drop");
                result = "dropped";
                app.pending = None;
            }
            Outcome::Keep(changed) => {
                if clip.text != changed.text
                    && let Comparison::Rows(rows) =
                        comparison(clip.text.as_deref(), changed.text.as_deref())
                {
                    lines = Some(ChangeRows::new(rows, Lang::new(&app.language, &[])));
                }
                for (what, before, after) in [
                    ("scripts.what-title", &clip.title, &changed.title),
                    ("scripts.what-group", &clip.group, &changed.group),
                ] {
                    if before != after {
                        changes.push(ScriptChange {
                            what: app.say(what).into(),
                            before: shown(before.clone()).into(),
                            after: shown(after.clone()).into(),
                        });
                    }
                }
                if changes.is_empty() && clip.text == changed.text {
                    message = named("scripts.no-change");
                    result = "unchanged";
                } else {
                    heading = named("scripts.would-change");
                    result = "changed";
                    app.pending = Some((name.into(), changed));
                }
            }
        }
    }
    let result = app.say(&format!("scripts.result.{result}"));
    app.last.insert(name.into(), (result, ran.error));
    refill(frame, app, model);
    list.set_message(message.into());
    list.set_changes(ModelRc::new(VecModel::from(changes)));
    let firsts = lines.as_ref().map(|rows| rows.firsts().to_vec());
    list.set_line_changes(ModelRc::new(VecModel::from(firsts.unwrap_or_default())));
    list.set_lines(lines.map_or_else(ModelRc::default, ModelRc::new));
    list.set_drops(drops);
    list.set_preview(heading.into());
}

fn close_question(frame: &Frame) {
    let list = frame.global::<ScriptList>();
    list.set_preview("".into());
    list.set_changes(ModelRc::default());
    list.set_line_changes(ModelRc::default());
    list.set_lines(ModelRc::default());
}

/// The script that the example button writes.
const EXAMPLE: &str = r#"// use: demand
// Leaves out the spaces and empty lines at the end.
if clip.text != () && clip.text.bytes <= 65536 {
    clip.text = replace(clip.text, "\\s+$", "");
}
"#;

fn connect(frame: &Frame, app: &Rc<RefCell<App>>, model: &Rc<VecModel<ScriptRow>>) {
    let list = frame.global::<ScriptList>();
    {
        let app = app.borrow();
        let say = |key: &str| app.say(key);
        list.set_words(words(&app.lang));
        list.set_folder_help(help(say("scripts.folder"), say("scripts.folder-text")));
        list.set_example_help(help(say("scripts.example"), say("scripts.example-text")));
        list.set_apply_help(help(say("scripts.apply"), say("scripts.apply-text")));
        list.set_lines_help(help(say("scripts.what-text"), String::new()));
        list.set_discard_help(help(say("scripts.discard"), say("scripts.discard-text")));
        let entry = hoardling::help::entry("scripts").unwrap();
        list.set_switch_help(help(
            app.lang.label(entry).into(),
            app.lang.text(entry).into(),
        ));
    }
    list.set_rows(model.clone().into());
    refill(frame, &mut app.borrow_mut(), model);

    let (weak, a, m) = (frame.as_weak(), app.clone(), model.clone());
    list.on_run(move |name| run(&weak.unwrap(), &mut a.borrow_mut(), &m, &name));
    let weak = frame.as_weak();
    let a = app.clone();
    list.on_apply(move || {
        let mut app = a.borrow_mut();
        if let Some((_, clip)) = app.pending.take() {
            app.clip = clip;
        }
        close_question(&weak.unwrap());
    });
    let (weak, a) = (frame.as_weak(), app.clone());
    list.on_discard(move || {
        a.borrow_mut().pending = None;
        close_question(&weak.unwrap());
    });
    let (weak, a, m) = (frame.as_weak(), app.clone(), model.clone());
    list.on_switch(move |name, on| {
        let mut app = a.borrow_mut();
        app.off.retain(|off| off != name.as_str());
        if !on {
            app.off.push(name.into());
        }
        refill(&weak.unwrap(), &mut app, &m);
    });
    let a = app.clone();
    list.on_open_setting(move || a.borrow_mut().opened.push("outside-programs"));
    let (weak, a, m) = (frame.as_weak(), app.clone(), model.clone());
    list.on_turn_on(move || {
        let mut app = a.borrow_mut();
        app.switches.scripts = true;
        refill(&weak.unwrap(), &mut app, &m);
    });
    let (weak, a, m) = (frame.as_weak(), app.clone(), model.clone());
    list.on_add_example(move || {
        let mut app = a.borrow_mut();
        let file = app.folder.join("trim.rhai");
        let written =
            std::fs::create_dir_all(&app.folder).and_then(|()| std::fs::write(file, EXAMPLE));
        match written {
            Ok(()) => refill(&weak.unwrap(), &mut app, &m),
            Err(error) => weak
                .unwrap()
                .global::<ScriptList>()
                .set_message(error.to_string().into()),
        }
    });
}

// What the tests and the pictures need.

const FILES: [(&str, &str); 5] = [
    (
        "10-drop-passwords.rhai",
        "// use: copy\nif clip.app == \"KeePassXC.exe\" { skip(); }\n",
    ),
    (
        "20-clean-links.rhai",
        "// use: copy\nif clip.text != () {\n    clip.text = replace(clip.text, \"[?&]utm_[a-z_]+=[^&#]*\", \"\");\n}\n",
    ),
    (
        "quote for mail.rhai",
        "// use: demand\nif clip.text != () {\n    clip.text = \"> \" + replace(clip.text, \"\\n\", \"\\n> \");\n}\n",
    ),
    (
        "sort lines.rhai",
        "// use: demand\nclip.text = run(\"sort\", clip.text);\n",
    ),
    (
        "tidy code.rhai",
        "// use: paste\nif clip.text != () {\n    clip.text = replace(clip.text, \"\\\\s+$\", \"\"\n}\n",
    ),
];

const CLIP: &str = "Could we move Thursday's call to 14:00?\nThe room is taken until then.\nMira";

struct Fixture {
    frame: Frame,
    app: Rc<RefCell<App>>,
    model: Rc<VecModel<ScriptRow>>,
    asked: Rc<RefCell<Vec<String>>>,
    folder: tempfile::TempDir,
}

fn write(folder: &Path, files: &[(&str, &str)]) {
    std::fs::create_dir_all(folder.join("scripts")).unwrap();
    for (name, text) in files {
        std::fs::write(folder.join("scripts").join(name), text).unwrap();
    }
}

impl Fixture {
    fn new(files: &[(&str, &str)]) -> Self {
        i_slint_backend_testing::init_no_event_loop();
        Self::on_this_platform("en", files, true)
    }

    fn on_this_platform(language: &str, files: &[(&str, &str)], on: bool) -> Self {
        let folder = tempfile::tempdir().unwrap();
        if !files.is_empty() {
            write(folder.path(), files);
        }
        let frame = Frame::new().unwrap();
        let app = Rc::new(RefCell::new(App {
            lang: Lang::new(language, &[]),
            language: language.into(),
            scripts: Scripts::new(folder.path()),
            folder: folder.path().join("scripts"),
            switches: Switches {
                scripts: on,
                outside_programs: false,
                elevated: false,
                off: &[],
            },
            off: Vec::new(),
            clip: ScriptClip {
                text: Some(CLIP.into()),
                app: None,
                title: None,
                group: None,
            },
            last: HashMap::new(),
            pending: None,
            opened: Vec::new(),
        }));
        let model = Rc::new(VecModel::default());
        connect(&frame, &app, &model);
        let asked = Rc::new(RefCell::new(Vec::new()));
        let list = frame.global::<ScriptList>();
        let log = asked.clone();
        list.on_edit(move |name| log.borrow_mut().push(format!("edit {name}")));
        let log = asked.clone();
        list.on_open_folder(move || log.borrow_mut().push("folder".into()));
        let log = asked.clone();
        frame.on_escaped(move || log.borrow_mut().push("escaped".into()));
        frame.show().unwrap();
        let fixture = Fixture {
            frame,
            app,
            model,
            asked,
            folder,
        };
        fixture.send(WindowEvent::WindowActiveChanged(true));
        fixture.frame.invoke_open();
        wait(1);
        fixture
    }

    fn list(&self) -> ScriptList<'_> {
        self.frame.global::<ScriptList>()
    }

    fn send(&self, event: WindowEvent) {
        self.frame.window().dispatch_event(event);
        wait(2);
    }

    fn press(&self, key: impl Into<SharedString>) {
        let text = key.into();
        self.send(WindowEvent::KeyPressed { text: text.clone() });
        self.send(WindowEvent::KeyReleased { text });
    }

    fn click(&self, element: &ElementHandle) {
        let (at, size) = (element.absolute_position(), element.size());
        let position = LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0);
        let button = PointerEventButton::Left;
        self.send(WindowEvent::PointerMoved { position });
        self.send(WindowEvent::PointerPressed { position, button });
        self.send(WindowEvent::PointerReleased { position, button });
    }

    fn find(&self, label: &str) -> Option<ElementHandle> {
        ElementHandle::find_by_accessible_label(&self.frame, label).next()
    }

    fn switch(&self, name: &str) -> ElementHandle {
        ElementHandle::find_by_accessible_label(&self.frame, name)
            .find(|found| found.accessible_role() == Some(AccessibleRole::Switch))
            .unwrap()
    }

    fn rows_in_view(&self) -> Vec<ElementHandle> {
        ElementQuery::from_root(&self.frame)
            .match_accessible_role(AccessibleRole::ListItem)
            .find_all()
    }

    fn marked(&self) -> ScriptRow {
        self.model
            .row_data(self.list().get_current() as usize)
            .unwrap()
    }

    fn go_to(&self, name: &str) {
        let at = self.model.iter().position(|row| row.help.label == name);
        self.press(Key::Home);
        for _ in 0..at.unwrap() {
            self.press(Key::DownArrow);
        }
        assert_eq!(self.marked().help.label, name);
    }
}

fn wait(millis: u64) {
    mock_elapsed_time(Duration::from_millis(millis));
}

#[test]
fn a_script_is_switched_off_alone_and_keeps_that_while_all_are_off() {
    let fixture = Fixture::new(&FILES);
    fixture.go_to("quote for mail");
    fixture.press(" ");
    assert!(!fixture.marked().on && !fixture.marked().can_run);
    assert_eq!(fixture.app.borrow().off, ["quote for mail"]);
    fixture.press(Key::Return);
    assert!(!fixture.frame.get_previewing());

    fixture.app.borrow_mut().switches.scripts = false;
    refill(
        &fixture.frame,
        &mut fixture.app.borrow_mut(),
        &fixture.model,
    );
    wait(1);
    assert!(!fixture.frame.get_can_switch());
    fixture.press(" ");
    let switch = fixture.switch("quote for mail");
    switch.invoke_accessible_default_action();
    wait(1);
    assert_eq!(fixture.app.borrow().off, ["quote for mail"]);
    assert_eq!(switch.accessible_enabled(), Some(false));

    fixture.app.borrow_mut().switches.scripts = true;
    refill(
        &fixture.frame,
        &mut fixture.app.borrow_mut(),
        &fixture.model,
    );
    wait(1);
    let switch = fixture.switch("quote for mail");
    assert_eq!(switch.accessible_checked(), Some(false));
    fixture.click(&switch);
    assert!(fixture.marked().on);
    assert!(fixture.app.borrow().off.is_empty());
}

#[test]
fn a_script_that_cannot_be_read_still_has_a_switch() {
    let fixture = Fixture::new(&FILES);
    let switch = fixture.switch("tidy code");
    fixture.click(&switch);
    assert_eq!(fixture.app.borrow().off, ["tidy code"]);
    assert_eq!(fixture.marked().state, "cannot run");
}

#[test]
fn a_run_asks_before_it_changes_the_clip() {
    let fixture = Fixture::new(&FILES);
    fixture.go_to("quote for mail");
    assert!(fixture.frame.get_can_run());
    fixture.press(Key::Return);
    assert!(fixture.frame.get_previewing());
    let spoken: Vec<_> = fixture
        .list()
        .get_lines()
        .iter()
        .map(|r| r.spoken)
        .collect();
    assert!(spoken[0].starts_with("Changed: Could"), "{}", spoken[0]);
    assert!(spoken[0].contains("> Could"), "{}", spoken[0]);
    assert_eq!(fixture.list().get_changes().row_count(), 0);
    assert_eq!(fixture.app.borrow().clip.text.as_deref(), Some(CLIP));

    // The focus is on the answer that changes nothing.
    fixture.press(Key::Return);
    assert!(!fixture.frame.get_previewing());
    assert_eq!(fixture.app.borrow().clip.text.as_deref(), Some(CLIP));

    // And the list has the focus again.
    fixture.press(Key::Return);
    assert!(fixture.frame.get_previewing());
    fixture.press(Key::Tab);
    fixture.press(Key::Return);
    assert!(!fixture.frame.get_previewing());
    let text = fixture.app.borrow().clip.text.clone().unwrap();
    assert!(text.starts_with("> Could"));
}

#[test]
fn escape_leaves_the_question_and_not_the_screen() {
    let fixture = Fixture::new(&FILES);
    fixture.go_to("quote for mail");
    fixture.press(Key::Return);
    fixture.press(Key::Escape);
    assert!(!fixture.frame.get_previewing());
    assert!(fixture.asked.borrow().is_empty());
    fixture.press(Key::Escape);
    assert_eq!(*fixture.asked.borrow(), ["escaped"]);
}

#[test]
fn a_failed_run_is_said_with_its_line_on_the_row() {
    let fixture = Fixture::new(&FILES);
    fixture.go_to("sort lines");
    fixture.press(Key::Return);
    assert!(!fixture.frame.get_previewing());
    let row = fixture.marked();
    assert_eq!(row.result, "failed");
    assert!(row.problem.contains("at line 2"), "{}", row.problem);
    assert!(row.problem.contains("Let scripts start programs"));

    // A file that cannot run says why, and cannot be run.
    fixture.go_to("tidy code");
    assert_eq!(fixture.marked().state, "cannot run");
    assert!(fixture.marked().problem.contains("mistake"));
    assert!(!fixture.frame.get_can_run());
}

#[test]
fn the_keyboard_and_the_mouse_edit_and_open_the_folder() {
    let fixture = Fixture::new(&FILES);
    fixture.send(WindowEvent::KeyPressed {
        text: Key::Shift.into(),
    });
    fixture.press(Key::Return);
    fixture.send(WindowEvent::KeyReleased {
        text: Key::Shift.into(),
    });
    fixture.press(Key::Tab);
    fixture.press(Key::Return);
    assert_eq!(
        *fixture.asked.borrow(),
        ["edit 10-drop-passwords", "folder"]
    );

    let row = &fixture.rows_in_view()[1];
    let at = row.absolute_position();
    fixture.send(WindowEvent::PointerMoved {
        position: LogicalPosition::new(at.x + 80.0, at.y + 10.0),
    });
    let edit = fixture.find("Edit").unwrap();
    fixture.click(&edit);
    assert_eq!(
        fixture.asked.borrow().last().unwrap(),
        "edit 20-clean-links"
    );
}

#[test]
fn an_empty_list_offers_the_example() {
    let fixture = Fixture::new(&[]);
    assert!(
        fixture
            .find(&words(&fixture.app.borrow().lang).empty)
            .is_some()
    );
    fixture.press(Key::Return);
    assert_eq!(fixture.model.row_count(), 1);
    assert_eq!(fixture.marked().help.label, "trim");
    assert!(fixture.marked().can_run, "{}", fixture.marked().problem);
    assert!(fixture.folder.path().join("scripts/trim.rhai").exists());
}

#[test]
fn switched_off_scripts_say_so_and_offer_the_switch() {
    i_slint_backend_testing::init_no_event_loop();
    let fixture = Fixture::on_this_platform("en", &FILES, false);
    assert!(fixture.model.iter().all(|row| !row.can_run));
    let off = words(&fixture.app.borrow().lang).off;
    assert!(fixture.find(&off).is_some());
    let switch = ElementQuery::from_root(&fixture.frame)
        .match_accessible_role(AccessibleRole::Switch)
        .find_first()
        .unwrap();
    assert_eq!(switch.accessible_checked(), Some(false));
    switch.invoke_accessible_default_action();
    wait(2);
    assert!(fixture.find(&off).is_none());
    assert!(fixture.marked().can_run || fixture.marked().state.is_empty());
    assert!(
        fixture
            .list()
            .get_notice()
            .contains("Let scripts start programs")
    );
}

#[test]
fn a_screen_reader_gets_names_states_and_descriptions() {
    let fixture = Fixture::new(&FILES);
    let list = ElementQuery::from_root(&fixture.frame)
        .match_accessible_role(AccessibleRole::List)
        .find_first()
        .unwrap();
    assert_eq!(list.accessible_label().unwrap(), "Scripts");
    assert_eq!(list.accessible_item_count(), Some(5));
    let rows = fixture.rows_in_view();
    assert_eq!(
        rows[0].accessible_label().unwrap(),
        "10-drop-passwords, on copy"
    );
    assert_eq!(
        rows[0].accessible_description().unwrap(),
        "Runs on every copy."
    );
    assert_eq!(rows[0].accessible_item_selected(), Some(true));
}

#[test]
fn a_changed_model_keeps_the_focus_and_the_marked_script() {
    let fixture = Fixture::new(&FILES);
    fixture.go_to("sort lines");
    write(
        fixture.folder.path(),
        &[("00-first.rhai", "// use: copy\n")],
    );
    refill(
        &fixture.frame,
        &mut fixture.app.borrow_mut(),
        &fixture.model,
    );
    wait(2);
    assert_eq!(fixture.marked().help.label, "sort lines");
    fixture.press(Key::DownArrow);
    assert_eq!(fixture.marked().help.label, "tidy code");
}

#[test]
fn the_keys_scroll_a_long_question() {
    let fixture = Fixture::new(&FILES);
    fixture.app.borrow_mut().clip.text = Some(CLIP.repeat(30));
    fixture.go_to("quote for mail");
    fixture.press(Key::Return);
    let shown = || {
        let rows = fixture.rows_in_view();
        let at = |row: &ElementHandle| (row.accessible_label(), row.absolute_position().y);
        rows.iter().map(at).collect::<Vec<_>>()
    };
    let start = shown();
    fixture.press(Key::PageDown);
    assert_ne!(shown(), start);
    fixture.press(Key::PageUp);
    assert_eq!(shown(), start);
}

#[test]
fn a_change_of_the_title_alone_is_one_line_and_a_dropped_clip_is_not_the_filled_answer() {
    let fixture = Fixture::new(&[
        ("name.rhai", "// use: demand\nclip.title = \"Mail\";\n"),
        ("throw away.rhai", "// use: demand\nskip();\n"),
    ]);
    fixture.go_to("name");
    fixture.press(Key::Return);
    let change = fixture.list().get_changes().row_data(0).unwrap();
    assert_eq!((&*change.before, &*change.after), ("", "Mail"));
    assert_eq!(fixture.list().get_lines().row_count(), 0);
    assert!(!fixture.list().get_drops());
    fixture.press(Key::Escape);
    wait(2);
    fixture.go_to("throw away");
    fixture.press(Key::Return);
    assert!(fixture.list().get_drops());
}

#[test]
fn the_notice_opens_the_setting_it_names() {
    let fixture = Fixture::new(&FILES);
    let notice = fixture.app.borrow().notice();
    let change = fixture.app.borrow().say("scripts.change");
    let bar = fixture.find(&format!("{notice} {change}")).unwrap();
    bar.invoke_accessible_default_action();
    wait(1);
    assert_eq!(fixture.app.borrow().opened, ["outside-programs"]);
}

#[test]
fn only_the_rows_in_view_are_built() {
    let fixture = Fixture::new(&FILES);
    let row = fixture.model.row_data(0).unwrap();
    fixture.model.set_vec(vec![row; 1000]);
    wait(2);
    assert!(fixture.rows_in_view().len() < 30);
    fixture.press(Key::End);
    assert_eq!(fixture.list().get_current(), 999);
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

/// PICTURES=<folder> cargo test -p hoardling --test scripts_screen -- --ignored
#[test]
#[ignore = "draws pictures for a person to look at"]
fn pictures() {
    let folder = std::path::PathBuf::from(std::env::var_os("PICTURES").expect("PICTURES is set"));
    std::fs::create_dir_all(&folder).unwrap();
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Screen(screen.clone()))).unwrap();

    type Set = fn(&Fixture);
    type State = (
        &'static str,
        &'static str,
        u32,
        u32,
        &'static [(&'static str, &'static str)],
        bool,
        Set,
    );
    let states: [State; 11] = [
        ("switched", "en", 720, 360, &FILES, true, |f| {
            f.go_to("quote for mail");
            f.press(" ");
        }),
        ("rest", "en", 720, 360, &FILES, true, |_| ()),
        ("failed", "en", 720, 360, &FILES, true, |f| {
            f.go_to("sort lines");
            f.press(Key::Return);
        }),
        ("question", "en", 720, 360, &FILES, true, |f| {
            f.go_to("quote for mail");
            f.press(Key::Return);
        }),
        ("hover", "en", 720, 360, &FILES, true, |f| {
            let row = &f.rows_in_view()[2];
            let at = row.absolute_position();
            f.send(WindowEvent::PointerMoved {
                position: LogicalPosition::new(at.x + 80.0, at.y + 10.0),
            });
            wait(600);
        }),
        ("long", "en", 720, 360, &FILES, true, |f| {
            let rows: Vec<_> = f.model.iter().collect();
            f.model
                .set_vec(rows.iter().cloned().cycle().take(20).collect::<Vec<_>>());
            wait(2);
            f.go_to("quote for mail");
        }),
        ("question-long", "en", 480, 260, &FILES, true, |f| {
            f.app.borrow_mut().clip.text = Some(CLIP.repeat(8));
            f.go_to("quote for mail");
            f.press(Key::Return);
        }),
        ("empty", "en", 720, 360, &[], true, |_| ()),
        ("off", "en", 720, 360, &FILES, false, |_| ()),
        ("german-narrow", "de", 480, 180, &FILES, true, |f| {
            f.go_to("tidy code")
        }),
        ("german-question", "de", 480, 260, &FILES, true, |f| {
            f.go_to("quote for mail");
            f.press(Key::Return);
        }),
    ];
    for (theme, scheme) in [("light", ColorScheme::Light), ("dark", ColorScheme::Dark)] {
        for scale in [1, 2] {
            for (name, language, width, height, files, on, set) in states {
                let fixture = Fixture::on_this_platform(language, files, on);
                let scale_factor = scale as f32;
                fixture.send(WindowEvent::ScaleFactorChanged { scale_factor });
                screen.set_size(PhysicalSize::new(width * scale, height * scale));
                fixture.frame.global::<Theme>().set_wanted(scheme);
                wait(2);
                set(&fixture);
                wait(2);
                save(
                    &screen,
                    folder.join(format!("{name}-{theme}-{scale}00.png")),
                );
            }
        }
    }
}
