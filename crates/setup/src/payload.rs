//! The files that the setup carries, built in from the folders that `build.rs` was given.

/// One file to install, its name relative to the install folder.
pub struct File {
    pub name: &'static str,
    pub bytes: &'static [u8],
}

/// TODO(lead): the files for the architecture of this computer. Empty when the setup was built
/// without a payload; such a build can only uninstall.
pub fn files() -> Vec<File> {
    Vec::new()
}
