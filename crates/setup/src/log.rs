//! The file that `/LOG=` names, for package managers and for people who look for a fault.

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

pub struct Log {
    file: Mutex<File>,
    began: Instant,
}

impl Log {
    pub fn new(path: &Path) -> io::Result<Log> {
        Ok(Log {
            file: Mutex::new(File::create(path)?),
            began: Instant::now(),
        })
    }

    /// With the seconds since the start in front.
    pub fn note(&self, line: &str) {
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        // A full disk must not stop an uninstallation.
        let _ = writeln!(file, "{:8.2}  {line}", self.began.elapsed().as_secs_f32());
    }
}
