//! The commands that work, whoever asks for them: a key, the command list, a click, a hotkey or the
//! command line.

pub(crate) mod text;
mod window;

use crate::palette::Applies;
use crate::view::View;
use hoardling_core::Row;
use std::rc::Rc;

/// What a command works on. Taken when it is asked for, so that a new copy does not change it.
#[derive(Clone, Default)]
pub struct Here {
    /// The marked clips from the top, without their text. None outside the list of clips.
    pub clips: Vec<Row>,
}

#[derive(Clone, Copy)]
pub struct Command {
    /// An id of help.rs, without what follows a colon.
    pub id: &'static str,
    /// The sentence of `Because` can be a key of the language files.
    pub applies: fn(&View, &Here) -> Applies,
    pub run: fn(&Rc<View>, &Here),
}

/// One line for each area.
pub const LISTS: &[&[Command]] = &[window::COMMANDS, text::COMMANDS];

pub fn find(id: &str) -> Option<&'static Command> {
    LISTS.iter().copied().flatten().find(|c| c.id == id)
}

fn always(_: &View, _: &Here) -> Applies {
    Applies::Yes
}
