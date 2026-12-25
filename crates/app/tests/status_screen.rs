// The app is built without an edition of the Slint language, and so is the screen here. Slint warns
// about that with a deprecated constant.
#![allow(deprecated)]

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use hoardling::health::{self, Health, ListenerFault, Recording};
use hoardling::help;
use hoardling::lang::Lang;
use hoardling::startup::{self, Checked, Elevation, LoginEntry, ProblemKind, Prompt};
use hoardling::transfer_view::{BackupFile, restore_list};
use hoardling_sys::{Blocked, HotkeyProblem, Pasted};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery, mock_elapsed_time};
use slint::language::ColorScheme;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Key, Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{
    ComponentHandle, LogicalPosition, LogicalSize, Model, ModelRc, PhysicalSize, PlatformError,
    Rgb8Pixel, SharedString, VecModel,
};

slint::slint! {
    import { Theme } from "../ui/theme.slint";
    import { Describe, Descriptions, Help } from "../ui/describe.slint";
    import { QuietLabel } from "../ui/parts.slint";
    import { Condition, StatusFact, StatusPoint, StatusScreen } from "../ui/status.slint";

    export { Condition, Describe, Help, StatusFact, StatusPoint, Theme }

    export struct FooterKey { key: string, action: string }

    // Stands in for the frame of the window, which draws the head and the footer.
    export component Frame inherits Window {
        in property <[FooterKey]> keys;
        callback escaped();

        public function open() { screen.open(); }

        preferred-width: 720px;
        preferred-height: 440px;
        min-width: 480px;
        min-height: 260px;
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

                VerticalLayout {
                    Rectangle {
                        height: 48px;

                        QuietLabel {
                            x: Theme.edge;
                            text: Condition.title;
                            font-size: 15px;
                            accessible-role: none;
                        }
                    }

                    Rectangle {
                        height: 1px;
                        background: Theme.line;
                    }

                    screen := StatusScreen { vertical-stretch: 1; }

                    Rectangle {
                        height: 1px;
                        background: Theme.line;
                    }

                    Rectangle {
                        height: 32px;

                        HorizontalLayout {
                            x: Theme.edge;
                            width: self.preferred-width;
                            spacing: 2 * Theme.gap;

                            for shown in root.keys: HorizontalLayout {
                                spacing: 5px;

                                QuietLabel {
                                    text: shown.key;
                                    color: Theme.text;
                                }

                                QuietLabel { text: shown.action; }
                            }
                        }
                    }
                }
            }
        }

        Rectangle {
            border-width: 1px;
            border-color: Theme.mark;
        }
    }
}

// What the feature task can copy.

/// Everything the screen is filled from. The app has it from its own parts.
struct Known {
    health: health::Status,
    /// The clock time of the pause, as the language writes it. `Health` does not know it.
    paused_since: Option<String>,
    /// From `startup::start_problems`.
    start: Vec<startup::Problem>,
    wants_login: bool,
    /// What `check_login_entry` was given, without the error.
    login: Option<Result<LoginEntry, ()>>,
    /// The notice of `instance::claim`.
    folder: Option<String>,
    /// The last `tell` of the backup plan, until a backup is made.
    backup_failed: Option<String>,
    backups_on: bool,
    /// How long ago, in words.
    last_backup: Option<String>,
    elevated: bool,
    elevation: Option<Elevation>,
    prompt: Option<Prompt>,
    removable: bool,
    /// The folder of this copy has the file `portable`.
    portable: bool,
    clips: u64,
    size: String,
    sync: bool,
    /// The version in `Checked::Newer`.
    newer: Option<String>,
    checked: Option<Checked>,
    log: PathBuf,
}

fn words(lang: &Lang, act: &str) -> Help {
    Help {
        label: lang.say(&format!("status.act.{act}"), &[]).into(),
        description: lang.say(&format!("status.act-text.{act}"), &[]).into(),
        cost: SharedString::new(),
    }
}

fn setting(lang: &Lang, id: &str) -> String {
    lang.label(help::entry(id).unwrap()).to_string()
}

/// A fault that has its words in `status.what` and `status.todo`. `named` is a setting.
fn fault(lang: &Lang, id: &str, named: &str) -> StatusPoint {
    let mac = cfg!(target_os = "macos") && ["login-other", "login-unread"].contains(&id);
    let todo = format!("status.todo.{id}{}", if mac { "-mac" } else { "" });
    let label = help::entry(named).map_or("", |entry| lang.label(entry));
    StatusPoint {
        id: id.into(),
        fault: true,
        sentence: lang.say(&format!("status.what.{id}"), &[]).into(),
        todo: lang.say(&todo, &[("setting", label)]).into(),
        ..StatusPoint::default()
    }
}

/// A text that the logic has only in English and in one piece.
fn told(id: &str, text: &str) -> StatusPoint {
    let (sentence, todo) = text.split_once(". ").unwrap_or((text, ""));
    StatusPoint {
        id: id.into(),
        fault: true,
        sentence: format!("{}.", sentence.trim_end_matches('.')).into(),
        todo: todo.into(),
        ..StatusPoint::default()
    }
}

fn choice(lang: &Lang, id: &str) -> StatusPoint {
    StatusPoint {
        id: id.into(),
        sentence: lang.say(&format!("status.choice.{id}"), &[]).into(),
        todo: lang.say(&format!("status.choice-todo.{id}"), &[]).into(),
        ..StatusPoint::default()
    }
}

fn health_point(lang: &Lang, problem: &health::Problem, elevated: bool) -> StatusPoint {
    let sentence = problem.sentence(lang);
    let act = match problem.key() {
        "settings" => "settings",
        "not-started" => "try-again",
        "hotkey" => "keys",
        "needs-permission" if !elevated => "allow",
        _ => "",
    };
    let help = |act: &str| match act {
        "" => Help::default(),
        act => words(lang, act),
    };
    StatusPoint {
        id: match problem {
            // There can be several, and no two say the same.
            health::Problem::Hotkey { sentence, .. } => format!("hotkey {sentence}").into(),
            other => other.key().into(),
        },
        fault: true,
        sentence: sentence.into(),
        todo: problem.todo(lang).into(),
        reason: SharedString::new(),
        act: help(act),
        main: false,
        other: help(if act == "settings" {
            "record-anyway"
        } else {
            ""
        }),
    }
}

