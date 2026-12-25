//! What the status screen says and what its buttons do, as plain data and functions. Only
//! `left_behind` asks the drive.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use hoardling_sys::Blocked;

use crate::data_folder::HISTORY;
use crate::health::{self, ListenerFault, NotSaved, OpenFolder, Problem, names};
use crate::help;
use crate::lang::Lang;
use crate::settings::{self, Every};
use crate::startup::{self, Checked, Elevation, LoginEntry, ProblemKind, Prompt};
use crate::transfer_view::{age, size};

/// Everything the screen is filled from. The app has it from its own parts.
pub struct Known {
    pub now: SystemTime,
    /// The folder with the history, the settings and the log.
    pub data: PathBuf,
    pub health: health::Status,
    /// The clock time of the pause, as the language writes it. `Health` does not know it.
    pub paused_since: Option<String>,
    /// From `startup::start_problems`. The one about the data folder goes when
    /// `startup::check_writable` has worked since.
    pub start: Vec<startup::Problem>,
    pub wants_login: bool,
    /// What `autostart::current` says now, without the error.
    pub login: Option<Result<LoginEntry, ()>>,
    /// What `instance::claim` found.
    pub folder: Option<OpenFolder>,
    /// What `hoardling_core::lock::plain_copy` found.
    pub readable_copy: Option<PathBuf>,
    pub left: LeftBehind,
    /// The sentence of `backup_plan::Trouble::Replaced`. No later backup ends it, because the other
    /// account keeps what it has.
    pub backup_replaced: Option<String>,
    /// That of the last other trouble, until `Step::Off`, `Waiting`, or `Made` without a `tell`.
    pub backup_failed: Option<String>,
    /// That of `Ran::foreign`.
    pub backup_foreign: Option<String>,
    pub backups: Every,
    /// When the newest one was made, or that there is none. `None` until the folder has answered.
    pub last_backup: Option<Option<SystemTime>>,
    pub elevated: bool,
    pub elevation: Option<Elevation>,
    pub prompt: Option<Prompt>,
    pub removable: bool,
    /// The folder of this copy has the file `portable`.
    pub portable: bool,
    /// The number of clips and the bytes of the file. `None` until they were counted.
    pub history: Option<(u64, u64)>,
    pub sync: bool,
    pub looks_for_updates: bool,
    /// The version in `Checked::Newer`.
    pub newer: Option<String>,
    pub checked: Option<Checked>,
    /// The file is there. It is not before the first note.
    pub has_log: bool,
}

/// What a button does. The app does it, and the words for it are here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    /// Marks this file in its folder, with `hoardling_sys::open::mark`.
    Show(PathBuf),
    /// Opens the settings at this one, by its id in `help`.
    Setting(&'static str),
    /// Opens the list of keys.
    Keys,
    StartListener,
    /// `Loaded::save` once more.
    SaveSettings,
    AskPermission,
    /// Records without these settings, as in `Problem::Unread`.
    RecordAnyway(Vec<Option<&'static str>>),
    Resume,
    /// A second one before the first has ended does nothing.
    Download,
}

/// The label of a button and its description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Words {
    pub label: String,
    pub text: String,
}

impl Act {
    pub fn words(&self, lang: &Lang) -> Words {
        let key = match self {
            Act::Show(path) => {
                let file = path.file_name().unwrap_or_default().to_string_lossy();
                return Words {
                    text: lang.say("status.act-text.folder", &[("file", &file)]),
                    ..words(lang, "folder")
                };
            }
            Act::RecordAnyway(ids) if !ids.is_empty() => {
                let what = names(lang, ids);
                return Words {
                    text: lang.say("status.act-text.record-anyway-partly", &[("what", &what)]),
                    ..words(lang, "record-anyway")
                };
            }
            Act::RecordAnyway(_) => "record-anyway",
            Act::Setting(_) => "setting",
            Act::Keys => "keys",
            Act::StartListener => "try-again",
            Act::SaveSettings => "save-again",
            Act::AskPermission => "allow",
            Act::Resume => "resume",
            Act::Download => "download",
        };
        words(lang, key)
    }
}

fn words(lang: &Lang, act: &str) -> Words {
    Words {
        label: lang.say(&format!("status.act.{act}"), &[]),
        text: lang.say(&format!("status.act-text.{act}"), &[]),
    }
}

/// Something that does not work, or something that a person chose and that has consequences.
#[derive(Clone, PartialEq, Eq)]
pub struct Point {
    /// No two have the same. The copied facts hold it up to the first blank.
    pub id: String,
    /// False for a choice.
    pub fault: bool,
    pub sentence: String,
    /// What to do. Empty if there is nothing, or if the sentence says it.
    pub todo: String,
    /// What the system said about it. It can name folders, and stays out of the copied facts.
    pub reason: String,
    pub act: Option<Act>,
    /// The button is filled. Only for the first fault that Hoardling can do something about.
    pub main: bool,
    pub other: Option<Act>,
}

impl Point {
    fn new(id: &str, fault: bool, sentence: String, todo: String) -> Point {
        Point {
            id: id.into(),
            fault,
            sentence,
            todo,
            reason: String::new(),
            act: None,
            main: false,
            other: None,
        }
    }

    fn act(self, act: Act) -> Point {
        Point {
            act: Some(act),
            ..self
        }
    }

    /// The words of the system come in its own language, in the frame `status.{frame}`.
    fn reason(self, lang: &Lang, frame: &str, reason: &str) -> Point {
        let reason = match reason {
            "" => String::new(),
            reason => lang.say(&format!("status.{frame}"), &[("reason", reason)]),
        };
        Point { reason, ..self }
    }
}

pub struct Fact {
    pub id: &'static str,
    pub name: String,
    pub value: String,
    pub act: Option<Act>,
}

