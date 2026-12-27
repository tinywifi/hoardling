use super::{Command, Here, always};
use crate::Screen;
use crate::help;
use crate::notice_queue::Cause;
use crate::palette::Applies;
use crate::screens::commands::{answer, fitting};
use crate::screens::scripts::ScriptsPage;
use crate::view::View;
use hoardling_sys::utc_offset_minutes;
use std::rc::Rc;

pub(super) const COMMANDS: &[Command] = &[
    Command {
        id: "run-script",
        // Without a clip the page still shows what there is.
        applies: |_, here| match here.clips.len() {
            0 | 1 => Applies::Yes,
            _ => Applies::Because("paste.only-one"),
        },
        run: |view, here| {
            let clip = here.clips.first().map(|row| row.id);
            view.go_with(Screen::Scripts, Rc::new(ScriptsPage::on(clip)));
        },
    },
    Command {
        id: "script-log",
        applies: always,
        run: messages,
    },
];

/// As many letters as three lines have at least.
const LABEL: usize = 120;

/// What the scripts have said, the newest first. Choosing one leads to the scripts.
fn messages(view: &Rc<View>, _: &Here) {
    let lang = view.lang();
    let said = view.scripts.messages();
    if said.is_empty() {
        return view.tell(Cause::Done, &lang.say("scripts.no-messages", &[]));
    }
    let hint = help::entry("script-log").map_or("", |entry| lang.label(entry));
    let rows = said.iter().enumerate().map(|(at, (when, report))| {
        let (when, all) = (
            lang.moment(*when, utc_offset_minutes(*when)),
            report.sentence(&lang),
        );
        // The label stands beside the list too, but is cut after three lines there.
        let text = match all.chars().count() > LABEL {
            true => format!("{when}\n\n{all}"),
            false => when,
        };
        answer(&at.to_string(), &all, &text)
    });
    let rows: Vec<_> = rows.collect();
    view.choose(
        hint,
        move |typed| fitting(&rows, typed),
        |view, _, _| {
            view.go(Screen::Scripts, "");
            Ok(())
        },
    );
}
