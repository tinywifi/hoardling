//! What works and what does not: recording, the clipboard listener, the hotkeys
//! and pasting, with one sentence and one thing to do for each problem.

use crate::help;
use crate::lang::Lang;
use hoardling_sys::{Blocked, HotkeyProblem, Pasted};

/// Holds no words but those of the hotkeys, so that the others follow a change of the language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// The settings that could not be read, by their ids in `help`. Empty when the whole file
    /// could not. `None` stands for a key we do not know, which is something a person typed.
    Settings(Vec<Option<&'static str>>),
    Listener(ListenerFault),
    /// A copy was missed, and the listener was started again.
    MissedCopy,
    Hotkey {
        sentence: String,
        todo: &'static str,
    },
    Pasting(Blocked),
}

impl Problem {
    /// What does not work.
    pub fn sentence(&self, lang: &Lang) -> String {
        match self {
            Problem::Settings(ids) => {
                let names = ids.iter().map(|id| match id.and_then(help::entry) {
                    Some(entry) => lang.say("status.quoted", &[("name", lang.label(entry))]),
                    None => lang.say("status.privacy-rule", &[]),
                });
                let what = names
                    .reduce(|first, last| {
                        lang.say("status.and", &[("first", &first), ("last", &last)])
                    })
                    .unwrap_or_else(|| lang.say("status.settings-file", &[]));
                lang.say("status.what.settings", &[("what", &what)])
            }
            Problem::Hotkey { sentence, .. } => sentence.clone(),
            other => lang.say(&format!("status.what.{}", other.key()), &[]),
        }
    }

    /// What to do about it.
    pub fn todo(&self, lang: &Lang) -> String {
        match self {
            Problem::Hotkey { todo, .. } => todo.to_string(),
            other => lang.say(&format!("status.todo.{}", other.key()), &[]),
        }
    }

    /// The window offers to open the settings beside this one.
    pub fn open_settings(&self) -> bool {
        matches!(self, Problem::Settings(_) | Problem::Hotkey { .. })
    }