/// All that stands on the screen.
pub struct Page {
    pub title: String,
    pub headline: String,
    /// What a screen reader says before a fault, since only a dot shows it.
    pub needs_attention: String,
    pub points: Vec<Point>,
    pub facts: Vec<Fact>,
    /// What to send with a report.
    pub report: String,
    /// It marks the log in its folder.
    pub log: Option<Words>,
    /// Where the log is, for a copy that opens no folder.
    pub log_place: String,
    pub copy: Words,
}

pub fn page(lang: &Lang, known: &Known) -> Page {
    let points = points(lang, known);
    let path = known.data.join(crate::log::FILE).display().to_string();
    let report = match known.has_log {
        true => "status.report",
        false => "status.report-no-log",
    };
    Page {
        title: lang.say("status.title", &[]),
        headline: headline(lang, &known.health, &points),
        needs_attention: lang.say("status.needs-attention", &[]),
        points,
        facts: facts(lang, known),
        report: lang.say(report, &[]),
        log: (known.has_log && !known.elevated).then(|| words(lang, "log")),
        log_place: match known.has_log && known.elevated {
            true => lang.say("status.log-place", &[("path", &path)]),
            false => String::new(),
        },
        copy: words(lang, "copy"),
    }
}

fn setting<'a>(lang: &'a Lang, id: &'a str) -> &'a str {
    help::entry(id).map_or("", |entry| lang.label(entry))
}

/// A fault that has its words in `status.what` and `status.todo`. `named` is a setting or a file.
fn fault(lang: &Lang, id: &str, named: &str) -> Point {
    let mac = cfg!(target_os = "macos") && ["login-other", "login-unread"].contains(&id);
    let todo = format!("status.todo.{id}{}", if mac { "-mac" } else { "" });
    let what = lang.say(&format!("status.what.{id}"), &[]);
    let values = [("setting", setting(lang, named)), ("file", named)];
    Point::new(id, true, what, lang.say(&todo, &values))
}

fn choice(lang: &Lang, id: &str) -> Point {
    let what = lang.say(&format!("status.choice.{id}"), &[]);
    let todo = lang.say(&format!("status.choice-todo.{id}"), &[]);
    Point::new(id, false, what, todo)
}

/// An administrator copy starts no other program, and the one that shows folders is one.
fn show(known: &Known, file: &str) -> Option<Act> {
    (!known.elevated).then(|| Act::Show(known.data.join(file)))
}

fn of_health(lang: &Lang, problem: &Problem, known: &Known) -> Point {
    let id = match problem {
        Problem::Hotkey(fault) => format!("hotkey {}", fault.command),
        Problem::Sync(fault) => format!("sync {:?} {}", fault.way, fault.peer),
        other => other.key().into(),
    };
    let act = match problem {
        Problem::Unread(_) | Problem::RecordsWithout(_) => show(known, settings::FILE),
        Problem::BrokenRules(lists) => lists.first().copied().map(Act::Setting),
        Problem::NotSaved(NotSaved::Full | NotSaved::Locked | NotSaved::NotWritable) => {
            show(known, HISTORY)
        }
        Problem::Listener(ListenerFault::NotStarted) => Some(Act::StartListener),
        Problem::SettingsNotSaved(_) => Some(Act::SaveSettings),
        Problem::RulesNotAllowed(_) | Problem::Pasting(Blocked::NeedsPermission) => {
            (!known.elevated).then_some(Act::AskPermission)
        }
        Problem::Hotkey(fault) if fault.command == "win-v" => Some(Act::Setting("win-v")),
        Problem::Hotkey(_) => Some(Act::Keys),
        Problem::SyncPort | Problem::Sync(_) => Some(Act::Setting("sync")),
        _ => None,
    };
    let point = Point::new(&id, true, problem.sentence(lang), problem.todo(lang));
    Point {
        act,
        other: match problem {
            Problem::Unread(ids) => Some(Act::RecordAnyway(ids.clone())),
            _ => None,
        },
        ..point.reason(lang, "reason", problem.reason())
    }
}