/// The heaviest first: who can read the clips, what is not saved, what does not work, what does
/// not start, and after them what a person chose.
fn points(lang: &Lang, known: &Known) -> Vec<StatusPoint> {
    let mut points = Vec::new();
    let health = &known.health;
    let mut add = |point: StatusPoint, act: &str, reason: &str| {
        let reason = match reason {
            "" => String::new(),
            reason => lang.say("status.reason", &[("reason", reason)]),
        };
        points.push(StatusPoint {
            act: if act.is_empty() {
                point.act
            } else {
                words(lang, act)
            },
            reason: reason.into(),
            ..point
        });
    };
    let of_health = |problem| health_point(lang, problem, known.elevated);
    let start = |kind| known.start.iter().find(|problem| problem.kind == kind);
    // An administrator copy starts no other program, and a page of the system is one.
    let outside = |act: &'static str| if known.elevated { "" } else { act };

    if let Some(notice) = &known.folder {
        add(told("folder", notice), "", "");
    }
    if let Some(problem) = start(ProblemKind::DataFolder) {
        let point = fault(lang, "data-folder", "");
        add(point, outside("folder"), &problem.reason);
    }
    let broken = start(ProblemKind::Settings);
    if let Some(problem) = &health.recording {
        let reason = broken.map_or("", |broken| broken.reason.as_str());
        add(of_health(problem), "", reason);
    }
    if let Some(problem) = &health.listener {
        add(of_health(problem), "", "");
    }
    if let Some(problem) = &health.pasting {
        add(of_health(problem), "", "");
    }
    for problem in &health.hotkeys {
        add(of_health(problem), "", "");
    }
    if let Some(problem) = broken.filter(|_| health.recording.is_none()) {
        let point = fault(lang, "settings-partly", "");
        add(point, outside("folder"), &problem.reason);
    }
    if let Some(told_once) = &known.backup_failed {
        add(told("backup", told_once), "setting", "");
    }
    if let Some(problem) = start(ProblemKind::LoginEntry) {
        if known.wants_login {
            let point = fault(lang, "login-not-set", "autostart");
            add(point, "setting", &problem.reason);
        } else {
            let point = fault(lang, "login-not-removed", "");
            add(point, outside("startup-apps"), &problem.reason);
        }
    } else {
        match known.login {
            Some(Ok(LoginEntry::Other)) => {
                add(fault(lang, "login-other", "autostart"), "setting", "");
            }
            Some(Ok(LoginEntry::SwitchedOff)) if known.wants_login => {
                add(fault(lang, "login-off", ""), outside("startup-apps"), "");
            }
            Some(Err(())) => add(fault(lang, "login-unread", "autostart"), "setting", ""),
            _ => {}
        }
    }
    match known.prompt {
        Some(Prompt::Ended) => {
            let point = fault(lang, "elevation-ended", "elevated-mode");
            add(point, "setting", "");
        }
        Some(Prompt::Failed) => add(fault(lang, "elevation-failed", ""), "", ""),
        _ => {}
    }
    if known.checked == Some(Checked::Older) {
        add(fault(lang, "update-older", ""), "", "");
    }

    if health.paused {
        let mut point = choice(lang, "paused");
        if let Some(since) = &known.paused_since {
            let said = lang.say("status.choice.paused-since", &[("since", since)]);
            point.sentence = said.into();
        }
        add(point, "resume", "");
    }
    if known.elevated {
        add(choice(lang, "administrator"), "setting", "");
    } else if known.prompt == Some(Prompt::Declined) {
        add(choice(lang, "declined"), "setting", "");
    } else if known.elevation == Some(Elevation::NotAtLogin) {
        add(choice(lang, "login-rights"), "", "");
    }
    if known.removable {
        add(choice(lang, "removable"), "", "");
    }
    let written = known.wants_login && known.login == Some(Ok(LoginEntry::Missing));
    if written && start(ProblemKind::LoginEntry).is_none() {
        add(choice(lang, "login-rewritten"), "", "");
    }
    let can_act = |point: &&mut StatusPoint| point.fault && !point.act.label.is_empty();
    if let Some(first) = points.iter_mut().find(can_act) {
        first.main = true;
    }
    points
}

fn headline(lang: &Lang, points: &[StatusPoint]) -> String {
    match points.iter().filter(|point| point.fault).count() {
        0 => lang.say("status.all-well", &[]),
        faults => lang.count("status.faults", faults as u64, &[]),
    }
}

fn facts(lang: &Lang, known: &Known) -> Vec<StatusFact> {
    let value = |key: &str, values: &[(&str, &str)]| {
        SharedString::from(lang.say(&format!("status.value.{key}"), values))
    };
    let fact = |id: &str, value: SharedString| StatusFact {
        id: id.into(),
        name: lang.say(&format!("status.fact.{id}"), &[]).into(),
        value,
        act: Help::default(),
    };
    let mut facts = Vec::new();
    let health = &known.health;
    let stopped = [&health.recording, &health.listener].map(|problem| {
        let missed = |p: &health::Problem| ["missed-copy", "clipboard-busy"].contains(&p.key());
        problem.as_ref().is_some_and(|problem| !missed(problem))
    });
    // Otherwise a point says it.
    if !health.paused && !stopped.contains(&true) {
        facts.push(fact("recording", value("recording-on", &[])));
    }
    let clips = lang.count("clips", known.clips, &[]);
    let held = value("history", &[("clips", &clips), ("size", &known.size)]);
    facts.push(fact("history", held));
    let backup = match &known.last_backup {
        Some(age) => age.into(),
        None if known.backups_on => value("no-backup", &[]),
        None => value(
            "backup-off",
            &[("setting", &setting(lang, "scheduled-backup"))],
        ),
    };
    facts.push(fact("backup", backup));
    let sync = if known.sync { "sync-on" } else { "sync-off" };
    facts.push(fact("sync", value(sync, &[])));
    let version = env!("CARGO_PKG_VERSION");
    let mut last = fact("version", SharedString::new());
    last.value = match (&known.newer, &known.checked) {
        // The download is the setup, which would put a second copy beside this one.
        (Some(newer), _) if known.portable => value(
            "version-newer-portable",
            &[("version", version), ("newer", newer)],
        ),
        (Some(newer), _) => {
            last.act = words(lang, "download");
            value("version-newer", &[("version", version), ("newer", newer)])
        }
        (None, Some(Checked::UpToDate)) => value("version-newest", &[("version", version)]),
        (None, Some(Checked::Failed(_))) => value("version-failed", &[("version", version)]),
        _ => value("version-unknown", &[("version", version)]),
    };
    facts.push(last);
    facts
}

