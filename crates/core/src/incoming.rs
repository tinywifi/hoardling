use crate::Capture;

/// A clip read from another program's history or from a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incoming {
    pub capture: Capture,
    /// Outermost group first, empty at the top level.
    pub group: Vec<String>,
    pub keep: bool,
    pub title: Option<String>,
}

/// A clip, or one format of a clip, that could not be brought over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub what: String,
    pub why: &'static str,
}