/// The heaviest first: who can read the clips, what is not saved, what is saved and should not be,
/// what does not work, what does not start, and after them what a person chose.
pub fn points(lang: &Lang, known: &Known) -> Vec<Point> {
    let mut points = Vec::new();
    let health = &known.health;
    let of_health = |problem| of_health(lang, problem, known);
    let start = |kind| known.start.iter().find(|problem| problem.kind == kind);
    let in_data = |id, file: &str| Point {
        act: show(known, file),
        ..fault(lang, id, file)
    };
    let backup = |id, said: &String| {
        let point = Point::new(id, true, said.clone(), String::new());
        point.act(Act::Setting("scheduled-backup"))
    };

    points.extend(known.folder.iter().map(|open| {
        let point = Point::new(open.key(), true, open.sentence(lang), open.todo(lang));
        point.reason(lang, "reason", open.reason())
    }));
    let replaced = known.backup_replaced.iter();
    points.extend(replaced.map(|said| backup("backup-replaced", said)));
    points.extend(known.readable_copy.iter().map(|path| {
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        in_data("readable-copy", &file)
    }));

    points.extend(health.saving.iter().map(of_health));
    // The other one says more exactly what is lost.
    if let Some(problem) = start(ProblemKind::DataFolder).filter(|_| health.saving.is_none()) {
        let point = in_data("data-folder", HISTORY);
        points.push(point.reason(lang, "reason", &problem.reason));
    }

    let without = matches!(health.recording, Some(Problem::RecordsWithout(_)));
    let unread = matches!(health.recording, Some(Problem::Unread(_)));
    let recording = || health.recording.iter().map(of_health);
    if without {
        points.extend(recording());
    }
    let old = known.left.settings.iter();
    points.extend(old.map(|file| in_data("old-settings", file)));
    points.extend(health.rules.iter().map(of_health));

    let broken = start(ProblemKind::Settings);
    if !without {
        let reason = broken.filter(|_| unread);
        let reason = reason.map_or("", |broken| broken.reason.as_str());
        points.extend(recording().map(|point| point.reason(lang, "settings-reason", reason)));
    }
    points.extend(health.listener.iter().map(of_health));
    points.extend(health.settings.iter().map(of_health));
    let damaged = known.left.history.iter();
    points.extend(damaged.map(|file| in_data("damaged-history", file)));

    points.extend(health.pasting.iter().map(of_health));
    points.extend(health.hotkeys.iter().map(of_health));
    // Its reason says that recording is paused, which is over once the person records anyway.
    if let Some(problem) = broken.filter(|_| !unread && !without) {
        let point = in_data("settings-partly", settings::FILE);
        points.push(point.reason(lang, "settings-reason", &problem.reason));
    }
    if known.sync && !known.elevated {
        points.extend(health.sync.iter().map(of_health));
    }
    let failed = known.backup_failed.iter();
    points.extend(failed.map(|said| backup("backup", said)));
    let foreign = known.backup_foreign.iter();
    points.extend(foreign.map(|said| backup("backup-foreign", said)));

    let login = |id| fault(lang, id, "autostart").act(Act::Setting("autostart"));
    if let Some(problem) = start(ProblemKind::LoginEntry) {
        let point = match known.wants_login {
            true => login("login-not-set"),
            false => fault(lang, "login-not-removed", ""),
        };
        points.push(point.reason(lang, "reason", &problem.reason));
    } else {
        points.extend(match known.login {
            Some(Ok(LoginEntry::Other)) => Some(login("login-other")),
            Some(Ok(LoginEntry::SwitchedOff)) if known.wants_login => {
                Some(fault(lang, "login-off", ""))
            }
            Some(Err(())) => Some(login("login-unread")),
            _ => None,
        });
    }
    let administrator = |point: Point| point.act(Act::Setting("elevated-mode"));
    match known.prompt {
        Some(Prompt::Ended) => {
            points.push(administrator(fault(
                lang,
                "elevation-ended",
                "elevated-mode",
            )));
        }
        Some(Prompt::Failed) => points.push(fault(lang, "elevation-failed", "")),
        _ => {}
    }
    if known.checked == Some(Checked::Older) {
        points.push(fault(lang, "update-older", ""));
    }

    if health.paused {
        let mut point = choice(lang, "paused").act(Act::Resume);
        if let Some(since) = &known.paused_since {
            point.sentence = lang.say("status.choice.paused-since", &[("since", since)]);
        }
        points.push(point);
    }
    if known.elevated {
        points.push(administrator(choice(lang, "administrator")));
    } else if known.prompt == Some(Prompt::Declined) {
        points.push(administrator(choice(lang, "declined")));
    } else if known.elevation == Some(Elevation::NotAtLogin) {
        points.push(choice(lang, "login-rights"));
    }
    if known.removable {
        points.push(choice(lang, "removable"));
    }
    if let Some(first) = points.iter_mut().find(|p| p.fault && p.act.is_some()) {
        first.main = true;
    }
    points
}

/// The answer to "is my copy saved?" and "does the rest work?" in one line.
fn headline(lang: &Lang, health: &health::Status, points: &[Point]) -> String {
    let faults = points.iter().filter(|point| point.fault).count() as u64;
    match (faults, health.paused) {
        (0, true) => lang.say("status.paused", &[]),
        (0, false) if health.ready => lang.say("status.all-well", &[]),
        (0, false) => lang.say("status.starting", &[]),
        (_, true) => lang.count("status.faults-paused", faults, &[]),
        (_, false) => lang.count("status.faults", faults, &[]),
    }
}

/// Whether what is copied now gets into the history, as it should.
fn records(known: &Known) -> bool {
    let health = &known.health;
    let folder = |problem: &startup::Problem| problem.kind == ProblemKind::DataFolder;
    health.ready
        && !health.paused
        && health.recording.is_none()
        && health.saving.is_none()
        && health.listener != Some(Problem::Listener(ListenerFault::NotStarted))
        && !known.start.iter().any(folder)
}

pub fn facts(lang: &Lang, known: &Known) -> Vec<Fact> {
    let value =
        |key: &str, values: &[(&str, &str)]| lang.say(&format!("status.value.{key}"), values);
    let fact = |id, value| Fact {
        id,
        name: lang.say(&format!("status.fact.{id}"), &[]),
        value,
        act: None,
    };
    let mut facts = Vec::new();
    // Otherwise a point says it.
    if records(known) {
        facts.push(fact("recording", value("recording-on", &[])));
    }
    let held = known.history.map(|(clips, bytes)| {
        let clips = lang.count("clips", clips, &[]);
        value(
            "history",
            &[("clips", &clips), ("size", &size(lang, bytes))],
        )
    });
    facts.push(fact(
        "history",
        held.unwrap_or_else(|| value("asking", &[])),
    ));
    let setting_of_backups = [("setting", setting(lang, "scheduled-backup"))];
    let backup = match known.last_backup {
        None => value("asking", &[]),
        Some(None) if known.backups == Every::Off => value("backup-off", &setting_of_backups),
        Some(None) => value("no-backup", &[]),
        Some(Some(made)) => {
            let age = age(lang, made, known.now);
            let values = [("age", age.as_str()), setting_of_backups[0]];
            match known.backups {
                Every::Off => value("backup-old", &values),
                every if is_overdue(every, made, known.now) => value("backup-overdue", &values),
                _ => age,
            }
        }
    };
    facts.push(fact("backup", backup));
    let sync = match (known.sync, known.elevated) {
        (false, _) => "sync-off",
        (true, true) => "sync-administrator",
        (true, false) => "sync-on",
    };
    facts.push(fact("sync", value(sync, &[])));

    let newer = known.newer.as_deref().unwrap_or_default();
    let compared = match &known.checked {
        // The download is the setup, which would put a second copy beside this one.
        _ if !newer.is_empty() && known.portable => "version-newer-portable",
        _ if !newer.is_empty() => "version-newer",
        Some(Checked::UpToDate) => "version-newest",
        Some(Checked::Failed(_)) => "version-failed",
        Some(_) => "version-unknown",
        // It is due once a day, and the answer of yesterday is not kept.
        None if known.looks_for_updates => "version-soon",
        None => "version-off",
    };
    let values = [
        ("version", env!("CARGO_PKG_VERSION")),
        ("newer", newer),
        ("setting", setting(lang, "update-check")),
    ];
    facts.push(Fact {
        act: (compared == "version-newer").then_some(Act::Download),
        ..fact("version", value(compared, &values))
    });
    facts
}

