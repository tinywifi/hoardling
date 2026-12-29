#![cfg_attr(windows, windows_subsystem = "windows")]
//! Hoardling's own setup for Windows. The same file installs and, copied into the install folder
//! as `uninstall.exe` without a payload, uninstalls.
// shortcut: the parts are stubs for now, remove this once they are joined.
#![allow(dead_code)]

mod args;
mod facts;
mod install;
mod payload;
mod plan;
mod ui;
mod uninstall;

use plan::{Answer, Event, Facts, Job, Outcome, Question, Work};
use std::process::ExitCode;
use std::sync::Arc;

struct Engine;

impl Work for Engine {
    fn facts(&self) -> Facts {
        facts::find(env!("CARGO_PKG_VERSION"))
    }

    fn run(&self, job: &Job, tell: &dyn Fn(Event), ask: &dyn Fn(Question) -> Answer) -> Outcome {
        match job {
            Job::Install(job) => install::run(job, tell, ask),
            Job::Uninstall(job) => uninstall::run(job, tell, ask),
        }
    }
}

fn main() -> ExitCode {
    // TODO(lead): silent runs, the log file, exit codes that package managers understand.
    let options = match args::parse(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(_) => return ExitCode::from(2),
    };
    let engine = Arc::new(Engine);
    match ui::show(engine.facts(), options.uninstall, engine) {
        Ok(Some(Outcome::Done { .. }) | None) => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}
