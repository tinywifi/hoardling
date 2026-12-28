use super::{Command, Here, always};
use crate::palette::Applies;
use crate::screens::commands::Commands;
use crate::settings::Look;
use crate::view::View;
use crate::{Screen, shape};
use hoardling_core::Kind;
use std::rc::Rc;

pub(super) const COMMANDS: &[Command] = &[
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
        id: "filter-kind",
        applies: always,
        run: |view, _| view.start_filter("kind:"),
    },
    Command {
        id: "filter-app",
        applies: always,
        run: |view, _| view.start_filter("app:"),
    },
    Command {
        id: "filter-group",
        applies: always,
        run: |view, _| view.start_filter("in:"),
    },
    Command {
        id: "filter-date",
        applies: always,
        run: |view, _| view.start_filter("since:"),
    },
    Command {
        id: "filter-window",
        applies: always,
        run: |view, _| view.start_filter("window:"),
    },
    Command {
        id: "filter-page",
        applies: always,
        run: |view, _| view.start_filter("page:"),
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
        id: "preview",
        applies: opens_a_preview,
        run: |view, _| {
            if let Some(window) = view.window() {
                shape::run(&window, "preview");
            }
        },
    },
    Command {
        id: "image-zoom",
        applies: |view, here| match &here.clips[..] {
            [row] if row.kind == Kind::Image => in_the_window(view),
            _ => Applies::No,
        },
        run: |view, _| view.zoom(),
    },
    Command {
        id: "show-source",
        applies: |view, here| match here.clips[..] {
            [_] => in_the_window(view),
            _ => Applies::No,
        },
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

pub(super) fn one_clip(_: &View, here: &Here) -> Applies {
    match here.clips[..] {
        [_] => Applies::Yes,
        _ => Applies::No,
    }
}

/// For the list of commands. In the list of clips the window knows this one by itself.
fn opens_a_preview(view: &View, here: &Here) -> Applies {
    match view.settings().look {
        Look::Sheet | Look::Workbench => Applies::No,
        _ => some_clip(view, here),
    }
}

/// For what changes the preview. A hotkey can ask for it while there is none.
fn in_the_window(view: &View) -> Applies {
    if view.is_open() {
        Applies::Yes
    } else {
        Applies::No
    }
}

pub(super) fn some_clip(_: &View, here: &Here) -> Applies {
    if here.clips.is_empty() {
        Applies::No
    } else {
        Applies::Yes
    }
}