/// What "Copy the facts" puts on the clipboard, always in English. It names the kinds of faults and
/// not their reasons, which can hold folders and names. `lines` are the last ones of `log::recent`.
fn copied(known: &Known, lines: &[String]) -> String {
    let english = Lang::new("en", &[]);
    let health = &known.health;
    let mut kinds: Vec<&str> = [&health.recording, &health.listener, &health.pasting]
        .into_iter()
        .flatten()
        .chain(&health.hotkeys)
        .map(health::Problem::key)
        .collect();
    kinds.extend(known.start.iter().map(|problem| match problem.kind {
        ProblemKind::DataFolder => "data-folder",
        ProblemKind::Settings => "settings-file",
        ProblemKind::LoginEntry => "login-entry",
    }));
    let named = |on: bool, name| on.then_some(name);
    let states = [
        named(known.folder.is_some(), "folder-was-open"),
        named(known.backup_failed.is_some(), "backup-failed"),
        named(health.paused, "paused"),
        named(known.elevated, "administrator"),
        named(known.removable, "removable-drive"),
        named(known.sync, "sync"),
    ];
    let list = |names: Vec<&str>| match names.is_empty() {
        true => "none".to_string(),
        false => names.join(", "),
    };
    format!(
        "Hoardling {}\nSystem: {} {}\nHistory: {}, {}\nFaults: {}\nStates: {}\n\n{}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        english.count("clips", known.clips, &[]),
        known.size,
        list(kinds),
        list(states.into_iter().flatten().collect()),
        lines.join("\n"),
    )
}

/// Changes the model in place, so that a button keeps the focus while its point stays.
fn update(shown: &VecModel<StatusPoint>, wanted: Vec<StatusPoint>) {
    for at in (0..shown.row_count()).rev() {
        let id = shown.row_data(at).unwrap().id;
        if !wanted.iter().any(|point| point.id == id) {
            shown.remove(at);
        }
    }
    for (at, point) in wanted.into_iter().enumerate() {
        match (at..shown.row_count()).find(|at| shown.row_data(*at).unwrap().id == point.id) {
            Some(old) if old == at => shown.set_row_data(at, point),
            Some(old) => {
                shown.remove(old);
                shown.insert(at, point);
            }
            None => shown.insert(at, point),
        }
    }
}

fn fill(frame: &Frame, lang: &Lang, known: &Known, shown: &VecModel<StatusPoint>) {
    let data = frame.global::<Condition>();
    let say = |key: &str| SharedString::from(lang.say(key, &[]));
    let points = points(lang, known);
    data.set_title(say("status.title"));
    data.set_headline(headline(lang, &points).into());
    update(shown, points);
    data.set_facts(ModelRc::new(VecModel::from(facts(lang, known))));
    data.set_report(say("status.report"));
    data.set_copy_help(words(lang, "copy"));
    if known.elevated {
        let path = known.log.display().to_string();
        data.set_log_help(Help::default());
        data.set_log_place(lang.say("status.log-place", &[("path", &path)]).into());
    } else {
        data.set_log_help(words(lang, "log"));
        data.set_log_place(SharedString::new());
    }
}

// The states that the tests and the pictures show.

fn well(lang: &Lang) -> Known {
    let now = SystemTime::now();
    let made = BackupFile {
        path: "hoardling.db".into(),
        made: now - Duration::from_secs(3 * 3600 + 60),
        size: 50_540_000,
        clips: Some(1204),
    };
    let row = restore_list(lang, vec![made], now).rows.remove(0);
    Known {
        health: health::Status::default(),
        paused_since: None,
        start: Vec::new(),
        wants_login: true,
        login: Some(Ok(LoginEntry::Current)),
        folder: None,
        backup_failed: None,
        backups_on: true,
        last_backup: Some(row.age),
        elevated: false,
        elevation: None,
        prompt: None,
        removable: false,
        portable: false,
        clips: 1204,
        size: row.size,
        sync: false,
        newer: None,
        checked: Some(Checked::UpToDate),
        log: r"C:\Users\mira\AppData\Local\Hoardling\log.txt".into(),
    }
}

fn health_after(events: Vec<health::Event>) -> health::Status {
    let mut health = Health::default();
    for event in events {
        health.handle(event);
    }
    health.status().clone()
}

fn taken(command: &str, keys: &str) -> (String, String, HotkeyProblem) {
    (command.into(), keys.into(), HotkeyProblem::Taken)
}

fn one_fault(lang: &Lang) -> Known {
    Known {
        health: health_after(vec![health::Event::Hotkeys(vec![taken(
            "hotkey",
            "Ctrl+Shift+V",
        )])]),
        ..well(lang)
    }
}

fn four_faults(lang: &Lang) -> Known {
    let broken = Recording::BrokenRule(vec!["skip_patterns".into()]);
    Known {
        health: health_after(vec![
            health::Event::Recording(broken),
            health::Event::Hotkeys(vec![taken("hotkey", "Ctrl+Shift+V")]),
            health::Event::Pasted(Pasted::OnlyCopied(Blocked::ElevatedTarget)),
        ]),
        login: Some(Ok(LoginEntry::SwitchedOff)),
        ..well(lang)
    }
}

fn paused(lang: &Lang) -> Known {
    Known {
        health: health_after(vec![health::Event::Recording(Recording::Paused)]),
        paused_since: Some("14:32".into()),
        ..well(lang)
    }
}

