//! The window: welcome, progress, done, error, the question, and the uninstall page.

use crate::plan::{Facts, Job, Outcome, Work};
use std::sync::Arc;

slint::include_modules!();

/// TODO(ui): show the pages, run the job on a thread of its own, show its events and ask its
/// questions. Returns once the window is closed.
pub fn show(facts: Facts, uninstall: bool, work: Arc<dyn Work>) -> Result<Option<Outcome>, slint::PlatformError> {
    let _ = (facts, uninstall, work, |_: Job| ());
    let window = SetupWindow::new()?;
    window.run()?;
    Ok(None)
}
