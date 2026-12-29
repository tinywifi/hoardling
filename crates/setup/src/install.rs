//! Installs or updates Hoardling for the current user, without administrator rights.
// Only Windows runs this, but its logic is tested everywhere.
#![cfg_attr(not(windows), allow(dead_code))]

use crate::payload::{self, File};
use crate::plan::{Answer, Event, Install, Outcome, Question};
use std::ffi::OsString;
use std::path::Path;
use std::{fs, io, io::Write};

#[cfg(windows)]
#[path = "windows/install_system.rs"]
pub mod system;

pub const PROGRAM: &str = "hoardling.exe";
const UNINSTALLER: &str = "uninstall.exe";
/// The uninstaller of Inno Setup. Only some of its builds have the last one.
pub const INNO: [&str; 3] = ["unins000.exe", "unins000.dat", "unins000.msg"];

/// The share of the work that is done once the files are copied.
const COPIED: f32 = 0.9;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Text(OsString),
    Number(u32),
}

/// What the work needs from Windows, apart from files.
pub trait System {
    fn is_running(&self, folder: &Path) -> bool;
    /// Starts the program and does not wait for its end.
    fn start(&self, program: &Path, command: Option<&str>) -> io::Result<()>;
    /// Writes these values into the uninstall entry and removes all others from it.
    fn write_entry(&self, values: &[(&str, Value)]) -> io::Result<()>;
    fn write_shortcut(&self, program: &Path) -> io::Result<()>;
    /// The local date as `YYYYMMDD`.
    fn today(&self) -> String;
    /// Waits for a tenth of a second.
    fn pause(&self);
}

#[cfg(windows)]
pub fn run(job: &Install, tell: &dyn Fn(Event), ask: &dyn Fn(Question) -> Answer) -> Outcome {
    match system::ThisComputer::find() {
        Ok(system) => install(job, &payload::files(), &system, tell, ask),
        Err(e) => Outcome::Failed(format!("The Start menu could not be found. {e}")),
    }
}

#[cfg(not(windows))]
pub fn run(_: &Install, _: &dyn Fn(Event), _: &dyn Fn(Question) -> Answer) -> Outcome {
    let _ = payload::files;
    Outcome::Failed("Hoardling's setup runs only on Windows.".into())
}

fn install(
    job: &Install,
    files: &[File],
    system: &dyn System,
    tell: &dyn Fn(Event),
    ask: &dyn Fn(Question) -> Answer,
) -> Outcome {
    try_install(job, files, system, tell, ask).unwrap_or_else(Outcome::Failed)
}

fn try_install(
    job: &Install,
    files: &[File],
    system: &dyn System,
    tell: &dyn Fn(Event),
    ask: &dyn Fn(Question) -> Answer,
) -> Result<Outcome, String> {
    let step = |text: &str| tell(Event::Step(text.into()));
    let carries = |name| files.iter().any(|file| file.name == name);
    if !carries(PROGRAM) || !carries(UNINSTALLER) {
        return Err("This setup file is not complete. Download it again.".into());
    }
    // The entry and the shortcut need the whole path.
    let folder = std::path::absolute(&job.folder)
        .map_err(|e| format!("Hoardling cannot be installed into this folder. {e}"))?;
    let folder = folder.as_path();
    let program = folder.join(PROGRAM);

    refuse_portable(folder)?;
    if system.is_running(folder) {
        if ask(Question::CloseHoardling) == Answer::No {
            return Ok(Outcome::Cancelled);
        }
        step("Closing Hoardling");
        close(folder, system)?;
    }

    step("Copying the files");
    copy(folder, files, system, tell)?;

    step("Adding Hoardling to the installed apps");
    system
        .write_entry(&entry(folder, files, system.today()))
        .map_err(|e| {
            format!("Hoardling could not be added to the installed apps. Run Setup again. {e}")
        })?;

    // Nothing after this keeps Hoardling from working, so it is only noted.
    let mut notes = Vec::new();
    // Only now, because until here the entry named this uninstaller.
    for name in INNO {
        let path = folder.join(name);
        if path.exists() && patiently(system, || fs::remove_file(&path)).is_err() {
            let folder = folder.display();
            notes.push(format!(
                "{name} is left over in {folder}. You can delete it."
            ));
        }
    }
    step("Adding Hoardling to the Start menu");
    if let Err(e) = system.write_shortcut(&program) {
        notes.push(format!(
            "Hoardling could not be added to the Start menu. {e}"
        ));
    }
    let mut started = false;
    if job.start {
        step("Starting Hoardling");
        match system.start(&program, None) {
            Ok(()) => started = true,
            Err(e) => notes.push(format!("Hoardling could not be started. {e}")),
        }
    }
    tell(Event::Progress(1.0));
    Ok(Outcome::Done { started, notes })
}