fn administrator(lang: &Lang) -> Known {
    Known {
        elevated: true,
        ..well(lang)
    }
}

struct Fixture {
    frame: Frame,
    lang: Lang,
    shown: Rc<VecModel<StatusPoint>>,
    calls: Rc<RefCell<Vec<String>>>,
}

impl Fixture {
    fn new(known: fn(&Lang) -> Known) -> Self {
        i_slint_backend_testing::init_no_event_loop();
        Self::on_this_platform("en", known)
    }

    fn on_this_platform(code: &str, known: fn(&Lang) -> Known) -> Self {
        let frame = Frame::new().unwrap();
        let lang = Lang::new(code, &[]);
        let shown = Rc::new(VecModel::default());
        let data = frame.global::<Condition>();
        data.set_points(shown.clone().into());
        fill(&frame, &lang, &known(&lang), &shown);

        let calls = Rc::new(RefCell::new(Vec::new()));
        let log = |name: &'static str| {
            let calls = calls.clone();
            move |id: SharedString| calls.borrow_mut().push(format!("{name} {id}"))
        };
        data.on_act(log("act"));
        data.on_act_other(log("other"));
        data.on_act_on_fact(log("fact"));
        let (open, copy, close) = (log("open"), log("copy"), log("esc"));
        data.on_open_log(move || open("log".into()));
        data.on_copy_facts(move || copy("facts".into()));
        frame.on_escaped(move || close("".into()));

        frame.show().unwrap();
        send(&frame, WindowEvent::WindowActiveChanged(true));
        frame.invoke_open();
        wait(5);
        wait(TOO_SOON);
        Self {
            frame,
            lang,
            shown,
            calls,
        }
    }

    fn show(&self, known: Known) {
        fill(&self.frame, &self.lang, &known, &self.shown);
        self.settle();
        wait(TOO_SOON);
    }

    /// Until the page knows whether the button in focus is still there.
    fn settle(&self) {
        for millis in [5, 5, 40, 5, 5] {
            // Asking for the elements makes the rows, as drawing them does.
            self.buttons();
            wait(millis);
        }
    }

    fn resize(&self, width: f32, height: f32) {
        let size = LogicalSize::new(width, height);
        self.frame.window().set_size(size);
        send(&self.frame, WindowEvent::Resized { size });
        self.settle();
        wait(TOO_SOON);
    }

    fn press(&self, key: impl Into<SharedString>) {
        let text = key.into();
        send(&self.frame, WindowEvent::KeyPressed { text: text.clone() });
        send(&self.frame, WindowEvent::KeyReleased { text });
        wait(5);
    }

    fn click(&self, element: &ElementHandle) {
        let (at, size) = (element.absolute_position(), element.size());
        let position = LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0);
        let button = PointerEventButton::Left;
        for event in [
            WindowEvent::PointerMoved { position },
            WindowEvent::PointerPressed { position, button },
            WindowEvent::PointerReleased { position, button },
        ] {
            send(&self.frame, event);
        }
        // What a button does, it does a moment later.
        wait(5);
    }

    fn all(&self, role: AccessibleRole) -> Vec<ElementHandle> {
        ElementQuery::from_root(&self.frame)
            .match_accessible_role(role)
            .find_all()
    }

    fn labels(&self, role: AccessibleRole) -> Vec<String> {
        let labels = self.all(role);
        let labels = labels.iter().filter_map(|part| part.accessible_label());
        labels.map(String::from).collect()
    }

    fn buttons(&self) -> Vec<String> {
        self.labels(AccessibleRole::Button)
    }

    fn button(&self, label: &str) -> ElementHandle {
        let mut all = self.all(AccessibleRole::Button).into_iter();
        all.find(|part| part.accessible_label().is_some_and(|name| name == label))
            .unwrap_or_else(|| panic!("no button {label}: {:?}", self.buttons()))
    }

    fn reads(&self, text: &str) -> bool {
        let texts = self.labels(AccessibleRole::Text);
        texts.iter().any(|label| label == text)
    }

    /// The label of the button in focus, or nothing.
    fn focused(&self) -> String {
        let subject = self.frame.global::<Describe>().get_subject();
        subject.help.label.into()
    }

    fn calls(&self) -> Vec<String> {
        self.calls.take()
    }
}

/// How long a page that has changed works nothing, in milliseconds.
const TOO_SOON: u64 = 500;

fn wait(millis: u64) {
    mock_elapsed_time(Duration::from_millis(millis));
}

fn send(window: &impl ComponentHandle, event: WindowEvent) {
    window.window().dispatch_event(event);
    wait(1);
}

#[test]
fn all_well_is_one_line_and_the_facts() {
    let fixture = Fixture::new(well);
    assert_eq!(fixture.shown.row_count(), 0);
    for text in [
        "Everything works.",
        "Recording: on",
        "History: 1204 clips, 48.2 MB",
        "Last backup: 3 hours ago",
        "Sync: off",
    ] {
        assert!(fixture.reads(text), "{text}");
    }
    let version = format!("Version: {}, the newest", env!("CARGO_PKG_VERSION"));
    assert!(fixture.reads(&version));
    assert_eq!(
        fixture.buttons(),
        ["Open the folder with the log", "Copy the facts"]
    );
}

#[test]
fn an_enter_meant_for_the_list_of_commands_presses_nothing() {
    let fixture = Fixture::new(four_faults);
    fixture.press(Key::Return);
    fixture.press(" ");
    assert_eq!(fixture.calls(), Vec::<String>::new());
    // The focus is on the page all the same, or Esc would not be heard.
    fixture.press(Key::Escape);
    assert_eq!(fixture.calls(), ["esc "]);
}

