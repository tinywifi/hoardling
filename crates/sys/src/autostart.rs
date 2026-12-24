use crate::Error;

/// What the login entry of this user says about this program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    Missing,
    /// Starts this program, hidden.
    Current,
    /// Starts another program or another copy, or not hidden.
    Other,
    /// There is an entry, but it was switched off in the Windows settings or in
    /// Task Manager. `set_autostart` does not switch it on again.
    SwitchedOff,
}

/// Reads the entry that `Platform::set_autostart` writes, and changes nothing.
#[cfg(any(windows, target_os = "macos"))]
pub fn current() -> Result<Entry, Error> {
    #[cfg(target_os = "macos")]
    use crate::macos::autostart::current;
    #[cfg(windows)]
    use crate::windows::autostart::current;
    current()
}

// Development builds are not started at login.
#[cfg(not(any(windows, target_os = "macos")))]
pub fn current() -> Result<Entry, Error> {
    Ok(Entry::Missing)
}
