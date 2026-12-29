//! What is on this computer: an installed copy, a running Hoardling, the default folder.

use crate::plan::Facts;

/// TODO(install): read the uninstall entries of this setup and of Inno Setup.
pub fn find(version: &str) -> Facts {
    Facts { version: version.into(), ..Facts::default() }
}
