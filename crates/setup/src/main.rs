#![cfg_attr(windows, windows_subsystem = "windows")]
//! Hoardling's own setup for Windows. The same file installs and, copied into the install folder
//! as `uninstall.exe` without a payload, uninstalls.
// shortcut: the parts are stubs for now, remove this once they are joined.
#![allow(dead_code)]

mod alone;
mod args;
mod facts;
mod install;
mod log;
mod payload;
mod plan;
mod ui;
mod uninstall;

use args::Options;
use log::Log;
use plan::{Answer, Event, Facts, Install, Job, Outcome, Question, Uninstall, Work};
use std::env;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

// As Inno Setup has them, as far as it knows them.
const FAILED: u8 = 1;
const BAD_ARGUMENTS: u8 = 2;
const CANCELLED: u8 = 5;

struct Engine {
    /// The one that the command line names.
    folder: Option<PathBuf>,
    log: Option<Log>,
}

impl Engine {
    fn note(&self, line: &str) {
        if let Some(log) = &self.log {
            log.note(line);
        }
    }
}

impl Work for Engine {
    fn facts(&self) -> Facts {
        in_folder(
            facts::find(env!("CARGO_PKG_VERSION")),
            self.folder.as_deref(),
        )
    }

    fn run(&self, job: &Job, tell: &dyn Fn(Event), ask: &dyn Fn(Question) -> Answer) -> Outcome {
        self.note(&format!("{job:?}"));
        let tell = |event| {
            if let Event::Step(step) = &event {
                self.note(step);
            }
            tell(event);
        };
        let ask = |question| {
            let answer = ask(question);
            self.note(&format!("{question:?}: {answer:?}"));
            answer
        };
        let outcome = match job {
            Job::Install(job) => match payload::check() {
                Ok(()) => install::run(job, &tell, &ask),
                Err(why) => Outcome::Failed(why),
            },
            Job::Uninstall(job) => uninstall::run(job, &tell, &ask),
        };
        self.note(&format!("{outcome:?}"));
        outcome
    }
}

fn main() -> ExitCode {
    only_system_libraries();
    // The copy that removes the uninstaller starts while that one is still open, so this has to
    // come before `is_alone`.
    if uninstall::finish_if_asked() {
        return ExitCode::SUCCESS;
    }
    let args = env::args_os().skip(1).map(|arg| arg.into_string());
    let options = args.collect::<Result<Vec<_>, _>>();
    let options = options.map_err(|arg| format!("{} is not Unicode.", arg.display()));
    let options = match options.and_then(args::parse) {
        Ok(options) => options,
        Err(why) => return end(BAD_ARGUMENTS, &why),
    };
    let engine = Engine {
        folder: options.folder.as_ref().map(|folder| {
            // The entries in Windows need the whole path.
            std::path::absolute(folder).unwrap_or_else(|_| folder.clone())
        }),
        log: options.log.as_deref().and_then(|path| {
            let log = Log::new(path);
            // A missing log is no reason to leave somebody without the program.
            log.inspect_err(|e| eprintln!("There is no log in {}: {e}", path.display()))
                .ok()
        }),
    };
    engine.note(&format!(
        "Hoardling setup {}, {options:?}",
        env!("CARGO_PKG_VERSION")
    ));
    if !alone::is_alone() {
        let why = "Another setup of Hoardling is open. Close it first.";
        engine.note(why);
        return end(if options.silent { FAILED } else { CANCELLED }, why);
    }
    uninstall::remove_old_copies();
    let engine = Arc::new(engine);
    match work(options, engine.clone()) {
        Ok(Outcome::Done { .. }) => ExitCode::SUCCESS,
        Ok(Outcome::Failed(why)) => end(FAILED, &why),
        Ok(Outcome::Cancelled) => ExitCode::from(CANCELLED),
        Err(why) => {
            engine.note(&why);
            end(FAILED, &why)
        }
    }
}

fn work(options: Options, work: Arc<dyn Work>) -> Result<Outcome, String> {
    let uninstall = options.uninstall || !payload::is_there();
    if options.silent {
        return Ok(silently(&*work, uninstall));
    }
    let shown = ui::show(work.facts(), uninstall, work).map_err(|e| e.to_string())?;
    // Without an outcome the window was closed before anything was done.
    Ok(shown.unwrap_or(Outcome::Cancelled))
}

