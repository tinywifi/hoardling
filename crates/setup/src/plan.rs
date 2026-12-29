//! What the pages and the work agree on. The pages show [`Event`]s and answer [`Question`]s. The
//! work installs or removes files and never touches the window, so silent runs use the same code.

use std::path::PathBuf;

/// What was found on this computer before anything is done.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    /// The version that this setup installs.
    pub version: String,
    /// A copy that is installed already, by this setup or by the Inno Setup file of 0.1.x.
    pub installed: Option<Installed>,
    /// Where a new copy goes: `%LOCALAPPDATA%\Programs\Hoardling`.
    pub default_folder: PathBuf,
    /// Hoardling runs now.
    pub running: bool,
    /// The uninstaller can delete the clips and settings. Not if they are in a folder that
    /// `HOARDLING_DATA` names, beside a portable copy, or behind a link. The box is not shown then.
    pub clips_deletable: bool,
}

#[derive(Clone, Debug)]
pub struct Installed {
    pub version: String,
    pub folder: PathBuf,
    /// Inno Setup put it there; its `unins000.exe` and `unins000.dat` go when we take over.
    pub by_inno: bool,
}

#[derive(Clone, Debug)]
pub enum Job {
    Install(Install),
    Uninstall(Uninstall),
}

#[derive(Clone, Debug)]
pub struct Install {
    pub folder: PathBuf,
    /// Start Hoardling once the files are in place.
    pub start: bool,
}

#[derive(Clone, Debug)]
pub struct Uninstall {
    /// Delete the clips and settings too. Off unless the person ticks the box.
    pub delete_clips: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A step begins. The text is for people, in plain words.
    Step(String),
    /// The share of the work that is done, from 0.0 to 1.0.
    Progress(f32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Question {
    /// Hoardling runs. Close it and go on?
    CloseHoardling,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// `started` says that Hoardling was started. `notes` are for people, such as a file that
    /// goes only after a restart.
    Done { started: bool, notes: Vec<String> },
    /// The reason, in plain words, ready to show.
    Failed(String),
    /// The person said no to a question.
    Cancelled,
}

/// The work behind the pages. `run` is called on a thread of its own, never on the window's
/// thread. `tell` and `ask` may be called from that thread; `ask` waits for the answer.
pub trait Work: Send + Sync {
    fn facts(&self) -> Facts;
    fn run(&self, job: &Job, tell: &dyn Fn(Event), ask: &dyn Fn(Question) -> Answer) -> Outcome;
}
