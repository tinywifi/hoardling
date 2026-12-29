//! Removes Hoardling, and its clips and settings only when asked to.

use crate::plan::{Answer, Event, Outcome, Question, Uninstall};

/// TODO(uninstall): Win+V back, the login entry, the files, the entry, the folder itself.
pub fn run(job: &Uninstall, tell: &dyn Fn(Event), ask: &dyn Fn(Question) -> Answer) -> Outcome {
    let _ = (job, tell, ask);
    Outcome::Failed("Not built yet.".into())
}