/// Closes a running Hoardling without asking, and never deletes clips.
fn silently(work: &dyn Work, uninstall: bool) -> Outcome {
    let job = if uninstall {
        Job::Uninstall(Uninstall {
            delete_clips: false,
        })
    } else {
        let facts = work.facts();
        let folder = match facts.installed {
            Some(copy) => copy.folder,
            None => facts.default_folder,
        };
        Job::Install(Install {
            folder,
            start: false,
        })
    };
    work.run(&job, &|_| {}, &|_| Answer::Yes)
}

/// The folder of the command line counts more than the one of an installed copy.
fn in_folder(mut facts: Facts, folder: Option<&std::path::Path>) -> Facts {
    if let Some(folder) = folder {
        facts.installed = facts.installed.filter(|copy| copy.folder == folder);
        facts.default_folder = folder.into();
    }
    facts
}

fn end(code: u8, why: &str) -> ExitCode {
    // Whoever started it from a program can read this. There is no console.
    eprintln!("{why}");
    ExitCode::from(code)
}

/// A setup file lies among the downloads, where a library of anybody can lie beside it.
fn only_system_libraries() {
    #[cfg(windows)]
    // SAFETY: takes no pointers. It fails on no Windows that this program starts on.
    unsafe {
        use windows::Win32::System::LibraryLoader::{
            LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
        };
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plan::Installed;
    use std::sync::Mutex;

    struct Watched(Facts, Mutex<String>);

    impl Work for Watched {
        fn facts(&self) -> Facts {
            self.0.clone()
        }

        fn run(&self, job: &Job, _: &dyn Fn(Event), ask: &dyn Fn(Question) -> Answer) -> Outcome {
            let answer = ask(Question::CloseHoardling);
            *self.1.lock().unwrap() += &format!("{job:?} {answer:?}");
            Outcome::Cancelled
        }
    }

    fn facts(installed: Option<&str>) -> Facts {
        Facts {
            default_folder: "usual".into(),
            installed: installed.map(|folder| Installed {
                version: "0.1.1".into(),
                folder: folder.into(),
                by_inno: true,
            }),
            ..Facts::default()
        }
    }

    fn done_silently(facts: Facts, uninstall: bool) -> String {
        let work = Watched(facts, Mutex::default());
        assert_eq!(silently(&work, uninstall), Outcome::Cancelled);
        work.1.into_inner().unwrap()
    }

    #[test]
    fn a_silent_run_updates_the_copy_that_is_there_and_starts_nothing() {
        let new = done_silently(facts(None), false);
        assert_eq!(
            new,
            r#"Install(Install { folder: "usual", start: false }) Yes"#
        );
        let update = done_silently(facts(Some("mine")), false);
        assert_eq!(
            update,
            r#"Install(Install { folder: "mine", start: false }) Yes"#
        );
    }

    #[test]
    fn a_silent_uninstall_keeps_the_clips() {
        let done = done_silently(facts(Some("mine")), true);
        assert_eq!(done, "Uninstall(Uninstall { delete_clips: false }) Yes");
    }

    #[test]
    fn the_folder_of_the_command_line_counts_more() {
        let other = std::path::Path::new("other");
        let named = in_folder(facts(Some("mine")), Some(other));
        assert!(named.installed.is_none());
        assert_eq!(named.default_folder, other);
        let same = in_folder(facts(Some("other")), Some(other));
        assert!(same.installed.is_some());
        assert!(in_folder(facts(Some("mine")), None).installed.is_some());
    }

    #[test]
    fn the_log_has_every_step_and_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("setup.log");
        let engine = Engine {
            folder: None,
            log: Some(Log::new(&path).unwrap()),
        };
        let job = Job::Install(Install {
            folder: "x".into(),
            start: false,
        });
        let outcome = engine.run(&job, &|_| {}, &|_| Answer::No);
        let log = std::fs::read_to_string(&path).unwrap();
        assert!(log.contains("Install(Install"), "{log}");
        assert!(log.contains(&format!("{outcome:?}")), "{log}");
    }
}
