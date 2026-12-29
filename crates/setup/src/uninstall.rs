//! Removes Hoardling, and its clips and settings only when asked to. The rules are the ones that
//! the Inno Setup file of 0.1.x had.

use crate::facts::ENTRY;
use crate::install::{INNO, PROGRAM};
use crate::plan::{Answer, Event, Outcome, Question, Uninstall};
use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use std::{env, fs, thread};

#[cfg(windows)]
#[path = "windows/uninstall.rs"]
mod system;

const UNINSTALLER: &str = "uninstall.exe";
const TEXTS: [&str; 2] = ["LICENSE.txt", "THIRD-PARTY-NOTICES.txt"];
const LOGIN_VALUE: &str = "Hoardling";
/// The first argument of the copy that removes the uninstaller itself.
const FINISH: &str = "finish_uninstall";
/// What the name of that copy begins with. The number of a process and `.exe` follow.
const COPY: &str = "Hoardling-uninstall-";

const REPARSE_POINT: u32 = 0x400;
const DIRECTORY: u32 = 0x10;

pub fn run(job: &Uninstall, tell: &dyn Fn(Event), ask: &dyn Fn(Question) -> Answer) -> Outcome {
    match Place::here() {
        Some(place) => remove(&place, job.delete_clips, tell, ask),
        None => Outcome::Failed("Hoardling is not installed for this account.".into()),
    }
}

/// Whether the window may offer to delete the clips and settings.
pub fn clips_deletable() -> bool {
    Place::here().is_some_and(|place| place.clips_deletable())
}

/// Has to come first in `main`, before the command line is read and any window is made. If it
/// says true, this was the copy that [`system::finish_later`] started, and its work is done.
pub fn finish_if_asked() -> bool {
    let mut args = env::args_os().skip(1);
    match (args.next(), args.next()) {
        (Some(first), Some(folder)) if first == FINISH => {
            finish(Path::new(&folder), io::stdin());
            true
        }
        _ => false,
    }
}

/// Removes the copies that earlier uninstallers left in the temporary folder. Has to come after
/// `is_alone`: then no other uninstaller is about to start its copy. Windows keeps one that runs.
pub fn remove_old_copies() {
    remove_copies_in(&env::temp_dir());
}