#[test]
fn the_heaviest_comes_first_and_a_choice_is_no_fault() {
    let lang = Lang::new("en", &[]);
    let mut known = four_faults(&lang);
    known.removable = true;
    known.folder = Some("The data folder was open until now. Look through your settings.".into());
    let all = points(&lang, &known);
    let ids: Vec<&str> = all.iter().map(|point| point.id.as_str()).collect();
    assert_eq!(ids[..3], ["folder", "settings", "elevated-target"]);
    assert!(ids[3].starts_with("hotkey "));
    assert_eq!(ids[4..], ["login-off", "removable"]);
    // One button is filled, and it is the first that repairs something.
    let main = all.iter().filter(|point| point.main).map(|point| &point.id);
    assert_eq!(main.collect::<Vec<_>>(), ["settings"]);
    assert_eq!(headline(&lang, &all), "5 things need attention.");
    assert_eq!(all[0].todo, "Look through your settings.");

    for calm in [paused, administrator] {
        let calm = points(&lang, &calm(&lang));
        assert_eq!(calm.len(), 1);
        assert!(!calm[0].main && !calm[0].act.label.is_empty());
        assert_eq!(headline(&lang, &calm), "Everything works.");
    }
}

#[test]
fn the_keyboard_reaches_every_action_and_works_it() {
    let fixture = Fixture::new(four_faults);
    let hotkey = "act hotkey The hotkey for “Hotkey for the window” does not work: it is already \
                  used by another program or hotkey.";
    for (label, call) in [
        ("Open the settings", "act settings"),
        ("Record anyway", "other settings"),
        ("Choose other keys", hotkey),
        ("Open startup apps", "act login-off"),
        ("Open the folder with the log", "open log"),
        ("Copy the facts", "copy facts"),
    ] {
        fixture.press(Key::Tab);
        assert_eq!(fixture.focused(), label);
        fixture.press(Key::Return);
        assert_eq!(fixture.calls(), [call]);
        fixture.press(" ");
        assert_eq!(fixture.calls(), [call]);
    }
    fixture.press(Key::Backtab);
    assert_eq!(fixture.focused(), "Open the folder with the log");
}

#[test]
fn a_click_works_every_action() {
    let fixture = Fixture::new(four_faults);
    fixture.resize(720.0, 900.0);
    for (label, call) in [
        ("Record anyway", "other settings"),
        ("Open the settings", "act settings"),
        ("Open startup apps", "act login-off"),
        ("Open the folder with the log", "open log"),
        ("Copy the facts", "copy facts"),
    ] {
        fixture.click(&fixture.button(label));
        assert_eq!(fixture.calls(), [call]);
        assert_eq!(fixture.focused(), label);
    }
}

#[test]
fn a_second_click_works_nothing_that_has_just_moved_there() {
    let fixture = Fixture::new(four_faults);
    fixture.resize(720.0, 900.0);
    let below = fixture.button("Open startup apps").absolute_position();

    // The point before it is repaired, and its button moves up.
    let mut fewer = four_faults(&fixture.lang);
    fewer.health.hotkeys.clear();
    fill(&fixture.frame, &fixture.lang, &fewer, &fixture.shown);
    fixture.settle();
    let moved = fixture.button("Open startup apps");
    assert!(moved.absolute_position().y < below.y);
    fixture.click(&moved);
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), Vec::<String>::new());
    wait(TOO_SOON);
    fixture.click(&moved);
    assert_eq!(fixture.calls(), ["act login-off"]);

    // Another line in the text above moves it as well.
    let before = moved.absolute_position();
    let mut longer = fixture.shown.row_data(1).unwrap();
    longer.reason = "Reason: that window belongs to an administrator.".into();
    fixture.shown.set_row_data(1, longer);
    fixture.settle();
    let moved = fixture.button("Open startup apps");
    assert!(moved.absolute_position().y > before.y);
    fixture.click(&moved);
    assert_eq!(fixture.calls(), Vec::<String>::new());

    // And so does the screen itself when it opens under the pointer.
    // Every change begins the moment again.
    wait(TOO_SOON);
    for _ in 0..2 {
        fixture.frame.invoke_open();
        wait(5);
        wait(TOO_SOON - 100);
    }
    fixture.click(&fixture.button("Record anyway"));
    assert_eq!(fixture.calls(), Vec::<String>::new());
    wait(TOO_SOON);
    fixture.click(&fixture.button("Record anyway"));
    assert_eq!(fixture.calls(), ["other settings"]);
}

/// The page scrolls to a button that takes the focus, and the button takes it with the click.
#[test]
fn a_button_that_is_only_half_in_sight_works_with_one_click() {
    let fixture = Fixture::new(four_faults);
    let place = || fixture.button("Open startup apps").absolute_position();
    // The footer begins 9 px below the upper edge of the button.
    fixture.resize(720.0, place().y + 9.0 + 33.0);
    let at = place();
    let position = LogicalPosition::new(at.x + 20.0, at.y + 5.0);
    let button = PointerEventButton::Left;
    for event in [
        WindowEvent::PointerMoved { position },
        WindowEvent::PointerPressed { position, button },
        WindowEvent::PointerReleased { position, button },
    ] {
        send(&fixture.frame, event);
        wait(20);
    }
    assert!(place().y < at.y);
    assert_eq!(fixture.calls(), ["act login-off"]);
}

#[test]
fn a_newer_version_and_a_pause_have_their_actions() {
    let fixture = Fixture::new(|lang| Known {
        newer: Some("9.1.0".into()),
        ..paused(lang)
    });
    assert!(fixture.reads("Recording has been paused since 14:32."));
    assert!(!fixture.reads("Recording: on"));
    fixture.press(Key::Tab);
    assert_eq!(fixture.focused(), "Resume recording");
    fixture.press(Key::Return);
    fixture.press(Key::Tab);
    assert_eq!(fixture.focused(), "Download it");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["act paused", "fact version"]);

    fixture.show(Known {
        newer: Some("9.1.0".into()),
        portable: true,
        ..well(&fixture.lang)
    });
    assert!(!fixture.buttons().contains(&"Download it".into()));
    let version = env!("CARGO_PKG_VERSION");
    assert!(fixture.reads(&format!(
        "Version: {version}, and 9.1.0 is out. Extract the new portable zip over the folder of this \
         copy."
    )));
}