fn refuse_portable(folder: &Path) -> Result<(), String> {
    if folder.join("portable").is_file() {
        return Err(format!(
            "There is a portable copy of Hoardling in {}. \
             Update it with the portable zip, or install into another folder.",
            folder.display()
        ));
    }
    Ok(())
}

/// Closes Hoardling through its own command for this, which keeps the history even if it is to be
/// cleared when quitting. Never ends it by force.
fn close(folder: &Path, system: &dyn System) -> Result<(), String> {
    // If this fails, it still runs, which is found out below.
    let _ = system.start(&folder.join(PROGRAM), Some("quit-for-update"));
    for _ in 0..100 {
        if !system.is_running(folder) {
            return Ok(());
        }
        system.pause();
    }
    Err("Hoardling is still running. Quit it, then run Setup again.".into())
}

/// Writes all files under other names first and then moves them into place, the program last. So
/// if this fails, the old program is whole and the entry still names its version.
fn copy(
    folder: &Path,
    files: &[File],
    system: &dyn System,
    tell: &dyn Fn(Event),
) -> Result<(), String> {
    let is_new = !folder.exists();
    fs::create_dir_all(folder)
        .map_err(|e| format!("The folder {} could not be made. {e}", folder.display()))?;
    let copied = write_new(folder, files, tell).and_then(|()| move_in(folder, files, system));
    if copied.is_err() {
        for file in files {
            let _ = fs::remove_file(folder.join(new_name(file)));
        }
        if is_new {
            // Only removes it if it is empty.
            let _ = fs::remove_dir(folder);
        }
    }
    copied
}

fn new_name(file: &File) -> String {
    format!("{}.new", file.name)
}

fn write_new(folder: &Path, files: &[File], tell: &dyn Fn(Event)) -> Result<(), String> {
    let total: usize = files.iter().map(|file| file.bytes.len()).sum();
    let mut written = 0;
    for file in files {
        let mut write = || {
            let mut new = fs::File::create(folder.join(new_name(file)))?;
            for part in file.bytes.chunks(1 << 20) {
                new.write_all(part)?;
                written += part.len();
                tell(Event::Progress(COPIED * written as f32 / total as f32));
            }
            // Without this, a power cut after the move could leave an empty program.
            new.sync_all()
        };
        write().map_err(|e| format!("{} could not be written. {e}", file.name))?;
    }
    Ok(())
}

fn move_in(folder: &Path, files: &[File], system: &dyn System) -> Result<(), String> {
    let (program, others): (Vec<_>, Vec<_>) = files.iter().partition(|file| file.name == PROGRAM);
    for file in others.into_iter().chain(program) {
        let (new, old) = (folder.join(new_name(file)), folder.join(file.name));
        patiently(system, || fs::rename(&new, &old)).map_err(|e| {
            format!(
                "{} could not be replaced. Another program may be using it. \
                 Close that program, then run Setup again. {e}",
                file.name
            )
        })?;
    }
    Ok(())
}

/// Tries for three seconds, because virus scanners hold on to a program that was just written.
fn patiently(system: &dyn System, attempt: impl Fn() -> io::Result<()>) -> io::Result<()> {
    for _ in 0..30 {
        if attempt().is_ok() {
            return Ok(());
        }
        system.pause();
    }
    attempt()
}

