//! What the status screen says and what its buttons do, as plain data and functions.

use std::path::PathBuf;
use std::time::SystemTime;

use crate::health::{self, Problem};
use crate::help;
use crate::lang::Lang;
use crate::settings::Every;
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
    /// From `startup::start_problems`.
    pub start: Vec<startup::Problem>,
    pub wants_login: bool,
    /// What `check_login_entry` was given, without the error.
    pub login: Option<Result<LoginEntry, ()>>,
    /// The notice of `instance::claim`.
    pub folder: Option<String>,
    /// The last `tell` of the backup plan, until a backup is made.
    pub backup_failed: Option<String>,
    pub backups: Every,
    pub last_backup: Option<SystemTime>,
    pub elevated: bool,
    pub elevation: Option<Elevation>,
    pub prompt: Option<Prompt>,
    pub removable: bool,
    /// The folder of this copy has the file `portable`.
    pub portable: bool,
    pub clips: u64,
    /// Of the history, in bytes.
    pub size: u64,
    pub sync: bool,
    /// The version in `Checked::Newer`.
    pub newer: Option<String>,
    pub checked: Option<Checked>,
}

/// What a button does. The app does it, and the words for it are here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    OpenData,
    Settings,
    /// Opens the settings at this one, by its id in `help`.
    Setting(&'static str),
    Keys,
    StartListener,
    AllowPasting,
    StartupApps,
    RecordAnyway,
    Resume,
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
        words(
            lang,
            match self {
                Act::OpenData => "folder",
                Act::Settings => "settings",
                Act::Setting(_) => "setting",
                Act::Keys => "keys",
                Act::StartListener => "try-again",
                Act::AllowPasting => "allow",
                Act::StartupApps => "startup-apps",
                Act::RecordAnyway => "record-anyway",
                Act::Resume => "resume",
                Act::Download => "download",
            },
        )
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
    /// What to do. Empty if there is nothing.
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

    fn reason(self, lang: &Lang, reason: &str) -> Point {
        let reason = match reason {
            "" => String::new(),
            reason => lang.say("status.reason", &[("reason", reason)]),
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
    pub points: Vec<Point>,
    pub facts: Vec<Fact>,
    /// What to send with a report.
    pub report: String,
    pub log: Option<Words>,
    /// Where the log is, for a copy that opens no folder.
    pub log_place: String,
    pub copy: Words,
}

pub fn page(lang: &Lang, known: &Known) -> Page {
    let points = points(lang, known);
    let path = known.data.join(crate::log::FILE).display().to_string();
    Page {
        title: lang.say("status.title", &[]),
        headline: headline(lang, &points),
        points,
        facts: facts(lang, known),
        report: lang.say("status.report", &[]),
        log: (!known.elevated).then(|| words(lang, "log")),
        log_place: match known.elevated {
            true => lang.say("status.log-place", &[("path", &path)]),
            false => String::new(),
        },
        copy: words(lang, "copy"),
    }
}

fn setting<'a>(lang: &'a Lang, id: &'a str) -> &'a str {
    help::entry(id).map_or(id, |entry| lang.label(entry))
}

/// A fault that has its words in `status.what` and `status.todo`. `named` is a setting.
fn fault(lang: &Lang, id: &str, named: &str) -> Point {
    let mac = cfg!(target_os = "macos") && ["login-other", "login-unread"].contains(&id);
    let todo = format!("status.todo.{id}{}", if mac { "-mac" } else { "" });
    let what = lang.say(&format!("status.what.{id}"), &[]);
    let todo = lang.say(&todo, &[("setting", setting(lang, named))]);
    Point::new(id, true, what, todo)
}

/// A text that the logic has only in English and in one piece.
fn told(id: &str, text: &str) -> Point {
    let (sentence, todo) = text.split_once(". ").unwrap_or((text, ""));
    let sentence = format!("{}.", sentence.trim_end_matches('.'));
    Point::new(id, true, sentence, todo.into())
}

fn choice(lang: &Lang, id: &str) -> Point {
    let what = lang.say(&format!("status.choice.{id}"), &[]);
    let todo = lang.say(&format!("status.choice-todo.{id}"), &[]);
    Point::new(id, false, what, todo)
}

fn of_health(lang: &Lang, problem: &Problem, elevated: bool) -> Point {
    let sentence = problem.sentence(lang);
    let id = match problem {
        // There can be several, and no two say the same.
        Problem::Hotkey { .. } => format!("hotkey {sentence}"),
        other => other.key().into(),
    };
    let (act, other) = match problem.key() {
        "settings" => (Some(Act::Settings), Some(Act::RecordAnyway)),
        "not-started" => (Some(Act::StartListener), None),
        "hotkey" => (Some(Act::Keys), None),
        "needs-permission" if !elevated => (Some(Act::AllowPasting), None),
        _ => (None, None),
    };
    Point {
        act,
        other,
        ..Point::new(&id, true, sentence, problem.todo(lang))
    }
}

/// The heaviest first: who can read the clips, what is not saved, what does not work, what does
/// not start, and after them what a person chose.
pub fn points(lang: &Lang, known: &Known) -> Vec<Point> {
    let mut points = Vec::new();
    let health = &known.health;
    let of_health = |problem| of_health(lang, problem, known.elevated);
    let start = |kind| known.start.iter().find(|problem| problem.kind == kind);
    // An administrator copy starts no other program, and a page of the system is one.
    let outside = |point: Point, act| match known.elevated {
        true => point,
        false => point.act(act),
    };

    if let Some(notice) = &known.folder {
        points.push(told("folder", notice));
    }
    if let Some(problem) = start(ProblemKind::DataFolder) {
        let point = fault(lang, "data-folder", "").reason(lang, &problem.reason);
        points.push(outside(point, Act::OpenData));
    }
    let broken = start(ProblemKind::Settings);
    if let Some(problem) = &health.recording {
        let reason = broken.map_or("", |broken| broken.reason.as_str());
        points.push(of_health(problem).reason(lang, reason));
    }
    points.extend(health.listener.iter().map(of_health));
    points.extend(health.pasting.iter().map(of_health));
    points.extend(health.hotkeys.iter().map(of_health));
    if let Some(problem) = broken.filter(|_| health.recording.is_none()) {
        let point = fault(lang, "settings-partly", "").reason(lang, &problem.reason);
        points.push(outside(point, Act::OpenData));
    }
    if let Some(told_once) = &known.backup_failed {
        points.push(told("backup", told_once).act(Act::Setting("scheduled-backup")));
    }
    let login = || Act::Setting("autostart");
    if let Some(problem) = start(ProblemKind::LoginEntry) {
        points.push(if known.wants_login {
            let point = fault(lang, "login-not-set", "autostart").act(login());
            point.reason(lang, &problem.reason)
        } else {
            let point = fault(lang, "login-not-removed", "").reason(lang, &problem.reason);
            outside(point, Act::StartupApps)
        });
    } else {
        points.extend(match known.login {
            Some(Ok(LoginEntry::Other)) => {
                Some(fault(lang, "login-other", "autostart").act(login()))
            }
            Some(Ok(LoginEntry::SwitchedOff)) if known.wants_login => {
                Some(outside(fault(lang, "login-off", ""), Act::StartupApps))
            }
            Some(Err(())) => Some(fault(lang, "login-unread", "autostart").act(login())),
            _ => None,
        });
    }
    let administrator = || Act::Setting("elevated-mode");
    match known.prompt {
        Some(Prompt::Ended) => {
            points.push(fault(lang, "elevation-ended", "elevated-mode").act(administrator()));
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
        points.push(choice(lang, "administrator").act(administrator()));
    } else if known.prompt == Some(Prompt::Declined) {
        points.push(choice(lang, "declined").act(administrator()));
    } else if known.elevation == Some(Elevation::NotAtLogin) {
        points.push(choice(lang, "login-rights"));
    }
    if known.removable {
        points.push(choice(lang, "removable"));
    }
    let written = known.wants_login && known.login == Some(Ok(LoginEntry::Missing));
    if written && start(ProblemKind::LoginEntry).is_none() {
        points.push(choice(lang, "login-rewritten"));
    }
    if let Some(first) = points.iter_mut().find(|p| p.fault && p.act.is_some()) {
        first.main = true;
    }
    points
}

fn headline(lang: &Lang, points: &[Point]) -> String {
    match points.iter().filter(|point| point.fault).count() {
        0 => lang.say("status.all-well", &[]),
        faults => lang.count("status.faults", faults as u64, &[]),
    }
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
    let health = &known.health;
    let stopped = [&health.recording, &health.listener].map(|problem| {
        let missed = |p: &Problem| ["missed-copy", "clipboard-busy"].contains(&p.key());
        problem.as_ref().is_some_and(|problem| !missed(problem))
    });
    // Otherwise a point says it.
    if !health.paused && !stopped.contains(&true) {
        facts.push(fact("recording", value("recording-on", &[])));
    }
    let clips = lang.count("clips", known.clips, &[]);
    let size = size(lang, known.size);
    facts.push(fact(
        "history",
        value("history", &[("clips", &clips), ("size", &size)]),
    ));
    let backup = match known.last_backup {
        Some(made) => age(lang, made, known.now),
        None if known.backups != Every::Off => value("no-backup", &[]),
        None => value(
            "backup-off",
            &[("setting", setting(lang, "scheduled-backup"))],
        ),
    };
    facts.push(fact("backup", backup));
    let sync = if known.sync { "sync-on" } else { "sync-off" };
    facts.push(fact("sync", value(sync, &[])));
    let version = env!("CARGO_PKG_VERSION");
    let compared = match (&known.newer, &known.checked) {
        // The download is the setup, which would put a second copy beside this one.
        (Some(newer), _) if known.portable => value(
            "version-newer-portable",
            &[("version", version), ("newer", newer)],
        ),
        (Some(newer), _) => value("version-newer", &[("version", version), ("newer", newer)]),
        (None, Some(Checked::UpToDate)) => value("version-newest", &[("version", version)]),
        (None, Some(Checked::Failed(_))) => value("version-failed", &[("version", version)]),
        _ => value("version-unknown", &[("version", version)]),
    };
    let offer = known.newer.is_some() && !known.portable;
    facts.push(Fact {
        act: offer.then_some(Act::Download),
        ..fact("version", compared)
    });
    facts
}

/// What "Copy the facts" puts on the clipboard, always in English. It names the kinds of faults and
/// not their reasons, which can hold folders and names. `lines` are the last ones of `log::recent`.
pub fn copied(known: &Known, lines: &[String]) -> String {
    let english = Lang::new("en", &[]);
    let health = &known.health;
    let mut kinds: Vec<&str> = [&health.recording, &health.listener, &health.pasting]
        .into_iter()
        .flatten()
        .chain(&health.hotkeys)
        .map(Problem::key)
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
        size(&english, known.size),
        list(kinds),
        list(states.into_iter().flatten().collect()),
        lines.join("\n"),
    )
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
    use crate::health::{Event, Health, ListenerFault, Recording};
    use hoardling_sys::{Blocked, HotkeyProblem, Pasted};

    fn english() -> Lang {
        Lang::new("en", &[])
    }

    fn well() -> Known {
        let now = SystemTime::now();
        Known {
            now,
            data: r"C:\Users\mira\AppData\Local\Hoardling".into(),
            health: health::Status::default(),
            paused_since: None,
            start: Vec::new(),
            wants_login: true,
            login: Some(Ok(LoginEntry::Current)),
            folder: None,
            backup_failed: None,
            backups: Every::Day,
            last_backup: Some(now - std::time::Duration::from_secs(3 * 3600 + 60)),
            elevated: false,
            elevation: None,
            prompt: None,
            removable: false,
            portable: false,
            clips: 1204,
            size: 50_540_000,
            sync: false,
            newer: None,
            checked: Some(Checked::UpToDate),
        }
    }

    fn after(events: Vec<Event>) -> health::Status {
        let mut health = Health::default();
        for event in events {
            health.handle(event);
        }
        health.status().clone()
    }

    fn problem(kind: ProblemKind, reason: &str) -> startup::Problem {
        startup::Problem {
            kind,
            text: "",
            reason: reason.into(),
        }
    }

    fn four_faults() -> Known {
        let broken = Recording::BrokenRule(vec!["skip_patterns".into()]);
        let taken = ("hotkey".into(), "Ctrl+Shift+V".into(), HotkeyProblem::Taken);
        Known {
            health: after(vec![
                Event::Recording(broken),
                Event::Hotkeys(vec![taken]),
                Event::Pasted(Pasted::OnlyCopied(Blocked::ElevatedTarget)),
            ]),
            login: Some(Ok(LoginEntry::SwitchedOff)),
            ..well()
        }
    }

    #[test]
    fn the_heaviest_comes_first_and_a_choice_is_no_fault() {
        let lang = english();
        let all = points(
            &lang,
            &Known {
                removable: true,
                folder: Some("The folder was open until now. Look through your settings.".into()),
                ..four_faults()
            },
        );
        let ids: Vec<&str> = all.iter().map(|point| point.id.as_str()).collect();
        assert_eq!(ids[..3], ["folder", "settings", "elevated-target"]);
        assert!(ids[3].starts_with("hotkey "));
        assert_eq!(ids[4..], ["login-off", "removable"]);
        // One button is filled, and it is the first that repairs something.
        let main = all.iter().filter(|point| point.main).map(|point| &point.id);
        assert_eq!(main.collect::<Vec<_>>(), ["settings"]);
        assert_eq!(headline(&lang, &all), "5 things need attention.");
        assert_eq!(all[0].todo, "Look through your settings.");

        let paused = Known {
            health: after(vec![Event::Recording(Recording::Paused)]),
            ..well()
        };
        let administrator = Known {
            elevated: true,
            ..well()
        };
        for calm in [paused, administrator] {
            let calm = points(&lang, &calm);
            assert_eq!(calm.len(), 1);
            assert!(!calm[0].main && calm[0].act.is_some());
            assert_eq!(headline(&lang, &calm), "Everything works.");
        }
    }

    #[test]
    fn the_copied_facts_name_no_folder_and_nothing_typed() {
        let secret = r"C:\Users\mira\hunter2";
        let broken = Recording::BrokenRule(vec!["skip_hunter2".into()]);
        let known = Known {
            start: vec![problem(ProblemKind::DataFolder, secret)],
            folder: Some(format!("Open: {secret}. Close it.")),
            backup_failed: Some(format!("No room in {secret}. Try again.")),
            checked: Some(Checked::Failed(secret.into())),
            health: after(vec![Event::Recording(broken)]),
            ..well()
        };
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
    fn every_state(lang: &Lang) -> Vec<Point> {
        let start = [
            ProblemKind::DataFolder,
            ProblemKind::Settings,
            ProblemKind::LoginEntry,
        ];
        let start = start.map(|kind| problem(kind, "The drive is full"));
        let mut all = Vec::new();
        for blocked in [
            Blocked::NeedsPermission,
            Blocked::ElevatedTarget,
            Blocked::NoTarget,
            Blocked::NotInFront,
        ] {
            for fault in [ListenerFault::NotStarted, ListenerFault::ClipboardBusy] {
                let health = after(vec![
                    Event::ListenerFailed(fault),
                    Event::Pasted(Pasted::OnlyCopied(blocked)),
                ]);
                all.push(Known { health, ..well() });
            }
        }
        let missed = [
            Event::Seen { change: 1 },
            Event::Shown { change: 2 },
            Event::Recording(Recording::BrokenRule(Vec::new())),
        ];
        for login in [
            LoginEntry::Missing,
            LoginEntry::Other,
            LoginEntry::SwitchedOff,
        ] {
            for prompt in [Prompt::Ended, Prompt::Declined, Prompt::Failed] {
                all.push(Known {
                    health: after(missed.to_vec()),
                    login: Some(Ok(login)),
                    prompt: Some(prompt),
                    checked: Some(Checked::Older),
                    removable: true,
                    ..well()
                });
            }
        }
        for wants_login in [true, false] {
            all.push(Known {
                start: start.to_vec(),
                wants_login,
                elevated: wants_login,
                health: after(vec![Event::Recording(Recording::Paused)]),
                ..well()
            });
            all.push(Known {
                login: Some(Err(())),
                elevation: Some(Elevation::NotAtLogin),
                ..four_faults()
            });
        }
        all.iter().flat_map(|known| points(lang, known)).collect()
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
                for act in [&point.act, &point.other].into_iter().flatten() {
                    let words = act.words(&lang);
                    for text in [&words.label, &words.text] {
                        assert!(!text.starts_with("status."), "{text}");
                    }
                }
                ids.push(point.id);
            }
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len(), 25, "{ids:?}");
        }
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
