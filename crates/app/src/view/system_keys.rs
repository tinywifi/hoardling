//! The hotkeys that work in every app: what they should be, and what does not work.

use super::{View, WIN_V};
use crate::health::{self, HotkeyFault, Unlogged, WhyNoHotkey};
use crate::hotkeys::{self, Hotkeys, Problem, Refusal, System, Target};
use crate::lang::Lang;
use crate::screens::News;
use crate::settings::Settings;
use crate::startup::{WIN_V_GIVEN_BACK, win_v_failed};
use hoardling_sys::{Error, Platform};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Default)]
pub(super) struct SystemKeys {
    table: RefCell<Hotkeys>,
    /// It has no place in the table, since Windows has to give it up first.
    win_v: RefCell<WinV>,
    /// What the person knows about those that do not work.
    told: RefCell<Vec<String>>,
}

#[derive(Default)]
enum WinV {
    #[default]
    Off,
    /// It opens the window, or will once the person has signed in again.
    On,
    Failed(WhyNoHotkey),
}

struct Registry<'a>(&'a dyn Platform);

impl System for Registry<'_> {
    fn set_hotkey(&self, id: u32, keys: &str) -> Result<(), Error> {
        self.0.set_hotkey(id, keys)
    }

    fn clear_hotkey(&self, id: u32) -> Result<(), Error> {
        self.0.clear_hotkey(id)
    }
}

impl View {
    pub(super) fn follow_keys(&self, old: &Settings, new: &Settings) {
        if old.win_v && !new.win_v {
            let cleared = self.platform.clear_hotkey(WIN_V);
            match self.platform.give_back_win_v().and(cleared) {
                Ok(()) => self.tell(WIN_V_GIVEN_BACK),
                Err(e) => self.tell(&win_v_failed(&e)),
            }
        }
        self.look_after_keys();
    }

    /// The program that had a hotkey may have ended since.
    pub(super) fn look_after_keys(&self) {
        let problems = self.fill_keys();
        self.tell_of_keys(problems);
    }

    /// The system may have dropped them while the computer slept.
    pub(super) fn register_keys_again(self: &Rc<Self>) {
        for (id, why) in self.platform.register_again() {
            if id == WIN_V {
                self.system_keys.win_v.replace(WinV::Failed(why.into()));
            } else {
                self.system_keys.table.borrow_mut().refused(id, &why);
            }
        }
        self.fill_keys();
        self.follow(News::Hotkeys);
    }

    /// Registers what should be there and is not. Gives the sentences about those that do not work.
    pub(super) fn fill_keys(&self) -> Vec<String> {
        let wanted = self.wanted_keys();
        let registry = Registry(&*self.platform);
        let problems = self.system_keys.table.borrow_mut().fill(&registry, &wanted);
        self.look_after_win_v();
        self.report_keys(problems)
    }

    /// What a hotkey is recorded as, by its number.
    pub(super) fn keys_of_hotkey(&self, id: u32) -> Option<String> {
        if id == WIN_V {
            return Some("Win+V".into());
        }
        let table = self.system_keys.table.borrow();
        table.keys(table.target(id)?).map(str::to_string)
    }

    fn wanted_keys(&self) -> Vec<(Target, String)> {
        hotkeys::wanted(&self.loaded.borrow().settings, [])
    }

    fn look_after_win_v(&self) {
        let wanted = self.loaded.borrow().settings.win_v;
        // Not borrowed while the system is asked.
        let now = self.system_keys.win_v.take();
        let next = match now {
            _ if !wanted => WinV::Off,
            WinV::On => WinV::On,
            WinV::Off | WinV::Failed(_) => match self.take_win_v() {
                Ok(()) => WinV::On,
                Err(why) => WinV::Failed(why.into()),
            },
        };
        self.system_keys.win_v.replace(next);
    }

    /// Tells the status about these and all others that do not work.
    fn report_keys(&self, mut problems: Vec<Problem>) -> Vec<String> {
        problems.extend(self.system_keys.table.borrow().problems());
        let (lang, wanted) = (self.lang(), self.wanted_keys());
        let problems = problems.into_iter();
        let mut faults: Vec<_> = problems.map(|p| fault(&p, &wanted, &lang)).collect();
        if let WinV::Failed(why) = &*self.system_keys.win_v.borrow() {
            faults.push(HotkeyFault {
                command: "win-v".into(),
                keys: Unlogged("Win+V".into()),
                why: why.clone(),
            });
        }
        let mut health = self.health.borrow_mut();
        health.handle(health::Event::Hotkeys(faults));
        let problems = health.status().hotkeys.iter();
        problems
            .map(|p| format!("{} {}", p.sentence(&lang), p.todo(&lang)))
            .collect()
    }

    /// Says nothing twice.
    fn tell_of_keys(&self, problems: Vec<String>) {
        let told = self.system_keys.told.replace(problems.clone());
        for problem in problems.iter().filter(|p| !told.contains(p)) {
            self.tell(problem);
        }
    }
}

fn fault(problem: &Problem, wanted: &[(Target, String)], lang: &Lang) -> HotkeyFault {
    let command = match &problem.target {
        Target::Window => "hotkey".into(),
        Target::Command(id) => id.clone(),
        Target::Clip(id) => format!("clip {}", id.0),
        Target::Group(id) => format!("group {id}"),
    };
    let keys = match &problem.why {
        // Nobody wants them any more.
        Refusal::NotReleased { keys } => hotkeys::localized(keys, lang),
        // Of two for one command it is the second that does not work.
        _ => {
            let own = wanted.iter().rfind(|(target, _)| *target == problem.target);
            let name = |keys: &str| hotkeys::localized(&hotkeys::name(keys, |_| None), lang);
            own.map(|(_, keys)| name(keys)).unwrap_or_default()
        }
    };
    let why = match &problem.why {
        Refusal::OtherProgram { .. } | Refusal::Used { .. } | Refusal::Twice { .. } => {
            WhyNoHotkey::Taken
        }
        Refusal::Reserved { .. } => WhyNoHotkey::Reserved,
        why @ (Refusal::System { .. }
        | Refusal::StillHeld { .. }
        | Refusal::Lost { .. }
        | Refusal::NotReleased { .. }) => WhyNoHotkey::Other(Unlogged(why.sentence(lang))),
        _ => WhyNoHotkey::NotAKey,
    };
    HotkeyFault {
        command,
        keys: Unlogged(keys),
        why,
    }
}
