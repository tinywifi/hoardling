use super::{Command, Here, always};
use crate::Screen;
use crate::palette::Applies;
use crate::screens::commands::Commands;
use crate::view::View;
use hoardling_core::Kind;
use std::rc::Rc;

pub(super) const COMMANDS: &[Command] = &[
    Command {
        id: "paste",
        applies: one_clip,
        run: |view, here| view.paste(here, false),
    },
    Command {
        id: "paste-plain",
        applies: one_clip,
        run: |view, here| view.paste(here, true),
    },
    Command {
        id: "delete",
        applies: some_clip,
        run: |view, here| view.delete(here),
    },
    Command {
        id: "search",
        applies: always,
        run: |view, _| view.go(Screen::Clips, ""),
    },
    Command {
        id: "commands",
        applies: not_in_the_list,
        run: |view, here| view.go_with(Screen::Commands, Rc::new(Commands::on(here.clone()))),
    },
    Command {
        id: "pause",
        applies: always,
        run: |view, _| view.switch_pause(),
    },
    Command {
        id: "reset-place",
        applies: always,
        run: |view, _| view.reset_place(),
    },
    Command {
        id: "image-zoom",
        applies: one_image,
        run: |view, _| view.zoom(),
    },
    Command {
        id: "show-source",
        applies: one_clip,
        run: |view, here| view.show_source(here),
    },
    Command {
        id: "quit",
        applies: always,
        run: |view, _| view.quit(),
    },
];

/// The key for the list, pressed in the list. A new one would have lost the clip that this one is for.
fn not_in_the_list(view: &View, _: &Here) -> Applies {
    match view.shown() {
        Screen::Commands => Applies::No,
        _ => Applies::Yes,
    }
}

fn one_clip(_: &View, here: &Here) -> Applies {
    match here.clips[..] {
        [_] => Applies::Yes,
        _ => Applies::No,
    }
}

fn one_image(_: &View, here: &Here) -> Applies {
    match &here.clips[..] {
        [row] if row.kind == Kind::Image => Applies::Yes,
        _ => Applies::No,
    }
}

fn some_clip(_: &View, here: &Here) -> Applies {
    if here.clips.is_empty() {
        Applies::No
    } else {
        Applies::Yes
    }
}
