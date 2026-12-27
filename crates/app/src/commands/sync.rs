use super::{Command, Here, always};
use crate::Screen;
use crate::palette::Applies;
use crate::peers::PeerId;
use crate::screens::sync::{Sync, send_to_one};
use crate::sync_run::State;
use crate::view::View;
use std::rc::Rc;

pub(super) const COMMANDS: &[Command] = &[
    Command {
        id: "pair",
        applies: always,
        run: |view, _| view.go_with(Screen::Sync, Rc::new(Sync::pairing())),
    },
    Command {
        id: "unpair",
        applies: |view, _| while_on(view),
        run: |view, _| view.go(Screen::Sync, ""),
    },
    Command {
        id: "send-to",
        applies: |view, here| match here.clips[..] {
            [] => Applies::No,
            _ => while_on(view),
        },
        run: send,
    },
];

/// If it is on and does not work, the screen says why.
fn while_on(view: &View) -> Applies {
    match view.sync.state() {
        State::Off => Applies::Because("note.sync-off"),
        State::Elevated => Applies::Because("note.admin-sync"),
        State::Starting | State::Runs | State::Broken => Applies::Yes,
    }
}

/// To the computer that stands behind the colon, or to one that the person picks.
fn send(view: &Rc<View>, here: &Here) {
    let to = PeerId::parse(&here.which).filter(|_| view.sync.state() == State::Runs);
    match to {
        Some(to) => send_to_one(view, here.clips.clone(), to),
        None => view.go_with(Screen::Sync, Rc::new(Sync::with(here.clips.clone()))),
    }
}