fn entry(folder: &Path, files: &[File], today: String) -> Vec<(&'static str, Value)> {
    let text = |text: &str| Value::Text(text.into());
    let uninstall = |switch: &str| {
        let mut command = OsString::from("\"");
        command.push(folder.join(UNINSTALLER));
        command.push("\"");
        command.push(switch);
        Value::Text(command)
    };
    let bytes: usize = files.iter().map(|file| file.bytes.len()).sum();
    vec![
        ("DisplayName", text("Hoardling")),
        ("DisplayVersion", text(env!("CARGO_PKG_VERSION"))),
        ("Publisher", text("Hoardling contributors")),
        ("InstallLocation", Value::Text(folder.into())),
        ("DisplayIcon", Value::Text(folder.join(PROGRAM).into())),
        ("EstimatedSize", Value::Number(bytes.div_ceil(1024) as u32)),
        ("UninstallString", uninstall("")),
        ("QuietUninstallString", uninstall(" /S")),
        ("NoModify", Value::Number(1)),
        ("NoRepair", Value::Number(1)),
        ("InstallDate", Value::Text(today.into())),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::path::PathBuf;

    const FILES: [File; 4] = [
        File {
            name: PROGRAM,
            bytes: b"new program",
        },
        File {
            name: "LICENSE.txt",
            bytes: b"new licence",
        },
        File {
            name: "THIRD-PARTY-NOTICES.txt",
            bytes: b"new notices",
        },
        File {
            name: UNINSTALLER,
            bytes: b"new uninstaller",
        },
    ];

    /// Writes down what it is told to do.
    #[derive(Default)]
    struct Pretend {
        done: RefCell<Vec<String>>,
        runs: Cell<bool>,
        is_stubborn: bool,
        entry_fails: bool,
        shortcut_fails: bool,
        start_fails: bool,
    }

    impl Pretend {
        fn note(&self, what: impl Into<String>) {
            self.done.borrow_mut().push(what.into());
        }

        fn install(&self, folder: &Path, answer: Answer) -> Outcome {
            self.install_files(folder, answer, &FILES)
        }

        fn install_files(&self, folder: &Path, answer: Answer, files: &[File]) -> Outcome {
            let job = Install {
                folder: folder.into(),
                start: true,
            };
            let tell = |event| {
                if let Event::Step(text) = event {
                    self.note(text);
                }
            };
            let ask = |_| {
                self.note("asked");
                answer
            };
            install(&job, files, self, &tell, &ask)
        }
    }

    fn answer(fails: bool) -> io::Result<()> {
        if fails {
            Err(io::Error::other("No."))
        } else {
            Ok(())
        }
    }

    impl System for Pretend {
        fn is_running(&self, _: &Path) -> bool {
            self.runs.get()
        }

        fn start(&self, program: &Path, command: Option<&str>) -> io::Result<()> {
            assert_eq!(program.file_name().unwrap(), PROGRAM);
            self.note(format!("start {}", command.unwrap_or("the app")));
            if command.is_some() && !self.is_stubborn {
                self.runs.set(false);
            }
            answer(self.start_fails)
        }

        fn write_entry(&self, values: &[(&str, Value)]) -> io::Result<()> {
            self.note(format!("entry with {} values", values.len()));
            answer(self.entry_fails)
        }

        fn write_shortcut(&self, _: &Path) -> io::Result<()> {
            self.note("shortcut");
            answer(self.shortcut_fails)
        }

        fn today(&self) -> String {
            "20261229".into()
        }

        fn pause(&self) {}
    }

    /// A folder with an installed 0.1.x.
    fn old_copy() -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join(PROGRAM), "old program").unwrap();
        fs::write(folder.path().join("LICENSE.txt"), "old licence").unwrap();
        for name in INNO {
            fs::write(folder.path().join(name), "inno").unwrap();
        }
        folder
    }

    fn names(folder: &Path) -> Vec<String> {
        let entries = fs::read_dir(folder).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn read(folder: &Path, name: &str) -> String {
        fs::read_to_string(folder.join(name)).unwrap()
    }

    fn failure(outcome: Outcome) -> String {
        match outcome {
            Outcome::Failed(reason) => reason,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_update_goes_in_this_order() {
        let folder = old_copy();
        let system = Pretend {
            runs: true.into(),
            ..Pretend::default()
        };
        let outcome = system.install(folder.path(), Answer::Yes);
        assert_eq!(
            outcome,
            Outcome::Done {
                started: true,
                notes: vec![]
            }
        );
        assert_eq!(
            *system.done.borrow(),
            [
                "asked",
                "Closing Hoardling",
                "start quit-for-update",
                "Copying the files",
                "Adding Hoardling to the installed apps",
                "entry with 11 values",
                "Adding Hoardling to the Start menu",
                "shortcut",
                "Starting Hoardling",
                "start the app",
            ]
        );
        let mut expected = FILES.map(|file| file.name);
        expected.sort();
        assert_eq!(names(folder.path()), expected);
        for file in FILES {
            assert_eq!(read(folder.path(), file.name).as_bytes(), file.bytes);
        }
    }

    #[test]
    fn a_first_copy_makes_the_folder_and_asks_nothing() {
        let parent = tempfile::tempdir().unwrap();
        let folder = parent.path().join("Programs").join("Hoardling");
        let system = Pretend::default();
        let outcome = system.install(&folder, Answer::No);
        assert_eq!(
            outcome,
            Outcome::Done {
                started: true,
                notes: vec![]
            }
        );
        assert_eq!(system.done.borrow()[0], "Copying the files");
        assert_eq!(read(&folder, PROGRAM), "new program");
    }

    #[test]
    fn progress_only_grows_and_ends_at_the_whole() {
        let folder = tempfile::tempdir().unwrap();
        let job = Install {
            folder: folder.path().into(),
            start: false,
        };
        let shares = RefCell::new(vec![0.0]);
        let tell = |event| {
            if let Event::Progress(share) = event {
                shares.borrow_mut().push(share);
            }
        };
        let outcome = install(&job, &FILES, &Pretend::default(), &tell, &|_| Answer::No);
        assert_eq!(
            outcome,
            Outcome::Done {
                started: false,
                notes: vec![]
            }
        );
        let shares = shares.into_inner();
        assert!(shares.is_sorted(), "{shares:?}");
        assert_eq!(shares.last(), Some(&1.0));
    }

    #[test]
    fn a_portable_copy_is_refused() {
        let folder = old_copy();
        fs::write(folder.path().join("portable"), "").unwrap();
        let system = Pretend {
            runs: true.into(),
            ..Pretend::default()
        };
        let reason = failure(system.install(folder.path(), Answer::Yes));
        assert_eq!(
            reason,
            format!(
                "There is a portable copy of Hoardling in {}. Update it with the portable zip, \
                 or install into another folder.",
                folder.path().display()
            )
        );
        assert!(system.done.borrow().is_empty());
        assert_eq!(read(folder.path(), PROGRAM), "old program");
    }

    #[test]
    fn a_no_changes_nothing() {
        let folder = old_copy();
        let before = names(folder.path());
        let system = Pretend {
            runs: true.into(),
            ..Pretend::default()
        };
        assert_eq!(
            system.install(folder.path(), Answer::No),
            Outcome::Cancelled
        );
        assert_eq!(*system.done.borrow(), ["asked"]);
        assert_eq!(names(folder.path()), before);
        assert_eq!(read(folder.path(), PROGRAM), "old program");
    }

    #[test]
    fn a_program_that_does_not_quit_is_left_alone() {
        let folder = old_copy();
        let system = Pretend {
            runs: true.into(),
            is_stubborn: true,
            ..Pretend::default()
        };
        let reason = failure(system.install(folder.path(), Answer::Yes));
        assert_eq!(
            reason,
            "Hoardling is still running. Quit it, then run Setup again."
        );
        assert_eq!(
            system.done.borrow().last().unwrap(),
            "start quit-for-update"
        );
        assert_eq!(read(folder.path(), PROGRAM), "old program");
    }

    #[test]
    fn a_file_that_cannot_be_replaced_leaves_the_old_program_whole() {
        let folder = old_copy();
        // No file can take the place of a folder with something in it.
        let blocked = folder.path().join("THIRD-PARTY-NOTICES.txt");
        fs::create_dir(&blocked).unwrap();
        fs::write(blocked.join("something"), "").unwrap();
        let before = names(folder.path());
        let system = Pretend::default();
        let reason = failure(system.install(folder.path(), Answer::Yes));
        assert!(
            reason.starts_with("THIRD-PARTY-NOTICES.txt could not be replaced."),
            "{reason}"
        );
        assert_eq!(*system.done.borrow(), ["Copying the files"]);
        assert_eq!(names(folder.path()), before);
        assert_eq!(read(folder.path(), PROGRAM), "old program");
    }

    #[test]
    fn a_file_that_cannot_be_written_leaves_everything_as_it_was() {
        let folder = old_copy();
        fs::create_dir(folder.path().join("uninstall.exe.new")).unwrap();
        let before = names(folder.path());
        let reason = failure(Pretend::default().install(folder.path(), Answer::Yes));
        assert!(
            reason.starts_with("uninstall.exe could not be written."),
            "{reason}"
        );
        assert_eq!(names(folder.path()), before);
        assert_eq!(read(folder.path(), PROGRAM), "old program");
        assert_eq!(read(folder.path(), "LICENSE.txt"), "old licence");
    }

    #[test]
    fn a_setup_without_its_files_installs_nothing() {
        let parent = tempfile::tempdir().unwrap();
        let folder = parent.path().join("Hoardling");
        for files in [&[][..], &FILES[..3], &FILES[1..]] {
            let system = Pretend::default();
            let reason = failure(system.install_files(&folder, Answer::Yes, files));
            assert_eq!(
                reason,
                "This setup file is not complete. Download it again."
            );
            assert!(!folder.exists());
        }
    }

    #[test]
    fn without_an_entry_the_old_uninstaller_stays() {
        let folder = old_copy();
        let system = Pretend {
            entry_fails: true,
            ..Pretend::default()
        };
        let reason = failure(system.install(folder.path(), Answer::Yes));
        assert!(reason.starts_with("Hoardling could not be added to the installed apps."));
        assert!(INNO.iter().all(|name| folder.path().join(name).exists()));
    }

    #[test]
    fn what_is_missing_at_the_end_is_noted() {
        let folder = tempfile::tempdir().unwrap();
        let left = folder.path().join("unins000.dat");
        fs::create_dir(&left).unwrap();
        let system = Pretend {
            shortcut_fails: true,
            start_fails: true,
            ..Pretend::default()
        };
        let expected = vec![
            format!(
                "unins000.dat is left over in {}. You can delete it.",
                folder.path().display()
            ),
            "Hoardling could not be added to the Start menu. No.".into(),
            "Hoardling could not be started. No.".into(),
        ];
        let outcome = system.install(folder.path(), Answer::Yes);
        assert_eq!(
            outcome,
            Outcome::Done {
                started: false,
                notes: expected
            }
        );
    }

    #[test]
    fn the_entry_has_every_value() {
        let folder = PathBuf::from("Programs").join("Hoardling");
        let path = |name: &str| folder.join(name).into_os_string().into_string().unwrap();
        let text = |text: &str| Value::Text(text.into());
        let big = [File {
            name: PROGRAM,
            bytes: &[0; 2049],
        }];
        assert_eq!(
            entry(&folder, &big, "20261229".into()),
            [
                ("DisplayName", text("Hoardling")),
                ("DisplayVersion", text(env!("CARGO_PKG_VERSION"))),
                ("Publisher", text("Hoardling contributors")),
                ("InstallLocation", text(folder.to_str().unwrap())),
                ("DisplayIcon", text(&path(PROGRAM))),
                ("EstimatedSize", Value::Number(3)),
                (
                    "UninstallString",
                    text(&format!("\"{}\"", path("uninstall.exe")))
                ),
                (
                    "QuietUninstallString",
                    text(&format!("\"{}\" /S", path("uninstall.exe")))
                ),
                ("NoModify", Value::Number(1)),
                ("NoRepair", Value::Number(1)),
                ("InstallDate", text("20261229")),
            ]
        );
    }
}