#[test]
fn a_button_keeps_the_focus_when_another_point_comes() {
    let fixture = Fixture::new(four_faults);
    for _ in 0..4 {
        fixture.press(Key::Tab);
    }
    assert_eq!(fixture.focused(), "Open startup apps");
    let mut more = four_faults(&fixture.lang);
    more.folder = Some("The folder was open. Look through it.".into());
    fixture.show(more);
    assert_eq!(fixture.shown.row_count(), 5);
    assert_eq!(fixture.focused(), "Open startup apps");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["act login-off"]);

    // One before it is repaired.
    let mut fewer = four_faults(&fixture.lang);
    fewer.health.hotkeys.clear();
    fixture.show(fewer);
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["act login-off"]);
}

#[test]
fn the_page_takes_the_focus_of_a_repaired_point() {
    let fixture = Fixture::new(one_fault);
    fixture.press(Key::Tab);
    assert_eq!(fixture.focused(), "Choose other keys");
    fixture.show(well(&fixture.lang));
    assert_eq!(fixture.focused(), "");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), Vec::<String>::new());
    fixture.press(Key::Escape);
    assert_eq!(fixture.calls(), ["esc "]);
    fixture.press(Key::Tab);
    assert_eq!(fixture.focused(), "Open the folder with the log");
}

/// The permission is given in the system settings, and the point is gone when the person is back.
#[test]
fn a_point_that_goes_while_the_window_is_in_the_background_leaves_the_keys_working() {
    let fixture = Fixture::new(one_fault);
    fixture.press(Key::Tab);
    send(&fixture.frame, WindowEvent::WindowActiveChanged(false));
    fixture.show(well(&fixture.lang));
    send(&fixture.frame, WindowEvent::WindowActiveChanged(true));
    fixture.press(Key::Return);
    fixture.press(Key::Escape);
    assert_eq!(fixture.calls(), ["esc "]);

    // One that stays has the focus again.
    fixture.show(one_fault(&fixture.lang));
    fixture.press(Key::Tab);
    assert_eq!(fixture.focused(), "Choose other keys");
    send(&fixture.frame, WindowEvent::WindowActiveChanged(false));
    fixture.show(four_faults(&fixture.lang));
    send(&fixture.frame, WindowEvent::WindowActiveChanged(true));
    fixture.press(Key::Return);
    let calls = fixture.calls();
    assert!(
        calls.len() == 1 && calls[0].starts_with("act hotkey"),
        "{calls:?}"
    );
}

#[test]
fn a_button_that_is_made_anew_has_the_focus_again() {
    let fixture = Fixture::new(four_faults);
    for _ in 0..4 {
        fixture.press(Key::Tab);
    }
    let mut anew = points(&fixture.lang, &four_faults(&fixture.lang));
    anew.remove(1);
    fixture.shown.set_vec(anew);
    fixture.show({
        let mut known = four_faults(&fixture.lang);
        known.health.pasting = None;
        known
    });
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["act login-off"]);
}

#[test]
fn a_button_that_means_something_else_now_loses_the_focus() {
    let fixture = Fixture::new(one_fault);
    fixture.press(Key::Tab);
    let mut other = fixture.shown.row_data(0).unwrap();
    other.id = "something else".into();
    fixture.shown.set_row_data(0, other.clone());
    fixture.settle();
    wait(TOO_SOON);
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), Vec::<String>::new());
    fixture.press(Key::Escape);
    assert_eq!(fixture.calls(), ["esc "]);

    // Nor does a second click work it, though nothing has moved.
    other.id = "a third thing".into();
    fixture.shown.set_row_data(0, other);
    fixture.settle();
    let button = fixture.button("Choose other keys");
    fixture.click(&button);
    assert_eq!(fixture.calls(), Vec::<String>::new());
    wait(TOO_SOON);
    fixture.click(&button);
    assert_eq!(fixture.calls(), ["act a third thing"]);
}

#[test]
fn a_screen_reader_hears_what_a_button_is_about() {
    let fixture = Fixture::new(four_faults);
    fixture.resize(720.0, 900.0);
    let page = fixture.all(AccessibleRole::Groupbox).remove(0);
    assert_eq!(page.accessible_label().unwrap(), "Status");
    assert_eq!(
        page.accessible_description().unwrap(),
        "4 things need attention."
    );
    let button = fixture.button("Open startup apps");
    let said = button.accessible_description().unwrap();
    assert_eq!(
        said,
        "Your system has switched off start at login for Hoardling. Opens the page of your system \
         for them."
    );
    let copy = fixture.button("Copy the facts");
    let said = copy.accessible_description().unwrap();
    assert!(said.starts_with("Version, system"), "{said}");
    for element in ElementQuery::from_root(&fixture.frame).find_all() {
        let role = element.accessible_role().unwrap_or(AccessibleRole::None);
        let name = element.accessible_label().unwrap_or_default();
        assert!(
            role == AccessibleRole::None || !name.is_empty(),
            "{role:?} {:?} without a name",
            element.id()
        );
    }
}

#[test]
fn an_administrator_copy_offers_no_other_program() {
    let fixture = Fixture::new(|lang| {
        let folder = startup::Problem {
            kind: ProblemKind::DataFolder,
            text: "",
            reason: "Access is denied.".into(),
        };
        Known {
            start: vec![folder],
            ..four_faults(lang)
        }
    });
    fixture.resize(720.0, 900.0);
    assert!(fixture.buttons().contains(&"Open the data folder".into()));
    assert!(fixture.reads("Reason: Access is denied."));

    let mut known = four_faults(&fixture.lang);
    known.elevated = true;
    known.start = vec![startup::Problem {
        kind: ProblemKind::DataFolder,
        text: "",
        reason: String::new(),
    }];
    fixture.show(known);
    assert_eq!(
        fixture.buttons(),
        [
            "Open the settings",
            "Record anyway",
            "Choose other keys",
            "Open the setting",
            "Copy the facts"
        ]
    );
    assert!(
        fixture.reads(r"The log is here: C:\Users\mira\AppData\Local\Hoardling\log.txt"),
        "{:?}",
        fixture.labels(AccessibleRole::Text)
    );
}