fn remove_copies_in(temp: &Path) {
    for entry in fs::read_dir(temp).into_iter().flatten().flatten() {
        if entry.file_name().to_str().is_some_and(is_copy) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn is_copy(name: &str) -> bool {
    let number = name
        .strip_prefix(COPY)
        .and_then(|name| name.strip_suffix(".exe"));
    number.is_some_and(|number| number.parse::<u32>().is_ok())
}

/// Where everything is. The tests have folders and keys of their own.
struct Place {
    folder: PathBuf,
    /// `HOARDLING_DATA`
    data: Option<OsString>,
    /// `%APPDATA%`, which is also what Hoardling itself goes by.
    app_data: Option<PathBuf>,
    /// `%USERPROFILE%`
    home: Option<PathBuf>,
    /// The Start menu's folder with programs.
    menu: Option<PathBuf>,
    /// The uninstall entry, a key of the current user as the next one.
    entry: String,
    /// The key that holds `Run`.
    keys: String,
}

impl Place {
    fn here() -> Option<Self> {
        let own = env::current_exe().ok()?;
        let folder = own_folder(&own).or_else(|| installed_at(ENTRY))?;
        let var = |name| {
            let path = env::var_os(name).map(PathBuf::from);
            path.filter(|path| path.is_absolute())
        };
        Some(Self {
            folder,
            data: env::var_os("HOARDLING_DATA"),
            app_data: var("APPDATA"),
            home: var("USERPROFILE"),
            menu: system::menu_folder(),
            entry: ENTRY.into(),
            keys: r"Software\Microsoft\Windows\CurrentVersion".into(),
        })
    }

    fn usual_clips(&self) -> Option<PathBuf> {
        Some(self.app_data.as_ref()?.join("Hoardling"))
    }

    /// Follows `data_dir` in crates/app/src/settings.rs. Nothing for a plain folder in the usual
    /// place, the only one that may be deleted.
    fn clips_elsewhere(&self) -> Option<PathBuf> {
        if let Some(data) = self.data.as_ref().filter(|data| !data.is_empty()) {
            return Some(data.into());
        }
        if self.folder.join("portable").is_file() {
            return Some(self.folder.join("data"));
        }
        // Deleting a link to another folder would leave the clips in that folder.
        let usual = self.usual_clips()?;
        let about = fs::symlink_metadata(&usual).ok()?;
        is_link(system::attributes(&about)).then_some(usual)
    }

    fn clips_deletable(&self) -> bool {
        self.usual_clips().is_some() && self.clips_elsewhere().is_none()
    }

    /// What to tell the person about files that are still there.
    fn delete_clips(&self) -> Vec<String> {
        let mut notes = Vec::new();
        // Clips that were edited in another program and hold changes that Hoardling did not take
        // over, and pictures that were pasted as a path. The folder is `folder` in
        // crates/app/src/external.rs.
        let editing = self.home.as_ref().map(|home| home.join(".hoardling"));
        if let Some(editing) = editing.filter(|folder| folder.is_dir())
            && delete_all(&editing).something
        {
            notes.push(format!(
                "Some files that other programs got from Hoardling could not be deleted. They are \
                 still in {}. Another program may be using them.",
                editing.display()
            ));
        }
        let Some(usual) = self.usual_clips() else {
            notes.push("Your clips and settings were not found, so they were not deleted.".into());
            return notes;
        };
        if usual.is_dir() {
            let left = delete_all(&usual);
            if left.something {
                notes.push(format!(
                    "Some of your clips or settings could not be deleted. They are still in {}. \
                     Another program may be using them.",
                    usual.display()
                ));
            }
            if left.linked {
                notes.push(
                    "Something in your clips folder was a link to another place. The files it \
                     pointed to are still there. Delete them yourself if you want them gone."
                        .into(),
                );
            }
        }
        notes
    }
}

fn remove(
    place: &Place,
    delete_clips: bool,
    tell: &dyn Fn(Event),
    ask: &dyn Fn(Question) -> Answer,
) -> Outcome {
    let step = |text: &str, done: f32| {
        tell(Event::Step(text.into()));
        tell(Event::Progress(done));
    };
    let program = place.folder.join(PROGRAM);
    if is_running(&program) {
        if ask(Question::CloseHoardling) == Answer::No {
            return Outcome::Cancelled;
        }
        step("Closing Hoardling", 0.0);
        // This command keeps the history even if it is to be cleared when quitting. Hoardling is
        // never ended by force.
        give_command(&program, "quit-for-update");
        if is_running(&program) {
            return Outcome::Failed(
                "Hoardling is still running. Quit it, then uninstall it again.".into(),
            );
        }
    }

    // If Hoardling took Win+V from Windows, only Hoardling knows how to hand it back.
    step("Giving Win+V back to Windows", 0.2);
    give_command(&program, "give-back-win-v");

    step("Removing the program", 0.4);
    let elsewhere = place.clips_elsewhere();
    let mut notes = Vec::new();
    // The entry in the settings stays if this fails, so that the person can try again.
    if !delete_patiently(&program) {
        return Outcome::Failed(in_use(&program));
    }
    for name in other_files() {
        let file = place.folder.join(name);
        if delete_file(&file).is_err() {
            notes.push(in_use(&file));
        }
    }
    // Another copy that was installed later has taken over the entry and the shortcut.
    if !installed_at(&place.entry).is_some_and(|folder| folder.join(PROGRAM).is_file()) {
        if let Some(menu) = &place.menu {
            let shortcut = menu.join("Hoardling.lnk");
            if delete_file(&shortcut).is_err() {
                notes.push(in_use(&shortcut));
            }
        }
        if !system::delete_key(&place.entry) {
            notes.push("Windows may still list Hoardling under its installed apps.".into());
        }
    }
    remove_login_entry(&place.keys, &program);

    if let Some(folder) = elsewhere {
        notes.push(format!(
            "Your clips and settings are in {} and stay there.",
            folder.display()
        ));
    } else if delete_clips {
        step("Deleting your clips and settings", 0.7);
        notes.extend(place.delete_clips());
    }

    // Windows does not delete a program that runs, and this one is `uninstall.exe`.
    if !is_folder_done(&place.folder) && system::finish_later(&place.folder).is_err() {
        notes.push(format!(
            "The uninstaller could not remove itself. Once it is closed, you can delete {}.",
            place.folder.join(UNINSTALLER).display()
        ));
    }
    tell(Event::Progress(1.0));
    Outcome::Done {
        started: false,
        notes,
    }
}

/// The folder of this program, if it is the uninstaller of a copy. A setup that was told to
/// uninstall is somewhere else, and so is an uninstaller that somebody copied to the desktop.
fn own_folder(own: &Path) -> Option<PathBuf> {
    let is_uninstaller = own.file_name()?.eq_ignore_ascii_case(UNINSTALLER);
    let folder = own.parent()?;
    (is_uninstaller && folder.join(PROGRAM).is_file()).then(|| folder.into())
}

/// The folder that the uninstall entry names.
fn installed_at(entry: &str) -> Option<PathBuf> {
    let folder = system::text(entry, "InstallLocation").map(PathBuf::from);
    folder.filter(|path| path.is_absolute())
}

/// What else a setup put into the folder: this one, Inno Setup, or an update that was cut off.
fn other_files() -> impl Iterator<Item = String> {
    let new = [PROGRAM, UNINSTALLER].into_iter().chain(TEXTS);
    let new = new.map(|name| format!("{name}.new"));
    TEXTS.into_iter().chain(INNO).map(String::from).chain(new)
}

/// Windows never opens a running program for writing.
fn is_running(program: &Path) -> bool {
    let opened = fs::File::options().read(true).write(true).open(program);
    opened.is_err_and(|e| e.kind() != io::ErrorKind::NotFound)
}

/// Runs one of Hoardling's commands and gives it ten seconds. A program that does not know the
/// command ends at once with an error, which is fine here.
fn give_command(program: &Path, command: &str) {
    let _ = Command::new(program)
        .arg(command)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    for _ in 0..100 {
        if !is_running(program) {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// Tries for five seconds, because a scanner may still look at a program that just ended.
fn delete_patiently(file: &Path) -> bool {
    for _ in 0..50 {
        if delete_file(file).is_ok() {
            return true;
        }
        thread::sleep(Duration::from_millis(100));
    }
    false
}

/// Also fine when it was not there.
fn delete_file(file: &Path) -> io::Result<()> {
    match fs::remove_file(file) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn in_use(file: &Path) -> String {
    let file = file.display();
    format!("{file} could not be deleted. Another program may be using it.")
}

/// A portable copy uses the same name for its entry, and that one stays.
fn remove_login_entry(keys: &str, program: &Path) {
    let run = format!(r"{keys}\Run");
    if system::text(&run, LOGIN_VALUE).is_some_and(|command| starts(&command, program)) {
        system::delete_value(&run, LOGIN_VALUE);
        // Where Task Manager remembers that the entry was switched off.
        let approved = format!(r"{keys}\Explorer\StartupApproved\Run");
        system::delete_value(&approved, LOGIN_VALUE);
    }
}

fn starts(command: &str, program: &Path) -> bool {
    let quoted = format!("\"{}\"", program.display()).to_lowercase();
    command.to_lowercase().starts_with(&quoted)
}

/// Links to files and folders, junctions, and places where a drive is mounted.
fn is_link(attributes: u32) -> bool {
    attributes & REPARSE_POINT != 0
}

/// Only what is really in there may be deleted, never what a link points to.
fn may_look_inside(attributes: u32) -> bool {
    attributes & DIRECTORY != 0 && !is_link(attributes)
}

#[derive(Debug, Default, PartialEq)]
struct Left {
    /// Something could not be deleted.
    something: bool,
    /// There was a link, and what it pointed to is still there.
    linked: bool,
}

/// Goes on when something cannot be deleted, so that as little as possible stays.
fn delete_all(path: &Path) -> Left {
    let mut left = Left::default();
    delete_into(path, &mut left);
    left
}

fn delete_into(path: &Path, left: &mut Left) {
    let attributes = match fs::symlink_metadata(path) {
        Ok(about) => system::attributes(&about),
        Err(e) => {
            left.something |= e.kind() != io::ErrorKind::NotFound;
            return;
        }
    };
    left.linked |= is_link(attributes);
    if may_look_inside(attributes) {
        // What cannot be listed is still there when the folder is to go, and that fails then.
        for entry in fs::read_dir(path).into_iter().flatten().flatten() {
            delete_into(&entry.path(), left);
        }
    }
    let gone = if attributes & DIRECTORY != 0 {
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    };
    left.something |= gone.is_err_and(|e| e.kind() != io::ErrorKind::NotFound);
}

/// Deletes the uninstaller and then the folder, which stays if a person put something into it.
fn is_folder_done(folder: &Path) -> bool {
    use io::ErrorKind::{DirectoryNotEmpty, NotFound};
    delete_file(&folder.join(UNINSTALLER)).is_ok()
        && fs::remove_dir(folder).map_or_else(
            |e| matches!(e.kind(), DirectoryNotEmpty | NotFound),
            |()| true,
        )
}

/// The work of the copy. `first` ends together with the uninstaller that started it.
fn finish(folder: &Path, mut first: impl Read) {
    let _ = io::copy(&mut first, &mut io::sink());
    for _ in 0..100 {
        // Somebody installed it again while the window of the uninstaller was still open.
        if folder.join(PROGRAM).exists() || is_folder_done(folder) {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// Stands in for Windows, so that the rest can be tested everywhere.
#[cfg(not(windows))]
mod system {
    use std::fs::Metadata;
    use std::io;
    use std::path::{Path, PathBuf};

    pub fn attributes(about: &Metadata) -> u32 {
        let link = if about.is_symlink() {
            super::REPARSE_POINT
        } else {
            0
        };
        let folder = if about.is_dir() { super::DIRECTORY } else { 0 };
        link | folder
    }

    pub fn text(_key: &str, _name: &str) -> Option<String> {
        None
    }

    pub fn delete_value(_key: &str, _name: &str) {}

    pub fn delete_key(_key: &str) -> bool {
        true
    }

    pub fn menu_folder() -> Option<PathBuf> {
        None
    }

    pub fn finish_later(_folder: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::process::Child;
    use std::sync::atomic::{AtomicU32, Ordering};

    const STAYS_OPEN: &str = "HOARDLING_SETUP_TEST_STAYS_OPEN";

    /// An installed copy in a folder of its own, with clips and everything around it.
    pub(super) struct Stage {
        pub(super) root: PathBuf,
        pub(super) place: Place,
    }

    impl Stage {
        pub(super) fn new() -> Self {
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let count = COUNT.fetch_add(1, Ordering::Relaxed);
            let name = format!("hoardling-setup-test-{}-{count}", std::process::id());
            let root = env::temp_dir().join(&name);
            let place = Self::place(&root, &name);
            write(&place.folder.join(PROGRAM), "not a real program");
            write(&place.folder.join(UNINSTALLER), "not a real program");
            for file in other_files() {
                write(&place.folder.join(file), "text");
            }
            write(&root.join("menu/Hoardling.lnk"), "shortcut");
            write(&root.join("menu/Other.lnk"), "shortcut of another program");
            write(&root.join("roaming/Hoardling/hoardling.db"), "clips");
            write(
                &root.join("roaming/Hoardling/backups/old.db"),
                "older clips",
            );
            write(&root.join("roaming/Other/file.txt"), "of another program");
            write(
                &root.join("home/.hoardling/editing/one/clip.txt"),
                "changed",
            );
            write(&root.join("home/file.txt"), "of the person");
            Self { root, place }
        }

        pub(super) fn place(root: &Path, name: &str) -> Place {
            Place {
                folder: root.join("Programs/Hoardling"),
                data: None,
                app_data: Some(root.join("roaming")),
                home: Some(root.join("home")),
                menu: Some(root.join("menu")),
                entry: format!(r"Software\Hoardling setup tests\{name}\Uninstall\Hoardling"),
                keys: format!(r"Software\Hoardling setup tests\{name}"),
            }
        }

        pub(super) fn remove(&self, delete_clips: bool) -> Outcome {
            remove(&self.place, delete_clips, &|_| (), &|_| {
                panic!("nothing runs, so there is nothing to ask")
            })
        }

        pub(super) fn has(&self, path: &str) -> bool {
            self.root.join(path).exists()
        }

        /// The test program itself as `hoardling.exe`. It runs until its input is closed, and
        /// ends at once when it gets one of Hoardling's commands, which are no tests.
        fn start_program(&self) -> Child {
            let program = self.place.folder.join(PROGRAM);
            fs::copy(env::current_exe().unwrap(), &program).unwrap();
            let mut command = Command::new(&program);
            command
                .args(["--exact", "uninstall::tests::stays_open"])
                .env(STAYS_OPEN, "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::null());
            // On Linux another test that starts a program just now can still hold the new file.
            for _ in 0..100 {
                if let Ok(child) = command.spawn() {
                    return child;
                }
                thread::sleep(Duration::from_millis(50));
            }
            panic!("{} does not start", program.display());
        }
    }

    impl Drop for Stage {
        fn drop(&mut self) {
            system::delete_key(&self.place.keys);
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    pub(super) fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn done(notes: &[String]) -> Outcome {
        Outcome::Done {
            started: false,
            notes: notes.to_vec(),
        }
    }

    /// A junction on Windows, which needs no special rights there.
    fn link(at: &Path, to: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, at).unwrap();
        #[cfg(windows)]
        {
            let mut command = Command::new("cmd");
            // `mklink` takes a slash in a path for the start of a switch.
            let [at, to] = [at, to].map(|path| path.components().collect::<PathBuf>());
            command.args(["/C", "mklink", "/J"]).arg(at).arg(to);
            assert!(command.stdout(Stdio::null()).status().unwrap().success());
        }
    }

    /// Not a test: what `start_program` runs.
    #[test]
    fn stays_open() {
        if env::var_os(STAYS_OPEN).is_some() {
            let _ = io::copy(&mut io::stdin(), &mut io::sink());
        }
    }

    #[test]
    fn the_program_goes_and_the_clips_stay() {
        let stage = Stage::new();
        assert_eq!(stage.remove(false), done(&[]));
        assert!(!stage.has("Programs/Hoardling"));
        assert!(stage.has("Programs"));
        assert!(!stage.has("menu/Hoardling.lnk"));
        assert!(stage.has("menu/Other.lnk"));
        assert!(stage.has("roaming/Hoardling/hoardling.db"));
        assert!(stage.has("home/.hoardling/editing/one/clip.txt"));
    }

    #[test]
    fn the_clips_go_when_asked_to() {
        let stage = Stage::new();
        assert!(stage.place.clips_deletable());
        assert_eq!(stage.remove(true), done(&[]));
        assert!(!stage.has("roaming/Hoardling"));
        assert!(!stage.has("home/.hoardling"));
        assert!(stage.has("roaming/Other/file.txt"));
        assert!(stage.has("home/file.txt"));
    }

    #[test]
    fn files_of_the_person_keep_the_folder() {
        let stage = Stage::new();
        write(&stage.place.folder.join("notes.txt"), "mine");
        write(
            &stage.place.folder.join("unins001.exe"),
            "of another program",
        );
        assert_eq!(stage.remove(false), done(&[]));
        let left = fs::read_dir(&stage.place.folder).unwrap();
        let mut left: Vec<_> = left.map(|entry| entry.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["notes.txt", "unins001.exe"]);
    }

    #[test]
    fn a_damaged_copy_can_be_removed() {
        let stage = Stage::new();
        fs::remove_file(stage.place.folder.join(PROGRAM)).unwrap();
        fs::remove_file(stage.place.folder.join("LICENSE.txt")).unwrap();
        fs::remove_file(stage.root.join("menu/Hoardling.lnk")).unwrap();
        assert_eq!(stage.remove(true), done(&[]));
        assert!(!stage.has("Programs/Hoardling"));
    }

    #[test]
    fn a_link_in_the_clips_is_not_followed() {
        let stage = Stage::new();
        let elsewhere = stage.root.join("elsewhere");
        write(&elsewhere.join("deep/file.txt"), "of the person");
        link(
            &stage.root.join("roaming/Hoardling/backups/link"),
            &elsewhere,
        );
        link(&stage.root.join("home/.hoardling/link"), &elsewhere);
        let Outcome::Done { notes, .. } = stage.remove(true) else {
            panic!("it did not finish");
        };
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].starts_with("Something in your clips folder was a link"));
        assert!(!stage.has("roaming/Hoardling"));
        assert!(!stage.has("home/.hoardling"));
        assert!(stage.has("elsewhere/deep/file.txt"));
    }

    fn assert_kept(stage: &Stage, folder: &Path) {
        assert_eq!(stage.place.clips_elsewhere().as_deref(), Some(folder));
        assert!(!stage.place.clips_deletable());
        let note = format!(
            "Your clips and settings are in {} and stay there.",
            folder.display()
        );
        assert_eq!(stage.remove(true), done(&[note]));
        assert!(stage.has("home/.hoardling/editing/one/clip.txt"));
    }

    #[test]
    fn a_clips_folder_that_is_a_link_stays() {
        let stage = Stage::new();
        let (usual, elsewhere) = (
            stage.root.join("roaming/Hoardling"),
            stage.root.join("moved"),
        );
        fs::rename(&usual, &elsewhere).unwrap();
        link(&usual, &elsewhere);
        assert_kept(&stage, &stage.place.usual_clips().unwrap());
        assert!(stage.has("roaming/Hoardling/hoardling.db"));
    }

    #[test]
    fn clips_in_a_chosen_folder_stay() {
        let mut stage = Stage::new();
        let chosen = stage.root.join("chosen");
        write(&chosen.join("hoardling.db"), "clips");
        stage.place.data = Some(chosen.clone().into());
        assert_kept(&stage, &chosen);
        assert!(stage.has("chosen/hoardling.db"));
        assert!(stage.has("roaming/Hoardling/hoardling.db"));
        stage.place.data = Some(OsString::new());
        assert_eq!(stage.place.clips_elsewhere(), None);
    }

    #[test]
    fn clips_of_a_portable_copy_stay() {
        let stage = Stage::new();
        write(&stage.place.folder.join("portable"), "");
        write(&stage.place.folder.join("data/hoardling.db"), "clips");
        assert_kept(&stage, &stage.place.folder.join("data"));
        assert!(!stage.has("Programs/Hoardling/hoardling.exe"));
        assert!(stage.has("Programs/Hoardling/data/hoardling.db"));
        assert!(stage.has("Programs/Hoardling/portable"));
        assert!(stage.has("roaming/Hoardling/hoardling.db"));
    }

    #[test]
    #[cfg_attr(
        target_os = "macos",
        ignore = "macOS opens a running program for writing"
    )]
    fn a_running_program_is_closed_after_asking() {
        let stage = Stage::new();
        let child = RefCell::new(stage.start_program());
        let events = RefCell::new(Vec::new());
        let ask = |question| {
            assert_eq!(question, Question::CloseHoardling);
            assert!(
                events.borrow().is_empty(),
                "nothing may happen before the answer"
            );
            child.borrow_mut().stdin.take();
            Answer::Yes
        };
        let tell = |event| events.borrow_mut().push(event);
        assert_eq!(remove(&stage.place, false, &tell, &ask), done(&[]));
        assert!(child.borrow_mut().wait().unwrap().success());
        assert!(!stage.has("Programs/Hoardling"));
        let events = events.into_inner();
        assert_eq!(events[0], Event::Step("Closing Hoardling".into()));
        assert_eq!(events.last(), Some(&Event::Progress(1.0)));
        let shares = events.iter().filter_map(|event| match event {
            Event::Progress(share) => Some(*share),
            Event::Step(_) => None,
        });
        assert!(shares.is_sorted());
    }

    #[test]
    #[cfg_attr(
        target_os = "macos",
        ignore = "macOS opens a running program for writing"
    )]
    fn a_program_that_does_not_quit_is_left_alone() {
        let stage = Stage::new();
        let mut child = stage.start_program();
        let asked = Cell::new(0);
        let answer = |answer| {
            let asked = &asked;
            move |_| {
                asked.set(asked.get() + 1);
                answer
            }
        };
        let no = remove(&stage.place, true, &|_| (), &answer(Answer::No));
        assert_eq!(no, Outcome::Cancelled);
        let yes = remove(&stage.place, true, &|_| (), &answer(Answer::Yes));
        let text = "Hoardling is still running. Quit it, then uninstall it again.";
        assert_eq!(yes, Outcome::Failed(text.into()));
        assert_eq!(asked.get(), 2);
        assert!(child.try_wait().unwrap().is_none());
        child.stdin.take();
        child.wait().unwrap();
        for path in [
            "Programs/Hoardling/hoardling.exe",
            "Programs/Hoardling/LICENSE.txt",
            "menu/Hoardling.lnk",
            "roaming/Hoardling/hoardling.db",
        ] {
            assert!(stage.has(path), "{path}");
        }
    }

    #[test]
    fn the_copy_waits_and_then_removes_the_folder() {
        struct First<'a>(&'a Path);
        impl Read for First<'_> {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                assert!(
                    self.0.exists(),
                    "nothing goes before the first process ends"
                );
                Ok(0)
            }
        }
        let stage = Stage::new();
        let folder = stage.root.join("last");
        write(&folder.join(UNINSTALLER), "not a real program");
        finish(&folder, First(&folder.join(UNINSTALLER)));
        assert!(!folder.exists());
        // Hoardling was installed again before the window was closed.
        finish(&stage.place.folder, io::empty());
        assert!(stage.has("Programs/Hoardling/uninstall.exe"));
    }

    #[test]
    fn only_old_copies_of_the_uninstaller_are_removed() {
        let stage = Stage::new();
        let others = [
            "Hoardling-uninstall-12.exe.txt",
            "Hoardling-uninstall-.exe",
            "Hoardling-uninstall-notes.exe",
            "My-Hoardling-uninstall-12.exe",
        ];
        let temp = stage.root.join("temp");
        for name in ["Hoardling-uninstall-12.exe", "Hoardling-uninstall-3456.exe"] {
            write(&temp.join(name), "an old copy");
        }
        for name in others {
            write(&temp.join(name), "of the person");
        }
        remove_copies_in(&temp);
        let left = fs::read_dir(&temp).unwrap();
        let left: Vec<_> = left.map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(left.len(), others.len(), "{left:?}");
        assert!(others.iter().all(|name| temp.join(name).exists()));
    }

    #[test]
    fn only_the_uninstaller_of_a_copy_names_its_folder() {
        let stage = Stage::new();
        let folder = &stage.place.folder;
        assert_eq!(
            own_folder(&folder.join("Uninstall.EXE")).as_ref(),
            Some(folder)
        );
        assert_eq!(own_folder(&folder.join("Hoardling-0.2.0-setup.exe")), None);
        assert_eq!(own_folder(&stage.root.join(UNINSTALLER)), None);
    }

    #[test]
    fn links_are_told_apart_by_their_attributes() {
        const ARCHIVE: u32 = 0x20;
        assert!(may_look_inside(DIRECTORY));
        assert!(may_look_inside(DIRECTORY | ARCHIVE));
        assert!(!may_look_inside(ARCHIVE));
        assert!(!may_look_inside(DIRECTORY | REPARSE_POINT));
        assert!(is_link(DIRECTORY | REPARSE_POINT));
        assert!(is_link(ARCHIVE | REPARSE_POINT));
        assert!(!is_link(DIRECTORY | ARCHIVE));
    }

    #[test]
    fn a_login_entry_counts_only_for_this_copy() {
        let program = Path::new(r"C:\Users\Zoë\Programs\Hoardling\hoardling.exe");
        let same = r#""c:\users\ZOË\programs\hoardling\HOARDLING.exe" --hidden"#;
        assert!(starts(same, program));
        assert!(!starts(r#""D:\Portable\hoardling.exe" --hidden"#, program));
        assert!(!starts(
            r"C:\Users\Zoë\Programs\Hoardling\hoardling.exe",
            program
        ));
        assert!(!starts("", program));
    }
}
