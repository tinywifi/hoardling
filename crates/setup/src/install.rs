//! Installs or updates Hoardling for the current user, without administrator rights.

use crate::plan::{Answer, Event, Install, Outcome, Question};

/// TODO(install): the files, the Start menu shortcut and the uninstall entry; taking over from
/// Inno Setup; closing a running Hoardling first.
pub fn run(job: &Install, tell: &dyn Fn(Event), ask: &dyn Fn(Question) -> Answer) -> Outcome {
    let _ = (job, tell, ask);
    Outcome::Failed("Not built yet.".into())
}
