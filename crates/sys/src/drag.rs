//! Clips that are dragged out of our window, and what is dropped on it.

use hoardling_core::{App, Format};
use std::rc::Rc;

/// One drag, with all that it can give. The formats have the names that `Clipboard::write` takes.
pub struct Load {
    /// What a program gets that the clip is dropped on.
    pub formats: Vec<Format>,
    /// What it gets while Shift, Control or, on a Mac, Command is held: the paths, or the text alone.
    /// Never empty, and never with files in it.
    pub instead: Vec<Format>,
    /// The name of the file that a text becomes in a folder of Explorer, without an ending. Finder makes
    /// such files by itself.
    pub file_name: Option<String>,
    /// What hangs at the pointer.
    pub picture: Option<Picture>,
}

pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// Four bytes for each pixel, not premultiplied.
    pub rgba: Vec<u8>,
    /// Where in it the pointer is.
    pub pointer: (i32, i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// A program has taken it, and whether `Load::instead` was there to take when it was let go. On a
    /// Mac, Chrome looks only when the pointer comes over it, so if a key changes after that, this is
    /// not what it got. Finder, and with it the desktop, looks once in a drag. There a later key
    /// changes nothing, and this says so.
    Taken { instead: bool },
    /// It was let go over our own window.
    Here,
    /// Esc, or nobody there wanted it.
    Nowhere,
}

/// Something that another program lets go of over our window. The other program keeps its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dropped {
    /// As a copy of the same thing would give them. Never empty.
    pub formats: Vec<Format>,
    /// Marked private by its program, as a copy can be.
    pub private: bool,
    pub from: Option<App>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Over {
    /// Something that we would take is over the window.
    Comes,
    /// It has left, or was let go of.
    Gone,
    Dropped(Dropped),
    /// It was let go of, but it could not be read, or it is larger than we take.
    Failed,
}

/// Hears of all that is dragged over our window, but for our own clips. Runs on the UI thread.
pub type OnOver = Rc<dyn Fn(Over)>;