    /// The name of the kind, under which the language files have its sentences.
    pub fn key(&self) -> &'static str {
        match self {
            Problem::Settings(_) => "settings",
            Problem::Listener(ListenerFault::NotStarted) => "not-started",
            Problem::Listener(ListenerFault::ClipboardBusy) => "clipboard-busy",
            Problem::MissedCopy => "missed-copy",
            Problem::Hotkey { .. } => "hotkey",
            Problem::Pasting(Blocked::NeedsPermission) => "needs-permission",
            Problem::Pasting(Blocked::ElevatedTarget) => "elevated-target",
            Problem::Pasting(Blocked::NoTarget) => "no-target",
            Problem::Pasting(Blocked::NotInFront) => "not-in-front",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// Paused because the person asked for it, which is not a problem.
    pub paused: bool,
    pub recording: Option<Problem>,
    pub listener: Option<Problem>,
    pub hotkeys: Vec<Problem>,
    pub pasting: Option<Problem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recording {
    On,
    Paused,
    /// The settings that could not be read. Empty when the whole file could not.
    BrokenRule(Vec<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListenerFault {
    NotStarted,
    /// A clipboard change arrived and another program kept the clipboard shut.
    ClipboardBusy,
}

/// The `change` fields hold the system's clipboard change number, 0 when it
/// could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Recording(Recording),
    ListenerFailed(ListenerFault),
    /// The listener was started, at first or again.
    ListenerStarted,
    /// The listener reported a change and it has been dealt with, recorded or
    /// not.
    Copied {
        change: i64,
    },
    /// A number that is no news: the one at startup, or right after Hoardling
    /// wrote the clipboard itself.
    Seen {
        change: i64,
    },
    /// Every hotkey that could not be set in one round: command id, keys and
    /// why. Empty when all of them work.
    Hotkeys(Vec<(String, String, HotkeyProblem)>),
    Pasted(Pasted),
    Woke {
        change: i64,
    },
    Shown {
        change: i64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Nothing,
    /// Start the listener again and read the clipboard once.
    RestartListener,
}

#[derive(Debug, Default)]
pub struct Health {
    status: Status,
    seen: Option<i64>,
    /// The listener could not be started, so each look tries again.
    stopped: bool,
}

impl Health {
    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn handle(&mut self, event: Event) -> Action {
        match event {
            Event::Recording(state) => {
                self.status.paused = state == Recording::Paused;
                self.status.recording = match state {
                    Recording::BrokenRule(rules) => Some(Problem::Settings(known_settings(&rules))),
                    Recording::On | Recording::Paused => None,
                };
            }
            // Only a start ends `stopped`: a late read says nothing about the listener.
            Event::ListenerFailed(fault) => {
                if fault == ListenerFault::NotStarted {
                    self.stopped = true;
                    self.status.listener = Some(Problem::Listener(fault));
                } else if !self.stopped {
                    self.status.listener = Some(Problem::Listener(fault));
                }
            }
            Event::ListenerStarted => {
                // Only the failure to start is over: a missed copy stays said.
                if std::mem::take(&mut self.stopped) {
                    self.status.listener = None;
                }
            }
            Event::Copied { change } => {
                self.seen = known(change);
                if !self.stopped {
                    self.status.listener = None;
                }
            }
            Event::Seen { change } => self.seen = known(change),
            Event::Hotkeys(failed) => {
                self.status.hotkeys.clear();
                for (command, keys, why) in failed {
                    let problem = hotkey_problem(&command, &keys, why);
                    if !self.status.hotkeys.contains(&problem) {
                        self.status.hotkeys.push(problem);
                    }
                }
            }
            Event::Pasted(Pasted::Sent) => self.status.pasting = None,
            Event::Pasted(Pasted::OnlyCopied(why)) => {
                self.status.pasting = Some(Problem::Pasting(why));
            }
            Event::Woke { change } | Event::Shown { change } => return self.look(change),
        }
        Action::Nothing
    }

    fn look(&mut self, change: i64) -> Action {
        let missed =
            known(change).is_some_and(|now| self.seen.replace(now).is_some_and(|seen| seen != now));
        if missed && !self.stopped {
            self.status.listener = Some(Problem::MissedCopy);
        }
        if missed || self.stopped {
            Action::RestartListener
        } else {
            Action::Nothing
        }
    }
}

fn known(change: i64) -> Option<i64> {
    (change != 0).then_some(change)
}

fn known_settings(rules: &[String]) -> Vec<Option<&'static str>> {
    let id = |rule: &String| {
        let key = rule.rsplit('.').next().unwrap_or(rule);
        help::entry(&key.replace('_', "-")).map(|entry| entry.id)
    };
    rules.iter().map(id).collect()
}

fn hotkey_problem(command: &str, keys: &str, why: HotkeyProblem) -> Problem {
    let name = help::entry(command).map_or_else(
        || format!("The hotkey {keys}"),
        |entry| format!("The hotkey for “{}”", entry.label),
    );
    let why = match why {
        HotkeyProblem::Taken => "is already used by another program or hotkey",
        HotkeyProblem::Reserved => "is reserved by the system",
        HotkeyProblem::NotAKey => "uses keys that cannot be a hotkey",
    };
    Problem::Hotkey {
        sentence: format!("{name} does not work: it {why}."),
        todo: "Choose other keys in the settings.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn english(problem: &Problem) -> (String, String) {
        let lang = Lang::new("en", &[]);
        (problem.sentence(&lang), problem.todo(&lang))
    }

    fn seen(change: i64) -> Health {
        let mut health = Health::default();
        health.handle(Event::Seen { change });
        health
    }

    #[test]
    fn missed_change_restarts_the_listener() {
        for look in [Event::Woke { change: 8 }, Event::Shown { change: 8 }] {
            let mut health = seen(7);
            assert_eq!(health.handle(look.clone()), Action::RestartListener);
            assert!(health.status().listener.is_some());
            // The same number is not news twice.
            assert_eq!(health.handle(look), Action::Nothing);
            health.handle(Event::Copied { change: 9 });
            assert_eq!(health.status().listener, None);
        }
    }

    #[test]
    fn an_unchanged_or_own_or_first_number_is_not_missed() {
        let mut health = Health::default();
        assert_eq!(health.handle(Event::Shown { change: 3 }), Action::Nothing);
        health.handle(Event::Seen { change: 4 });
        assert_eq!(health.handle(Event::Shown { change: 4 }), Action::Nothing);
        health.handle(Event::Copied { change: 5 });
        assert_eq!(health.handle(Event::Woke { change: 5 }), Action::Nothing);
        assert_eq!(*health.status(), Status::default());
    }

    #[test]
    fn an_unknown_number_is_never_a_missed_copy() {
        let mut health = seen(7);
        assert_eq!(health.handle(Event::Shown { change: 0 }), Action::Nothing);
        assert_eq!(health.handle(Event::Shown { change: 7 }), Action::Nothing);
        for unknown in [Event::Seen { change: 0 }, Event::Copied { change: 0 }] {
            health.handle(unknown);
            assert_eq!(health.handle(Event::Woke { change: 9 }), Action::Nothing);
        }
    }

    #[test]
    fn a_listener_that_did_not_start_is_tried_again() {
        let mut health = seen(1);
        health.handle(Event::ListenerFailed(ListenerFault::NotStarted));
        let problem = health.status().listener.clone();
        assert_eq!(
            health.handle(Event::Shown { change: 1 }),
            Action::RestartListener
        );
        // It keeps the sentence that says what is wrong.
        assert_eq!(health.status().listener, problem);
        health.handle(Event::ListenerStarted);
        assert_eq!(health.status().listener, None);
        assert_eq!(health.handle(Event::Shown { change: 1 }), Action::Nothing);

        // Starting again does not unsay that a copy was missed.
        health.handle(Event::Shown { change: 3 });
        health.handle(Event::ListenerStarted);
        assert!(health.status().listener.is_some());
    }

    #[test]
    fn a_busy_clipboard_is_said_until_a_copy_gets_through() {
        let mut health = seen(1);
        health.handle(Event::ListenerFailed(ListenerFault::ClipboardBusy));
        let (sentence, _) = english(health.status().listener.as_ref().unwrap());
        assert!(sentence.contains("kept the clipboard open"));
        assert_eq!(health.handle(Event::Shown { change: 1 }), Action::Nothing);
        health.handle(Event::Copied { change: 2 });
        assert_eq!(health.status().listener, None);
    }

    #[test]
    fn a_late_read_does_not_end_the_retries() {
        for late in [
            Event::ListenerFailed(ListenerFault::ClipboardBusy),
            Event::Copied { change: 1 },
        ] {
            let mut health = seen(1);
            health.handle(Event::ListenerFailed(ListenerFault::NotStarted));
            let problem = health.status().listener.clone();
            health.handle(late);
            assert_eq!(health.status().listener, problem);
            assert_eq!(
                health.handle(Event::Shown { change: 1 }),
                Action::RestartListener
            );
        }
    }

    #[test]
    fn a_new_round_replaces_the_hotkey_problems() {
        let mut health = seen(1);
        health.handle(Event::Hotkeys(vec![(
            "status".into(),
            "Ctrl+1".into(),
            HotkeyProblem::Taken,
        )]));
        assert_eq!(health.handle(Event::Woke { change: 1 }), Action::Nothing);
        assert_eq!(health.status().hotkeys.len(), 1);
        health.handle(Event::Hotkeys(Vec::new()));
        assert!(health.status().hotkeys.is_empty());
    }

    #[test]
    fn one_problem_is_shown_once() {
        let mut health = Health::default();
        let taken = (
            "status".to_string(),
            "Ctrl+1".to_string(),
            HotkeyProblem::Taken,
        );
        for _ in 0..2 {
            health.handle(Event::Hotkeys(vec![taken.clone(), taken.clone()]));
            health.handle(Event::Pasted(Pasted::OnlyCopied(Blocked::NoTarget)));
        }
        assert_eq!(health.status().hotkeys.len(), 1);
        assert!(health.status().pasting.is_some());
        health.handle(Event::Pasted(Pasted::Sent));
        assert_eq!(health.status().pasting, None);
    }

    #[test]
    fn a_pause_is_no_problem_and_a_broken_rule_is() {
        let mut health = Health::default();
        health.handle(Event::Recording(Recording::Paused));
        assert!(health.status().paused && health.status().recording.is_none());

        health.handle(Event::Recording(Recording::BrokenRule(vec![
            "skip_apps".into(),
            "skip_hunter2".into(),
        ])));
        let problem = health.status().recording.clone().unwrap();
        assert!(!health.status().paused && problem.open_settings());
        assert_eq!(
            english(&problem).0,
            "Recording is paused, because “Apps to leave out” and a privacy rule could not be read."
        );
        assert!(!format!("{problem:?}").contains("hunter2"));
        let german = problem.sentence(&Lang::new("de", &[]));
        assert!(
            german.contains("„Ausgeschlossene Apps“ und eine"),
            "{german}"
        );
        assert_eq!(
            english(&Problem::Settings(Vec::new())).0,
            "Recording is paused, because the settings file could not be read."
        );

        health.handle(Event::Recording(Recording::On));
        assert_eq!(*health.status(), Status::default());
    }

    /// A key that the file does not have comes back as itself.
    #[test]
    fn every_problem_has_its_words() {
        let lang = Lang::new("en", &[]);
        for problem in [
            Problem::Settings(Vec::new()),
            Problem::Listener(ListenerFault::NotStarted),
            Problem::Listener(ListenerFault::ClipboardBusy),
            Problem::MissedCopy,
            Problem::Pasting(Blocked::NeedsPermission),
            Problem::Pasting(Blocked::ElevatedTarget),
            Problem::Pasting(Blocked::NoTarget),
            Problem::Pasting(Blocked::NotInFront),
        ] {
            for said in [problem.sentence(&lang), problem.todo(&lang)] {
                assert!(
                    !said.starts_with("status.") && !said.contains('{'),
                    "{said}"
                );
            }
        }
    }

    #[test]
    fn status_says_what_to_do() {
        let mut health = Health::default();
        for (why, word) in [
            (Blocked::NeedsPermission, "not allowed"),
            (Blocked::ElevatedTarget, "administrator"),
            (Blocked::NoTarget, "no window"),
            (Blocked::NotInFront, "to the front"),
        ] {
            health.handle(Event::Pasted(Pasted::OnlyCopied(why)));
            let (sentence, todo) = english(health.status().pasting.as_ref().unwrap());
            assert!(sentence.contains(word), "{why:?}");
            assert!(sentence.ends_with('.') && todo.ends_with('.'));
        }
        health.handle(Event::Hotkeys(vec![(
            "no such command".into(),
            "Ctrl+9".into(),
            HotkeyProblem::Reserved,
        )]));
        let (sentence, todo) = english(&health.status().hotkeys[0]);
        assert!(sentence.starts_with("The hotkey Ctrl+9 does not work"));
        assert!(todo.contains("other keys"));
    }
}
