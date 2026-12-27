//! Copying into and pasting from the copy buffers.

use super::paste::send_now;
use super::{Command, Here, always};
use crate::clipboard::What;
use crate::screens::commands::answer;
use crate::view::View;
use std::rc::Rc;

pub(super) const COMMANDS: &[Command] = &[
    Command {
        id: "buffer-copy",
        applies: always,
        run: |view, here| with_buffer(view, here, "copy", What::CopyTo),
    },
    Command {
        id: "buffer-paste",
        applies: always,
        run: |view, here| with_buffer(view, here, "paste", What::PasteFrom),
    },
];

/// A key names the buffer. In the command list the person still has to choose one.
fn with_buffer(view: &Rc<View>, here: &Here, does: &str, what: fn(u8) -> What) {
    if view.no_history.get() {
        // The buffers are in the history, and nothing is read from the clipboard while that is closed.
        return view.remark(&view.why_not_recording());
    }
    if let Ok(slot) = here.which.parse() {
        return send_now(view, Vec::new(), what(slot));
    }
    let lang = view.lang();
    let row = |slot: &str| {
        let label = lang.say("paste.buffer", &[("number", slot)]);
        answer(slot, &label, "")
    };
    let rows = ["1", "2", "3"].map(row);
    let hint = lang.say(&format!("paste.buffer-{does}"), &[]);
    view.choose(
        &hint,
        move |_| rows.to_vec(),
        move |view, chosen, _| {
            if let Ok(slot) = chosen.parse() {
                view.go_back();
                send_now(view, Vec::new(), what(slot));
            }
            Ok(())
        },
    );
}
