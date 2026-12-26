//! The settings that the system has to follow: administrator rights and the icon in the tray.

use super::{View, sentence};
use crate::instance::elevated;
use crate::settings::Settings;
use crate::startup::{
    ELEVATED_UNTIL_QUIT, Elevation, Prompt, Rights, WATCH_NEW, after_prompt, ask_with_args,
    elevation, has_ended,
};
use slint::Timer;
use std::cell::Cell;
use std::rc::Rc;

#[derive(Default)]
pub(super) struct System {
    rights: Cell<Rights>,
    /// The person is being asked for them, or the new copy is being watched.
    asking: Cell<bool>,
}

impl View {
    /// For the status screen. With `Prompt::Running` this copy ends for the one that has the rights.
    pub fn rights(&self) -> Rights {
        self.system.rights.get()
    }

    /// What `startup::ask_for_rights` came to.
    pub fn on_rights(&self, rights: Rights) {
        self.system.rights.set(rights);
        if let Some(note) = rights.note() {
            self.tell(note);
        }
    }

    /// `saved` is whether another copy would find the new settings in the file.
    pub(super) fn follow_system(self: &Rc<Self>, old: &Settings, new: &Settings, saved: bool) {
        if new.tray_icon != old.tray_icon {
            self.show_tray_icon(new.tray_icon);
        }
        if saved && new.elevated_mode != old.elevated_mode {
            self.later(|view| view.follow_elevated_mode());
        }
    }

    pub(super) fn show_tray_icon(&self, on: bool) {
        if let Err(e) = self.platform.set_tray_visible(on) {
            let key = if on {
                "system.icon-not-shown"
            } else {
                "system.icon-not-hidden"
            };
            let reason = sentence(&e.to_string());
            self.tell(&self.lang().say(key, &[("reason", &reason)]));
        }
    }

    fn follow_elevated_mode(self: &Rc<Self>) {
        // The start went by the old setting, so what came of it counts no more.
        self.system.rights.take();
        let wanted = self.loaded.borrow().settings.elevated_mode;
        if !wanted {
            if elevated() {
                self.tell(ELEVATED_UNTIL_QUIT);
            }
            return;
        }
        let answer = elevation(true, elevated(), false, self.platform.can_elevate(), false);
        match answer {
            Elevation::Restart => self.restart_elevated(),
            Elevation::NotOffered => self.go_on_without_rights(answer.note()),
            Elevation::GoOn | Elevation::NotAtLogin => {}
        }
    }

    /// The history is open here, so the new copy gets it only after this one has ended.
    fn restart_elevated(self: &Rc<Self>) {
        if self.system.asking.replace(true) {
            return;
        }
        match ask_with_args(&self.dir, |args| self.platform.start_elevated(args)) {
            Err(prompt) => self.on_prompt(prompt),
            Ok(ended) => {
                let view = self.clone();
                Timer::single_shot(WATCH_NEW, move || {
                    let gone = has_ended(&ended);
                    view.on_prompt(if gone { Prompt::Ended } else { Prompt::Running });
                });
            }
        }
    }

    fn on_prompt(self: &Rc<Self>, prompt: Prompt) {
        self.system.asking.set(false);
        let after = after_prompt(prompt, true);
        if after.quit {
            // Hoardling goes on in the new copy, so this is not the end of anything for the person.
            self.system.rights.set(Rights {
                elevation: Some(Elevation::Restart),
                prompt: Some(prompt),
            });
            self.quit();
        } else {
            self.go_on_without_rights(after.note);
        }
    }

    /// The setting says what is so.
    fn go_on_without_rights(self: &Rc<Self>, note: Option<&str>) {
        let mut settings = self.settings();
        settings.elevated_mode = false;
        self.change_settings(settings);
        if let Some(note) = note {
            self.tell(note);
        }
    }
}