#[test]
fn the_copied_facts_name_no_folder_and_nothing_typed() {
    let lang = Lang::new("en", &[]);
    let mut known = four_faults(&lang);
    let secret = r"C:\Users\mira\hunter2";
    known.start = vec![startup::Problem {
        kind: ProblemKind::DataFolder,
        text: "",
        reason: secret.into(),
    }];
    known.folder = Some(format!("Open: {secret}. Close it."));
    known.backup_failed = Some(format!("No room in {secret}. Try again."));
    known.checked = Some(Checked::Failed(secret.into()));
    known.health = health_after(vec![health::Event::Recording(Recording::BrokenRule(vec![
        "skip_hunter2".into(),
    ]))]);
    let text = copied(&known, &["10:02 update: up to date".into()]);
    assert!(
        !text.contains("hunter2") && !text.contains("mira"),
        "{text}"
    );
    for part in [
        "Faults: settings, data-folder\n",
        "States: folder-was-open, backup-failed\n",
        "10:02 update: up to date\n",
    ] {
        assert!(text.contains(part), "{part} in {text}");
    }
}

/// Every state that `points` knows, a few at a time, because some rule others out.
fn every_state(lang: &Lang) -> Vec<StatusPoint> {
    let problem = |kind| startup::Problem {
        kind,
        text: "",
        reason: "The drive is full".into(),
    };
    let start = [
        ProblemKind::DataFolder,
        ProblemKind::Settings,
        ProblemKind::LoginEntry,
    ];
    let mut all = Vec::new();
    for blocked in [
        Blocked::NeedsPermission,
        Blocked::ElevatedTarget,
        Blocked::NoTarget,
        Blocked::NotInFront,
    ] {
        for fault in [ListenerFault::NotStarted, ListenerFault::ClipboardBusy] {
            let health = health_after(vec![
                health::Event::ListenerFailed(fault),
                health::Event::Pasted(Pasted::OnlyCopied(blocked)),
            ]);
            all.extend(points(
                lang,
                &Known {
                    health,
                    ..well(lang)
                },
            ));
        }
    }
    let missed = [
        health::Event::Seen { change: 1 },
        health::Event::Shown { change: 2 },
        health::Event::Recording(Recording::BrokenRule(Vec::new())),
    ];
    for login in [
        LoginEntry::Missing,
        LoginEntry::Other,
        LoginEntry::SwitchedOff,
    ] {
        for prompt in [Prompt::Ended, Prompt::Declined, Prompt::Failed] {
            all.extend(points(
                lang,
                &Known {
                    health: health_after(missed.to_vec()),
                    login: Some(Ok(login)),
                    prompt: Some(prompt),
                    checked: Some(Checked::Older),
                    removable: true,
                    ..well(lang)
                },
            ));
        }
    }
    for wants_login in [true, false] {
        all.extend(points(
            lang,
            &Known {
                start: start.map(problem).to_vec(),
                wants_login,
                elevated: wants_login,
                ..paused(lang)
            },
        ));
        all.extend(points(
            lang,
            &Known {
                login: Some(Err(())),
                elevation: Some(Elevation::NotAtLogin),
                ..well(lang)
            },
        ));
    }
    all
}

#[test]
fn every_state_has_its_words_in_both_languages() {
    for code in ["en", "de"] {
        let lang = Lang::new(code, &[]);
        let mut ids = Vec::new();
        for point in every_state(&lang) {
            for text in [&point.sentence, &point.todo] {
                assert!(text.ends_with('.'), "{}: {text}", point.id);
                assert!(!text.starts_with("status."), "{text}");
                assert!(!text.contains('{') && !text.contains("„“"), "{text}");
            }
            for act in [&point.act, &point.other] {
                assert!(!act.label.starts_with("status."), "{}", act.label);
                assert_eq!(act.label.is_empty(), act.description.is_empty());
            }
            ids.push(point.id);
        }
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 24, "{ids:?}");
    }
}

fn twice(text: &mut SharedString) {
    let words = text.split(' ').map(|word| word.repeat(2));
    *text = words.collect::<Vec<_>>().join(" ").into();
}

#[test]
fn long_words_find_room_in_a_small_window() {
    let fixture = Fixture::new(four_faults);
    for at in 0..fixture.shown.row_count() {
        let mut point = fixture.shown.row_data(at).unwrap();
        for text in [
            &mut point.sentence,
            &mut point.todo,
            &mut point.act.label,
            &mut point.other.label,
        ] {
            twice(text);
        }
        fixture.shown.set_row_data(at, point);
    }
    let data = fixture.frame.global::<Condition>();
    let facts = data.get_facts();
    for at in 0..facts.row_count() {
        let mut fact = facts.row_data(at).unwrap();
        twice(&mut fact.name);
        twice(&mut fact.value);
        facts.set_row_data(at, fact);
    }
    // Only what is in sight is found, so first in a window that is as high as the page.
    fixture.resize(480.0, 2000.0);
    let parts = [AccessibleRole::Text, AccessibleRole::Button].map(|role| fixture.all(role));
    assert_eq!(parts[1].len(), 6);
    for part in parts.iter().flatten() {
        let (at, size) = (part.absolute_position(), part.size());
        // The footer of this test has no keys, so everything found is on the screen.
        let label = part.accessible_label();
        assert!(
            at.x >= 16.0 && at.x + size.width <= 480.0 - 12.0,
            "{label:?}"
        );
    }
    for point in fixture.shown.iter() {
        let mut texts = parts[0].iter();
        let text = texts.find(|text| text.accessible_label().unwrap_or_default() == point.sentence);
        // The buttons leave it at least half of the page.
        assert!(text.unwrap().size().width >= 220.0, "{}", point.sentence);
    }
    fixture.resize(480.0, 260.0);
    let (above, below) = (49.0, 260.0 - 33.0);
    for _ in 0..6 {
        fixture.press(Key::Tab);
        let button = fixture.button(&fixture.focused());
        let (at, size) = (button.absolute_position(), button.size());
        assert!(
            at.y >= above && at.y + size.height <= below,
            "{} at {at:?}",
            fixture.focused()
        );
    }
}