/// By a day more than the plan leaves between two, since the computer can have been off.
fn is_overdue(every: Every, made: SystemTime, now: SystemTime) -> bool {
    let days = match every {
        Every::Off => return false,
        Every::Day => 2,
        Every::Week => 8,
    };
    now.duration_since(made)
        .is_ok_and(|age| age > Duration::from_secs(days * 24 * 60 * 60))
}

/// What "Copy the facts" puts on the clipboard, always in English. It names the kinds of what the
/// screen shows and not the reasons, which can hold folders and names. `lines` are the last ones of
/// `log::recent`.
pub fn copied(known: &Known, lines: &[String]) -> String {
    let english = Lang::new("en", &[]);
    let points = points(&english, known);
    let list = |fault: bool, more: &[&str]| {
        let points = points.iter().filter(|point| point.fault == fault);
        // Behind the blank stands which hotkey or which computer.
        let ids = points.map(|point| point.id.split(' ').next().unwrap_or_default());
        let ids: Vec<&str> = ids.chain(more.iter().copied()).collect();
        match ids.is_empty() {
            true => "none".to_string(),
            false => ids.join(", "),
        }
    };
    let mut more = Vec::new();
    if !known.health.ready {
        more.push("starting");
    }
    if known.sync {
        more.push("sync");
    }
    let history = known.history.map(|(clips, bytes)| {
        let clips = english.count("clips", clips, &[]);
        format!("{clips}, {}", size(&english, bytes))
    });
    format!(
        "Hoardling {}\nSystem: {} {}\nHistory: {}\nFaults: {}\nStates: {}\n\n{}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        history.as_deref().unwrap_or("not counted"),
        list(true, &[]),
        list(false, &more),
        lines.join("\n"),
    )
}

/// Files that an earlier run put aside, by their names in the data folder. A person who has seen to
/// them deletes them, and until then nobody knows if the clips or the rules in them are missed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LeftBehind {
    /// Settings that could not be read, from `Loaded::save`.
    pub settings: Option<String>,
    /// A damaged history, from `Store::open`.
    pub history: Option<String>,
}

/// To be asked on a worker, when the screen opens and after settings were saved.
pub fn left_behind(data: &Path) -> LeftBehind {
    let entries = fs::read_dir(data).into_iter().flatten().flatten();
    let files: Vec<String> = entries
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    let newest = |start: String| {
        // The names end in a number, or for the first of the settings in none.
        let number = |file: &&String| {
            let end = file.strip_prefix(&start)?;
            end.is_empty()
                .then_some(0)
                .or_else(|| end.parse::<u128>().ok())
        };
        let files = files.iter().filter(|file| number(file).is_some());
        files.max_by_key(number).cloned()
    };
    LeftBehind {
        settings: newest(format!("{}.bad", settings::FILE)),
        history: newest(format!("{HISTORY}.damaged-")),
    }
}

/// One change of the rows on the screen. The rows that come are those of the wanted list with the
/// same number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Remove(usize),
    Insert(usize),
    Replace(usize),
}

