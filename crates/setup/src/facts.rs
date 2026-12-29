//! What is on this computer: an installed copy, a running Hoardling, the default folder.

use crate::plan::Facts;

/// Under the current user. Inno Setup named it so, and winget and installed copies of 0.1.x point
/// at it.
pub const ENTRY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{CBC0E224-E587-409B-9F73-76330F875D70}_is1";

/// TODO(install): read the uninstall entries of this setup and of Inno Setup.
pub fn find(version: &str) -> Facts {
    Facts { version: version.into(), ..Facts::default() }
}
