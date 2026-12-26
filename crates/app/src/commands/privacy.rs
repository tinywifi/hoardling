//! What keeps a copy out of the history or takes it from there again.

use super::{Command, Here};
use crate::palette::Applies;
use crate::view::{Call, View};
use crate::worker::Job;
use hoardling_core::{ClipId, Error, Store};
use std::rc::Rc;

pub(super) const COMMANDS: &[Command] = &[
    Command {
        id: "wipe-after-paste",
        applies: some_clip,
        run: |view, here| wipe_after_paste(view, here),
    },
    Command {
        id: "skip-next",
        applies: while_recording,
        run: |view, _| view.skip_next(),
    },
];

fn while_recording(view: &View, _: &Here) -> Applies {
    if view.is_paused() {
        Applies::Because("privacy.skip-paused")
    } else {
        Applies::Yes
    }
}

fn some_clip(_: &View, here: &Here) -> Applies {
    if here.clips.is_empty() {
        Applies::No
    } else {
        Applies::Yes
    }
}

fn wipe_after_paste(view: &Rc<View>, here: &Here) {
    let ids: Vec<ClipId> = here.clips.iter().map(|row| row.id).collect();
    view.send(Job::With(Box::new(move |store| -> Call {
        let marked = switch_mark(store, &ids);
        Box::new(move |view| {
            let lang = view.lang();
            view.tell(&match marked {
                Ok((_, 0)) => lang.say("privacy.gone", &[]),
                Ok((true, clips)) => lang.count("privacy.wipe-on", clips, &[]),
                Ok((false, clips)) => lang.count("privacy.wipe-off", clips, &[]),
                Err(e) => lang.say("privacy.failed", &[("why", &e.to_string())]),
            });
        })
    })));
}

/// Takes the mark off when all of them have it. Gives whether they have it now, and how many of them
/// are still there.
fn switch_mark(store: &mut Store, ids: &[ClipId]) -> Result<(bool, u64), Error> {
    let mut marks = Vec::new();
    for id in ids {
        marks.extend(store.details(*id)?.map(|clip| clip.wipe_after_paste));
    }
    let on = marks.contains(&false);
    store.set_wipe_after_paste(ids, on)?;
    Ok((on, marks.len() as u64))
}