/// How the rows with the ids `shown` become those with the ids `wanted`, in this order and without
/// making a row anew that stays, so that its button keeps the focus.
pub fn steps(shown: &[&str], wanted: &[&str]) -> Vec<Step> {
    let mut rows = shown.to_vec();
    let mut steps = Vec::new();
    for at in (0..rows.len()).rev() {
        if !wanted.contains(&rows[at]) {
            rows.remove(at);
            steps.push(Step::Remove(at));
        }
    }
    for (at, id) in wanted.iter().enumerate() {
        match rows.iter().skip(at).position(|row| row == id) {
            Some(0) => steps.push(Step::Replace(at)),
            found => {
                if let Some(further) = found {
                    rows.remove(at + further);
                    steps.push(Step::Remove(at + further));
                }
                rows.insert(at, id);
                steps.push(Step::Insert(at));
            }
        }
    }
    // None when an id is there twice, which would otherwise leave a row too many.
    for at in (wanted.len()..rows.len()).rev() {
        steps.push(Step::Remove(at));
    }
    steps
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::health::{Event, Health, HotkeyFault, Recording, Unlogged, Way, WhyNoHotkey};
    use hoardling_sys::Pasted;

    const MINUTE: Duration = Duration::from_secs(60);
    const DAY: Duration = Duration::from_secs(24 * 60 * 60);

    fn english() -> Lang {
        Lang::new("en", &[])
    }

    fn well() -> Known {
        let now = SystemTime::UNIX_EPOCH + 20_000 * DAY;
        Known {
            now,
            data: "data".into(),
            health: after(vec![]),
            paused_since: None,
            start: Vec::new(),
            wants_login: true,
            login: Some(Ok(LoginEntry::Current)),
            folder: None,
            readable_copy: None,
            left: LeftBehind::default(),
            backup_replaced: None,
            backup_failed: None,
            backup_foreign: None,
            backups: Every::Day,
            last_backup: Some(Some(now - 181 * MINUTE)),
            elevated: false,
            elevation: None,
            prompt: None,
            removable: false,
            portable: false,
            history: Some((1204, 50_540_000)),
            sync: false,
            looks_for_updates: true,
            newer: None,
            checked: Some(Checked::UpToDate),
            has_log: true,
        }
    }

    /// What a start without a fault sends, and then these.
    fn after(events: Vec<Event>) -> health::Status {
        let mut health = Health::default();
        let start = [
            Event::Recording(Recording::On),
            Event::ListenerStarted,
            Event::Hotkeys(Vec::new()),
        ];
        for event in start.into_iter().chain(events) {
            health.handle(event);
        }
        health.status().clone()
    }

    fn with(event: Event) -> Known {
        Known {
            health: after(vec![event]),
            ..well()
        }
    }

    fn problem(kind: ProblemKind) -> startup::Problem {
        startup::Problem {
            kind,
            text: "",
            reason: "Access is denied. (os error 5)".into(),
        }
    }

    fn hotkey(command: &str, why: WhyNoHotkey) -> HotkeyFault {
        HotkeyFault {
            command: command.into(),
            keys: Unlogged("Ctrl+Shift+V".into()),
            why,
        }
    }

    fn unread() -> Recording {
        Recording::Unread(vec!["skip_apps".into()])
    }

    fn not_reached() -> Event {
        Event::Synced {
            peer: "laptop".into(),
            way: Way::ToThere,
            failed: true,
            said: Some("“Mira's laptop” was not reached.".into()),
        }
    }

    /// Every fault, as many at once as there can be.
    fn everything() -> Known {
        let refused = WhyNoHotkey::Other(Unlogged("Access is denied.".into()));
        let events = vec![
            Event::NotSaved(NotSaved::Full),
            Event::Recording(Recording::Without(vec!["skip_apps".into()])),
            Event::RulesNotAllowed(vec!["skip-windows"]),
            Event::ListenerFailed(ListenerFault::NotStarted),
            Event::SettingsNotSaved(Unlogged("The disk is full.".into())),
            Event::MayUseApps(false),
            Event::Hotkeys(vec![
                hotkey("hotkey", WhyNoHotkey::Taken),
                hotkey("win-v", refused),
            ]),
            not_reached(),
            Event::SyncListens(false),
        ];
        Known {
            health: after(events),
            start: [
                ProblemKind::DataFolder,
                ProblemKind::Settings,
                ProblemKind::LoginEntry,
            ]
            .map(problem)
            .into(),
            folder: Some(OpenFolder::WasOpen),
            readable_copy: Some("data/hoardling.db.old".into()),
            left: LeftBehind {
                settings: Some("settings.toml.bad".into()),
                history: Some("hoardling.db.damaged-17".into()),
            },
            backup_replaced: Some("Another account may have a copy.".into()),
            backup_failed: Some("The backup folder was not found. Connect it.".into()),
            backup_foreign: Some("Files of others are there.".into()),
            elevation: Some(Elevation::NotAtLogin),
            prompt: Some(Prompt::Ended),
            removable: true,
            sync: true,
            checked: Some(Checked::Older),
            ..well()
        }
    }

    fn ids(known: &Known) -> Vec<String> {
        let points = points(&english(), known).into_iter();
        points.map(|point| point.id).collect()
    }

    #[test]
    fn the_heaviest_comes_first() {
        let mut order = vec![
            "folder-was-open",
            "backup-replaced",
            "readable-copy",
            "not-saved-full",
            "records-without",
            "old-settings",
            "rules-not-allowed",
            "not-started",
            "settings-not-saved",
            "damaged-history",
            "needs-permission",
            "hotkey hotkey",
            "hotkey win-v",
            "sync-port",
            "sync ToThere laptop",
            "backup",
            "backup-foreign",
            "login-not-set",
            "elevation-ended",
            "update-older",
            "login-rights",
            "removable",
        ];
        let mut known = everything();
        assert_eq!(ids(&known), order);

        // What rules out one of them stands in the same place, or in its own.
        known.health.saving = None;
        order[3] = "data-folder";
        assert_eq!(ids(&known), order);
        known.health.recording = Some(Problem::Unread(Vec::new()));
        order.remove(4);
        order.insert(6, "settings");
        assert_eq!(ids(&known), order);
        known.health.recording = Some(Problem::BrokenRules(vec!["skip-patterns"]));
        order[6] = "rules";
        order.insert(13, "settings-partly");
        assert_eq!(ids(&known), order);
        known.health.recording = None;
        known.health.paused = true;
        order.remove(6);
        order.insert(20, "paused");
        assert_eq!(ids(&known), order);

        // Nobody is reached while sync is off, or as administrator.
        known.sync = false;
        order.retain(|id| !id.starts_with("sync"));
        assert_eq!(ids(&known), order);
        known.sync = true;
        known.elevated = true;
        let last = order.len() - 2;
        order[last] = "administrator";
        assert_eq!(ids(&known), order);
    }

    #[test]
    fn one_button_is_filled_and_it_repairs_the_first_fault() {
        let filled = |known: &Known| -> Vec<String> {
            let points = points(&english(), known).into_iter();
            points.filter(|p| p.main).map(|p| p.id).collect()
        };
        assert_eq!(filled(&everything()), ["backup-replaced"]);
        assert_eq!(filled(&with(Event::Recording(unread()))), ["settings"]);
        assert_eq!(
            filled(&Known {
                folder: Some(OpenFolder::Drive),
                login: Some(Ok(LoginEntry::Other)),
                ..well()
            }),
            ["login-other"]
        );
        assert!(filled(&with(Event::Recording(Recording::Paused))).is_empty());
    }

    #[test]
    fn a_pause_and_a_choice_are_no_faults_but_a_pause_is_said_first() {
        let said = |known: &Known| {
            let page = page(&english(), known);
            (page.headline, page.points.iter().any(|p| p.fault))
        };
        let administrator = Known {
            elevated: true,
            ..well()
        };
        let mut paused = with(Event::Recording(Recording::Paused));
        for (known, headline) in [
            (well(), "Everything works."),
            (administrator, "Everything works."),
            (paused, "Recording is paused."),
        ] {
            assert_eq!(said(&known), (headline.into(), false));
        }
        paused = with(Event::Recording(Recording::Paused));
        paused.folder = Some(OpenFolder::Drive);
        assert_eq!(
            said(&paused).0,
            "Recording is paused, and one thing needs attention."
        );
        paused.login = Some(Err(()));
        assert_eq!(
            said(&paused).0,
            "Recording is paused, and 2 things need attention."
        );
        paused.health.paused = false;
        assert_eq!(said(&paused).0, "2 things need attention.");

        // Nothing has been heard of the listener yet.
        let starting = Known {
            health: health::Status::default(),
            ..well()
        };
        assert_eq!(said(&starting).0, "Hoardling is still starting.");
        assert_eq!(facts(&english(), &starting)[0].id, "history");
    }

    /// The other facts stay as they are.
    #[test]
    fn it_says_that_it_records_beside_no_fault_that_keeps_it_from_it() {
        let lang = english();
        let all = |known: &Known| -> Vec<String> {
            let facts = facts(&lang, known).into_iter();
            facts.map(|f| format!("{}: {}", f.name, f.value)).collect()
        };
        let version = env!("CARGO_PKG_VERSION");
        let calm = [
            "Recording: on".to_string(),
            "History: 1,204 clips, 48.2 MB".into(),
            "Last backup: 3 hours ago".into(),
            "Sync: off".into(),
            format!("Version: {version}, the newest"),
        ];
        assert_eq!(all(&well()), calm);

        let sorts = [
            NotSaved::Full,
            NotSaved::Damaged,
            NotSaved::Locked,
            NotSaved::NotWritable,
            NotSaved::Other,
        ];
        let mut stops: Vec<Known> = sorts.map(|why| with(Event::NotSaved(why))).into();
        stops.extend(
            [
                Event::Recording(Recording::Paused),
                Event::Recording(unread()),
                Event::Recording(Recording::Without(Vec::new())),
                Event::Recording(Recording::BrokenRules(vec!["skip-patterns"])),
                Event::ListenerFailed(ListenerFault::NotStarted),
            ]
            .map(with),
        );
        stops.push(Known {
            start: vec![problem(ProblemKind::DataFolder)],
            ..well()
        });
        for known in stops {
            assert_eq!(all(&known), calm[1..], "{:?}", ids(&known));
        }

        let why = || Unlogged(String::new());
        let mut goes_on: Vec<Known> = [
            Event::ListenerFailed(ListenerFault::ClipboardBusy),
            Event::RulesNotAllowed(vec!["skip-windows"]),
            Event::SettingsNotSaved(why()),
            Event::Hotkeys(vec![hotkey("hotkey", WhyNoHotkey::Taken)]),
            Event::MayUseApps(false),
        ]
        .map(with)
        .into();
        goes_on.extend([
            Known {
                folder: Some(OpenFolder::NotClosed(why())),
                backup_replaced: Some("Somebody has a copy.".into()),
                readable_copy: Some("data/hoardling.db.old".into()),
                ..well()
            },
            Known {
                start: vec![problem(ProblemKind::LoginEntry)],
                ..well()
            },
        ]);
        for known in goes_on {
            assert_eq!(all(&known), calm, "{:?}", ids(&known));
            assert!(ids(&known).len() == 1 || known.folder.is_some());
        }
    }

    fn value(id: &str, known: &Known) -> String {
        let mut facts = facts(&english(), known).into_iter();
        facts.find(|fact| fact.id == id).unwrap().value
    }

    #[test]
    fn a_backup_says_if_there_will_be_another() {
        let at = |age: Duration| Some(Some(well().now - age));
        for (backups, last_backup, said) in [
            (Every::Day, None, "being looked up"),
            (Every::Day, Some(None), "none yet"),
            (
                Every::Off,
                Some(None),
                "none, because “Back up regularly” is off",
            ),
            (Every::Day, at(DAY + 23 * 60 * MINUTE), "47 hours ago"),
            (
                Every::Day,
                at(3 * DAY),
                "3 days ago, so a new one is overdue",
            ),
            (Every::Week, at(8 * DAY), "8 days ago"),
            (
                Every::Week,
                at(9 * DAY),
                "9 days ago, so a new one is overdue",
            ),
            (
                Every::Off,
                at(90 * DAY),
                "90 days ago, and “Back up regularly” is off",
            ),
        ] {
            let known = Known {
                backups,
                last_backup,
                ..well()
            };
            assert_eq!(value("backup", &known), said);
        }
    }

    #[test]
    fn the_version_says_only_what_is_known() {
        let version = env!("CARGO_PKG_VERSION");
        for (checked, looks_for_updates, said) in [
            (Some(Checked::UpToDate), true, ", the newest"),
            (
                Some(Checked::Failed("No network.".into())),
                true,
                ", but looking for a newer one failed. It is tried again later.",
            ),
            (Some(Checked::Older), true, ", not compared with the newest"),
            (
                None,
                true,
                ". Hoardling looks for a newer one within a day.",
            ),
            (
                None,
                false,
                ", not compared with the newest, because “Look for updates” is off",
            ),
        ] {
            let known = Known {
                checked,
                looks_for_updates,
                ..well()
            };
            assert_eq!(value("version", &known), format!("{version}{said}"));
            assert!(facts(&english(), &known).iter().all(|f| f.act.is_none()));
        }
        for portable in [false, true] {
            let known = Known {
                newer: Some("9.1.0".into()),
                portable,
                ..well()
            };
            assert!(value("version", &known).contains("and 9.1.0 is out"));
            let last = facts(&english(), &known).pop().unwrap();
            assert_eq!(last.act, (!portable).then_some(Act::Download));
        }
    }

    #[test]
    fn an_administrator_copy_does_not_say_that_it_syncs() {
        for (sync, elevated, said) in [
            (false, false, "off"),
            (false, true, "off"),
            (true, false, "on"),
            (true, true, "off while Hoardling runs as administrator"),
        ] {
            let known = Known {
                sync,
                elevated,
                ..well()
            };
            assert_eq!(value("sync", &known), said);
            assert_eq!(ids(&known), &["administrator"][..usize::from(elevated)]);
        }
        let administrator = Known {
            elevated: true,
            ..well()
        };
        let point = points(&english(), &administrator).remove(0);
        assert!(point.todo.contains("does not sync"));
    }

    #[test]
    fn recording_in_spite_of_the_settings_is_offered_only_where_it_works() {
        let lang = english();
        let first = |known: &Known| points(&lang, known).remove(0);
        let file = || Some(Act::Show(Path::new("data").join("settings.toml")));
        let settings = |state| Known {
            start: vec![problem(ProblemKind::Settings)],
            ..with(Event::Recording(state))
        };

        let point = first(&settings(unread()));
        assert!(point.act == file() && point.todo.contains("settings.toml"));
        assert!(point.reason.starts_with("Found in settings.toml: Access"));
        assert_eq!(
            point.other.unwrap().words(&lang).text,
            "Records without “Apps to leave out”, until the file is corrected."
        );
        let point = first(&settings(Recording::Unread(Vec::new())));
        assert_eq!(
            point.other.unwrap().words(&lang).text,
            "Records everything, also from the apps you left out, until the file is corrected."
        );

        let point = first(&settings(Recording::BrokenRules(vec!["skip-patterns"])));
        assert_eq!(point.act, Some(Act::Setting("skip-patterns")));
        assert!(point.other.is_none() && point.reason.is_empty());

        // It stays said, without the reason of a pause that is over.
        let known = settings(Recording::Without(Vec::new()));
        assert_eq!(ids(&known), ["records-without"]);
        let point = first(&known);
        assert!(point.act == file() && point.other.is_none() && point.reason.is_empty());
        assert_eq!(
            headline(&lang, &known.health, &[point]),
            "One thing needs attention."
        );
    }

    #[test]
    fn an_administrator_copy_opens_no_other_program() {
        for state in [None, Some(Problem::Unread(Vec::new()))] {
            let mut known = everything();
            known.elevated = true;
            known.health.saving = None;
            known.health.recording = state;
            for point in points(&english(), &known) {
                let outside = matches!(point.act, Some(Act::Show(_) | Act::AskPermission));
                assert!(!outside, "{}", point.id);
            }
            let page = page(&english(), &known);
            assert!(page.log.is_none() && page.log_place.contains("log.txt"));
        }
        let page = page(&english(), &everything());
        assert!(page.log.is_some() && page.log_place.is_empty());
    }

    #[test]
    fn only_a_log_that_is_there_is_asked_for() {
        for elevated in [false, true] {
            let mut known = Known { elevated, ..well() };
            let with_log = page(&english(), &known).report;
            assert!(with_log.ends_with("Send only the file log.txt, not the folder."));
            known.has_log = false;
            let page = page(&english(), &known);
            assert!(page.log.is_none() && page.log_place.is_empty());
            assert!(!page.report.contains("log"));
        }
    }

    #[test]
    fn the_copied_facts_name_what_the_screen_does_and_nothing_private() {
        let secret = r"C:\Users\mira\hunter2";
        let lines = ["10:02 update: up to date".to_string()];
        let kinds = |known: &Known, name: &str| -> Vec<String> {
            let text = copied(known, &lines);
            assert!(text.ends_with("\n\n10:02 update: up to date\n"), "{text}");
            for private in ["hunter2", "mira", "Mira", "laptop", "Ctrl", "denied"] {
                assert!(!text.contains(private), "{private} in {text}");
            }
            let mut lines = text.lines();
            let kinds = lines.find_map(|line| line.strip_prefix(name)).unwrap();
            kinds.split(", ").map(Into::into).collect()
        };

        let mut known = everything();
        for text in [
            &mut known.backup_replaced,
            &mut known.backup_failed,
            &mut known.backup_foreign,
        ] {
            *text = Some(secret.into());
        }
        known.folder = Some(OpenFolder::NotClosed(Unlogged(secret.into())));
        let typed = Recording::Without(vec!["skip_hunter2".into()]);
        known.health.recording = with(Event::Recording(typed)).health.recording;
        let shown = points(&english(), &known);
        let faults = kinds(&known, "Faults: ");
        assert_eq!(faults.len(), shown.iter().filter(|p| p.fault).count());
        for (kind, point) in faults.iter().zip(&shown) {
            assert!(point.id == *kind || point.id.starts_with(&format!("{kind} ")));
        }
        assert_eq!(
            kinds(&known, "States: "),
            ["login-rights", "removable", "sync"]
        );

        assert_eq!(kinds(&well(), "Faults: "), ["none"]);
        assert_eq!(kinds(&well(), "States: "), ["none"]);
        known = Known {
            health: health::Status::default(),
            history: None,
            ..well()
        };
        assert_eq!(kinds(&known, "States: "), ["starting"]);
        assert_eq!(kinds(&known, "History: "), ["not counted"]);
    }

    /// Every state that `points` knows, a few at a time, because some rule others out.
    fn every_state() -> Vec<Known> {
        let mut all = vec![everything()];
        for blocked in [
            Blocked::ElevatedTarget,
            Blocked::NoTarget,
            Blocked::NotInFront,
        ] {
            all.push(with(Event::Pasted(Pasted::OnlyCopied(blocked))));
        }
        for why in [
            NotSaved::Damaged,
            NotSaved::Locked,
            NotSaved::NotWritable,
            NotSaved::Other,
        ] {
            all.push(with(Event::NotSaved(why)));
        }
        for state in [
            Recording::Paused,
            unread(),
            Recording::Unread(Vec::new()),
            Recording::BrokenRules(vec!["only-apps", "app-formats"]),
        ] {
            all.push(Known {
                start: [ProblemKind::DataFolder, ProblemKind::Settings]
                    .map(problem)
                    .into(),
                ..with(Event::Recording(state))
            });
        }
        all.push(with(Event::ListenerFailed(ListenerFault::ClipboardBusy)));
        let mut missed = everything();
        missed.health.listener = Some(Problem::MissedCopy);
        all.push(missed);
        for folder in [
            OpenFolder::Drive,
            OpenFolder::Link,
            OpenFolder::NotClosed(Unlogged("Access is denied.".into())),
        ] {
            all.push(Known {
                folder: Some(folder),
                ..well()
            });
        }
        for login in [Err(()), Ok(LoginEntry::Other), Ok(LoginEntry::SwitchedOff)] {
            all.push(Known {
                login: Some(login),
                ..well()
            });
        }
        all.push(Known {
            start: vec![problem(ProblemKind::LoginEntry)],
            wants_login: false,
            elevated: true,
            ..well()
        });
        for prompt in [Prompt::Declined, Prompt::Failed] {
            all.push(Known {
                prompt: Some(prompt),
                ..well()
            });
        }
        all
    }

    #[test]
    fn every_state_has_its_words_in_both_languages() {
        for code in ["en", "de"] {
            let lang = Lang::new(code, &[]);
            let mut ids = Vec::new();
            for known in every_state() {
                let points = points(&lang, &known);
                let mut here: Vec<_> = points.iter().map(|p| p.id.clone()).collect();
                here.sort();
                here.dedup();
                assert_eq!(here.len(), points.len(), "two with one id: {here:?}");
                ids.extend(here);
                let mut texts = vec![page(&lang, &known).headline];
                for point in &points {
                    let whole = ["backup", "sync "].map(|own| point.id.starts_with(own));
                    assert_eq!(point.todo.is_empty(), whole.contains(&true), "{}", point.id);
                    let mut said = vec![&point.sentence, &point.todo];
                    said.retain(|text| !text.is_empty());
                    for text in &said {
                        assert!(text.ends_with('.'), "{}: {text}", point.id);
                    }
                    texts.extend(said.into_iter().cloned());
                    for act in [&point.act, &point.other].into_iter().flatten() {
                        let words = act.words(&lang);
                        assert!(words.text.ends_with('.'), "{}", words.text);
                        texts.extend([words.label, words.text]);
                    }
                }
                texts.extend(facts(&lang, &known).into_iter().map(|fact| fact.value));
                for text in texts {
                    let wrong = ["{", "}", "„“", "“”", "status."];
                    assert!(!wrong.iter().any(|wrong| text.contains(wrong)), "{text}");
                }
            }
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len(), 46, "{ids:?}");
        }
    }

    #[test]
    fn what_was_put_aside_is_said_until_it_is_deleted() {
        let folder = tempfile::tempdir().unwrap();
        let data = folder.path();
        assert_eq!(left_behind(&data.join("gone")), LeftBehind::default());
        for other in [
            settings::FILE,
            HISTORY,
            "settings.toml.badly",
            "hoardling.db.damaged-20-wal",
        ] {
            fs::write(data.join(other), "").unwrap();
        }
        fs::create_dir(data.join("settings.toml.bad7")).unwrap();
        assert_eq!(left_behind(data), LeftBehind::default());

        for (file, settings, history) in [
            ("settings.toml.bad", "settings.toml.bad", None),
            ("settings.toml.bad10", "settings.toml.bad10", None),
            ("settings.toml.bad2", "settings.toml.bad10", None),
            (
                "hoardling.db.damaged-9",
                "settings.toml.bad10",
                Some("hoardling.db.damaged-9"),
            ),
            (
                "hoardling.db.damaged-10",
                "settings.toml.bad10",
                Some("hoardling.db.damaged-10"),
            ),
        ] {
            fs::write(data.join(file), "").unwrap();
            let left = LeftBehind {
                settings: Some(settings.into()),
                history: history.map(Into::into),
            };
            assert_eq!(left_behind(data), left);
        }
    }

    /// The one that nobody could learn of before: the rules are gone, and all looks well.
    #[test]
    fn settings_that_are_replaced_leave_a_trace() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(settings::FILE);
        fs::write(&file, "skip_apps = ['KeePass']\nbroken [").unwrap();
        let mut loaded = settings::Settings::load(folder.path());
        assert_eq!(left_behind(folder.path()), LeftBehind::default());
        // "Record anyway", and then any change.
        loaded.pause_recording = false;
        loaded.settings.ocr = true;
        loaded.save(folder.path()).unwrap();
        let next = settings::Settings::load(folder.path());
        assert!(next.settings.skip_apps.is_empty() && next.problem.is_none());

        let known = Known {
            left: left_behind(folder.path()),
            ..well()
        };
        let point = points(&english(), &known).remove(0);
        assert_eq!(point.id, "old-settings");
        assert!(point.todo.contains("settings.toml.bad in the data folder"));
    }

    #[test]
    fn the_steps_lead_to_the_wanted_rows_and_keep_those_that_stay() {
        for (shown, wanted) in [
            ("", "abc"),
            ("abc", ""),
            ("abc", "abc"),
            ("abc", "bc"),
            ("bc", "abc"),
            ("abcd", "dxab"),
            ("aab", "ab"),
        ] {
            let ids = |text: &'static str| -> Vec<&str> {
                text.split("").filter(|id| !id.is_empty()).collect()
            };
            let (mut rows, wanted) = (ids(shown), ids(wanted));
            let steps = steps(&rows, &wanted);
            for step in &steps {
                match *step {
                    Step::Remove(at) => {
                        rows.remove(at);
                    }
                    Step::Insert(at) => rows.insert(at, wanted[at]),
                    Step::Replace(at) => rows[at] = wanted[at],
                }
            }
            assert_eq!(rows, wanted, "{shown}: {steps:?}");
        }
        use Step::{Remove, Replace};
        assert_eq!(
            steps(&["a", "b", "c"], &["b", "c"]),
            [Remove(0), Replace(0), Replace(1)]
        );
    }
}
