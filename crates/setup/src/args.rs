//! The command line. Package managers and our own documents still pass the switches of Inno
//! Setup, so those keep working.

use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    pub uninstall: bool,
    /// No window and no questions.
    pub silent: bool,
    /// Another folder than the default one.
    pub folder: Option<PathBuf>,
    /// A file to write what was done into.
    pub log: Option<PathBuf>,
}

/// TODO(packaging): accept /S, /SILENT, /VERYSILENT, /SUPPRESSMSGBOXES, /NORESTART,
/// /FORCECLOSEAPPLICATIONS, /DIR=, /LOG= and /UNINSTALL, without regard to case.
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Options, String> {
    let _ = args.into_iter();
    Ok(Options::default())
}