#[test]
fn the_arrows_move_a_page_that_is_too_long() {
    let fixture = Fixture::new(four_faults);
    fixture.resize(480.0, 260.0);
    // Found by its id, since a text that is out of sight has no role.
    let top = || {
        let mut found = ElementHandle::find_by_element_id(&fixture.frame, "StatusScreen::body");
        found.next().unwrap().absolute_position().y
    };
    let start = top();
    fixture.press(Key::DownArrow);
    assert_eq!(top(), start - 28.0);
    fixture.press(Key::Home);
    assert_eq!(top(), start);
    fixture.press(Key::UpArrow);
    assert_eq!(top(), start);
    fixture.press(Key::End);
    let copy = fixture.button("Copy the facts");
    assert!(copy.absolute_position().y + copy.size().height <= 260.0 - 33.0);
    let end = top();
    fixture.press(Key::PageDown);
    assert_eq!(top(), end);
    // Opened again, it starts at the top.
    fixture.frame.invoke_open();
    wait(5);
    assert_eq!(top(), start);
}

struct Screen(Rc<MinimalSoftwareWindow>);

impl Platform for Screen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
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

fn save(screen: &MinimalSoftwareWindow, path: PathBuf) {
    // Without the testing backend, timers go by the real clock and run when a picture is drawn.
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(5));
        draw(screen);
    }
    let size = screen.size();
    let pixels = draw(screen);
    let bytes: Vec<u8> = pixels.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    let file = std::fs::File::create(path).unwrap();
    let mut picture = png::Encoder::new(file, size.width, size.height);
    picture.set_color(png::ColorType::Rgb);
    let mut picture = picture.write_header().unwrap();
    picture.write_image_data(&bytes).unwrap();
}

/// What the footer says, as the report lists it.
fn footer(fixture: &Fixture) {
    let german = fixture.lang.code() == "de";
    let mut keys = Vec::new();
    let focused = fixture.focused();
    if !focused.is_empty() {
        keys.push(("Enter", focused.as_str()));
    }
    keys.push(("Tab", if german { "weiter" } else { "next" }));
    keys.push(("Esc", if german { "zurück" } else { "back" }));
    let keys = keys.into_iter().map(|(key, action)| FooterKey {
        key: key.into(),
        action: action.into(),
    });
    let keys: Vec<FooterKey> = keys.collect();
    fixture.frame.set_keys(ModelRc::new(VecModel::from(keys)));
}

/// Hebrew words with a path in them, as a translation would have.
fn right_to_left(fixture: &Fixture) {
    let hebrew =
        "\u{5d4}\u{5d4}\u{5e7}\u{5dc}\u{5d8}\u{5d4} \u{5de}\u{5d5}\u{5e9}\u{5d4}\u{5d9}\u{5ea}";
    for at in 0..fixture.shown.row_count() {
        let mut point = fixture.shown.row_data(at).unwrap();
        point.sentence = format!("{hebrew} (Ctrl+V) {hebrew} {hebrew} {hebrew}.").into();
        point.todo = format!("{hebrew} settings.toml {hebrew}.").into();
        point.act.label = hebrew.into();
        fixture.shown.set_row_data(at, point);
    }
}

/// PICTURES=<folder> cargo test -p hoardling --test status_screen -- --ignored
#[test]
#[ignore = "draws pictures for a person to look at"]
fn pictures() {
    let folder = PathBuf::from(std::env::var_os("PICTURES").expect("PICTURES is set"));
    let only = std::env::var("ONLY").unwrap_or_default();
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Screen(screen.clone()))).unwrap();

    type State = (
        &'static str,
        &'static str,
        (u32, u32),
        fn(&Lang) -> Known,
        usize,
    );
    let backup = |lang: &Lang| Known {
        backup_failed: Some(
            "The backup folder was not found. Connect its drive or choose another folder. It will \
             be tried again."
                .into(),
        ),
        start: vec![startup::Problem {
            kind: ProblemKind::DataFolder,
            text: "",
            reason: "Access is denied. (os error 5)".into(),
        }],
        ..well(lang)
    };
    let newer = |lang: &Lang| Known {
        newer: Some("0.2.0".into()),
        sync: true,
        ..well(lang)
    };
    let states: [State; 14] = [
        ("all-well", "en", (720, 440), well, 0),
        ("newer-version", "en", (720, 440), newer, 0),
        ("one-problem", "en", (720, 440), one_fault, 0),
        ("one-problem-focus", "en", (720, 440), one_fault, 1),
        ("four-problems", "en", (720, 440), four_faults, 0),
        ("four-problems-end", "en", (720, 440), four_faults, 6),
        ("description", "en", (720, 440), four_faults, 2),
        ("right-to-left", "en", (720, 440), four_faults, 0),
        ("reasons", "en", (720, 440), backup, 0),
        ("paused", "en", (720, 440), paused, 0),
        ("administrator", "en", (720, 440), administrator, 0),
        ("german", "de", (720, 440), four_faults, 0),
        ("narrow", "en", (480, 260), four_faults, 0),
        ("narrow-german", "de", (480, 260), four_faults, 2),
    ];
    for (theme, scheme) in [("light", ColorScheme::Light), ("dark", ColorScheme::Dark)] {
        for scale in [1, 2] {
            for (name, code, (width, height), known, tabs) in states {
                if !name.starts_with(&only) {
                    continue;
                }
                let fixture = Fixture::on_this_platform(code, known);
                send(
                    &fixture.frame,
                    WindowEvent::ScaleFactorChanged {
                        scale_factor: scale as f32,
                    },
                );
                screen.set_size(PhysicalSize::new(width * scale, height * scale));
                fixture.frame.global::<Theme>().set_wanted(scheme);
                if name == "right-to-left" {
                    right_to_left(&fixture);
                }
                draw(&screen);
                for _ in 0..tabs {
                    fixture.press(Key::Tab);
                    draw(&screen);
                }
                // The box with the description would lie on what the picture is for.
                if name != "description" {
                    fixture.frame.global::<Describe>().invoke_close();
                }
                footer(&fixture);
                save(
                    &screen,
                    folder.join(format!("{name}-{theme}-{scale}00.png")),
                );
                fixture.frame.hide().unwrap();
            }
        }
    }
}
