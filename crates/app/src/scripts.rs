//! The person's scripts: files in the `scripts` folder inside the data folder.
//!
//! Nothing here starts a thread or a timer. The caller gives the time. `script_thread` runs every
//! call on one thread that does not own the database.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Weak;
use std::time::{Duration, Instant, SystemTime};

use blake3::Hash;
use hoardling_core::script::{Outcome, Runner, Script, ScriptClip, ScriptError};
use hoardling_sys::machine;

use crate::lang::Lang;
use crate::programs::is_unwanted;
use crate::settings::replace_private;

/// In the data folder.
pub(crate) const FOLDER: &str = "scripts";
/// In the data folder: what the person has said yes to, a hash on each line.
pub(crate) const AGREED: &str = "scripts-agreed";
pub const MAX_FILE_BYTES: usize = 64 * 1024;
pub const MAX_SCRIPTS: usize = 32;
/// For all the scripts of one copy or paste. A script that has started is not
/// stopped, so the last one can go past this by its own limits.
pub const TOTAL_TIME: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use {
    Copy,
    Paste,
    Demand,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    /// The file name without `.rhai`.
    pub name: String,
    /// The file itself, for whoever edits it. The name alone does not tell it.
    pub path: PathBuf,
    /// `None` if the first line does not say it.
    pub used: Option<Use>,
    pub problem: Option<Fault>,
    /// Its own switch. A script that is off is neither run nor offered.
    pub on: bool,
    /// It runs once `Scripts::agree` has the answer to this.
    pub question: Option<Question>,
}

/// About a script that is new or has changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub text: String,
    /// It can start programs, if scripts may.
    pub calls_run: bool,
    /// Of these very bytes under this name on this computer.
    key: Hash,
}

/// Why a file cannot run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// Its name ends in `.rhai.txt`.
    Rename,
    /// With what the system says.
    Unreadable(String),
    TooMany,
    TooLarge,
    NotUtf8,
    NoUse,
    Mistake {
        line: Option<usize>,
        /// The engine's own words. They quote the script, which may hold a
        /// secret, so only the list has them.
        engine: Option<String>,
    },
    /// The person has not said yes to it as it is now.
    NoYes,
}

/// Why a script stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// What the runner said, as it said it.
    Program(String),
    Elevated,
    ProgramsOff,
    OutOfTime,
    Operations,
    Milliseconds(String),
    OperationLimit(String),
    ClipTooLarge,
    TextTooLong,
    PatternTooLong,
    TooManyGroups,
    ReplacementTooLong,
    ResultTooLong,
    AnswerTooLong,
    BadPattern,
    ProgramsSlow,
    NoFunction,
    NoVariable,
    WrongType,
    DivisionByZero,
    PastList,
    PastText,
    Unknown,
}

/// One thing to tell about a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    Off,
    NoneToRun,
    /// With what the system says.
    Folder(String),
    DidNotRun {
        name: String,
        fault: Fault,
    },
    /// The time was up before this one.
    Late(String),
    Failed {
        name: String,
        line: Option<usize>,
        why: Why,
    },
    Left,
    /// The thread did not start, or it broke off.
    NoAnswer,
    /// A script took all the text out of a copy.
    Emptied,
    /// A paste waits for a script.
    StillAtWork,
    /// Other computers would have got the copy if no script had failed.
    NotSent,
}

/// What a run has to tell, for the log and the person. It never holds clip text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report(pub Vec<Said>);

impl Report {
    pub fn sentence(&self, lang: &Lang) -> String {
        let all: Vec<String> = self.0.iter().map(|said| said.sentence(lang)).collect();
        all.join(" ")
    }
}

impl Fault {
    pub fn sentence(&self, lang: &Lang) -> String {
        let say =
            |key: &str, values: &[(&str, &str)]| lang.say(&format!("scripts.fault.{key}"), values);
        match self {
            Fault::Rename => say("rename", &[]),
            Fault::Unreadable(error) => say("unreadable", &[("error", error)]),
            Fault::TooMany => say("too-many", &[("most", &MAX_SCRIPTS.to_string())]),
            Fault::TooLarge => say(
                "too-large",
                &[("most", &(MAX_FILE_BYTES / 1024).to_string())],
            ),
            Fault::NotUtf8 => say("not-utf8", &[]),
            Fault::NoUse => say("no-use", &[]),
            Fault::Mistake {
                engine: Some(error),
                ..
            } => say("mistake-quoted", &[("error", error)]),
            Fault::Mistake {
                line: Some(line), ..
            } => say("mistake-at", &[("line", &line.to_string())]),
            Fault::Mistake { .. } => say("mistake", &[]),
            Fault::NoYes => say("no-yes", &[]),
        }
    }
}

impl Why {
    pub fn sentence(&self, lang: &Lang) -> String {
        let say = |key: &str| lang.say(&format!("scripts.why.{key}"), &[]);
        let count = |key: &str, number: &str| {
            lang.say(&format!("scripts.why.{key}"), &[("number", number)])
        };
        match self {
            Why::Program(said) => said.clone(),
            Why::Elevated => say("elevated"),
            Why::ProgramsOff => say("programs-off"),
            Why::OutOfTime => say("out-of-time"),
            Why::Operations => say("operations"),
            Why::Milliseconds(number) => count("time-limit", number),
            Why::OperationLimit(number) => count("operation-limit", number),
            Why::ClipTooLarge => say("clip-too-large"),
            Why::TextTooLong => say("text-too-long"),
            Why::PatternTooLong => say("pattern-too-long"),
            Why::TooManyGroups => say("too-many-groups"),
            Why::ReplacementTooLong => say("replacement-too-long"),
            Why::ResultTooLong => say("result-too-long"),
            Why::AnswerTooLong => say("answer-too-long"),
            Why::BadPattern => say("bad-pattern"),
            Why::ProgramsSlow => say("programs-slow"),
            Why::NoFunction => say("no-function"),
            Why::NoVariable => say("no-variable"),
            Why::WrongType => say("wrong-type"),
            Why::DivisionByZero => say("division-by-zero"),
            Why::PastList => say("past-list"),
            Why::PastText => say("past-text"),
            Why::Unknown => say("unknown"),
        }
    }
}

impl Said {
    pub fn sentence(&self, lang: &Lang) -> String {
        let say =
            |key: &str, values: &[(&str, &str)]| lang.say(&format!("scripts.said.{key}"), values);
        match self {
            Said::Off => say("off", &[]),
            Said::NoneToRun => say("none-to-run", &[]),
            Said::Folder(error) => say("folder", &[("error", error)]),
            Said::DidNotRun { name, fault } => say(
                "did-not-run",
                &[("name", name), ("why", &fault.sentence(lang))],
            ),
            Said::Late(name) => say(
                "late",
                &[
                    ("name", name),
                    ("seconds", &TOTAL_TIME.as_secs().to_string()),
                ],
            ),
            Said::Failed {
                name,
                line: Some(line),
                why,
            } => say(
                "failed-at",
                &[
                    ("name", name),
                    ("line", &line.to_string()),
                    ("why", &why.sentence(lang)),
                ],
            ),
            Said::Failed {
                name,
                line: None,
                why,
            } => say("failed", &[("name", name), ("why", &why.sentence(lang))]),
            Said::Left => say("left", &[]),
            Said::NoAnswer => say("no-answer", &[]),
            Said::Emptied => say("emptied", &[]),
            Said::StillAtWork => say("still-at-work", &[]),
            Said::NotSent => say("not-sent", &[]),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Switches<'a> {
    pub scripts: bool,
    pub outside_programs: bool,
    /// Whether this process runs as administrator, not what the setting says.
    pub elevated: bool,
    /// The names of the scripts that are switched off, from the settings.
    pub off: &'a [String],
}

impl Switches<'_> {
    fn may_start_programs(&self) -> bool {
        self.outside_programs && !self.elevated
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    pub outcome: Outcome,
    pub error: Option<Report>,
    /// A script for this use failed or could not run, so no change was kept.
    pub failed: bool,
    /// A script could not be read, and it can be for this use. The changes of the others are kept.
    pub unread: bool,
}

pub struct Scripts {
    folder: PathBuf,
    agreed: PathBuf,
    computer: String,
    /// The scripts without a yes that a run has named. Each is named once.
    pub(crate) named: HashSet<Hash>,
    /// Once it is gone, a run goes on with no further script.
    pub(crate) wanted: Option<Weak<()>>,
    loaded: Option<Loaded>,
}

struct Loaded {
    seen: Vec<Seen>,
    /// The names that were off, which do not count towards the limit.
    off: Vec<String>,
    allowed: Allowed,
    items: Vec<Item>,
}

/// What the person allows, on this computer.
struct Allowed {
    computer: String,
    programs: bool,
    agreed: HashSet<Hash>,
}

impl Allowed {
    /// `None` if there is a yes to it. A yes from the time when scripts could not start programs does
    /// not count for a script that now can.
    fn question(&self, name: &str, bytes: &[u8]) -> Option<Question> {
        let key = |programs: bool| {
            let mut hasher = blake3::Hasher::new();
            for part in [
                self.computer.as_bytes(),
                name.as_bytes(),
                &[programs.into()],
            ] {
                hasher.update(part).update(&[0]);
            }
            hasher.update(bytes).finalize()
        };
        let text = text_in(bytes);
        let calls_run = calls_run(&text);
        let (with, without) = (key(true), key(false));
        let programs = calls_run && self.programs;
        let has_yes = self.agreed.contains(&with) || !programs && self.agreed.contains(&without);
        (!has_yes).then(|| Question {
            text: text.into_owned(),
            calls_run,
            key: if programs { with } else { without },
        })
    }
}

/// Whether it can start programs. `Fn` makes a function out of a name that is put together as it runs.
fn calls_run(text: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|word| matches!(word, "run" | "Fn"))
}

fn read_agreed(file: &Path) -> io::Result<HashSet<Hash>> {
    let bytes = match fs::read(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        read => read?,
    };
    let lines = String::from_utf8_lossy(&bytes);
    Ok(lines
        .lines()
        .filter_map(|line| Hash::from_hex(line).ok())
        .collect())
}

/// What a look at the folder tells about one entry, without opening it.
#[derive(PartialEq, Eq)]
struct Seen {
    name: String,
    path: PathBuf,
    file: bool,
    len: u64,
    modified: Option<SystemTime>,
}

impl Seen {
    /// Its name ends in `.rhai.txt`.
    fn is_misnamed(&self) -> bool {
        let end = self.path.extension();
        end.is_some_and(|x| x.eq_ignore_ascii_case("txt"))
    }
}

struct Item {
    name: String,
    path: PathBuf,
    used: Option<Use>,
    script: Result<Script, Fault>,
    calls_run: bool,
    question: Option<Question>,
    /// Whether the log was told that this one has no use.
    told: bool,
    /// The file was there and could not be read, so it is read again next time.
    unread: bool,
    /// Whether it is one of the first `MAX_SCRIPTS`.
    within: bool,
}

impl Item {
    fn fault(&self) -> Option<&Fault> {
        self.script.as_ref().err()
    }
}

/// What the scripts are for, without the engine. The files are read again once the folder has changed.
#[derive(Default)]
pub(crate) struct Uses {
    seen: Option<Vec<Seen>>,
    off: Vec<String>,
    /// Of those that are not off.
    all: Vec<Option<Use>>,
}

impl Uses {
    /// Whether there is a script for this that is not off. One that does not say what it is for counts
    /// once, so that a run names it. What cannot be read counts, since it can be for this.
    pub(crate) fn has(&mut self, data_folder: &Path, used: Use, off: &[String]) -> bool {
        let Ok(seen) = look(&data_folder.join(FOLDER)) else {
            return true;
        };
        if self.seen.as_ref() != Some(&seen) || self.off != off {
            *self = Uses::default();
            for entry in seen.iter().filter(|entry| !off.contains(&entry.name)) {
                let (bytes, read) = read(entry);
                if entry.file && read.is_err() {
                    return true;
                }
                self.all.push(match entry.is_misnamed() {
                    true => None,
                    false => use_of(&text_in(&bytes)),
                });
            }
            (self.seen, self.off) = (Some(seen), off.to_vec());
        }
        let has = self.all.iter().any(|one| one.is_none_or(|one| one == used));
        self.all.retain(Option::is_some);
        has
    }
}

impl Scripts {
    /// Reads nothing yet.
    pub fn new(data_folder: &Path) -> Scripts {
        Scripts {
            folder: data_folder.join(FOLDER),
            agreed: data_folder.join(AGREED),
            computer: machine::id().unwrap_or_default(),
            named: HashSet::new(),
            wanted: None,
            loaded: None,
        }
    }

    /// The person's yes. It is for what the question showed, whatever the file holds by now.
    pub fn agree(&mut self, question: &Question) -> io::Result<()> {
        let mut agreed = read_agreed(&self.agreed)?;
        agreed.insert(question.key);
        let lines = agreed.iter().map(|key| format!("{}\n", key.to_hex()));
        replace_private(&self.agreed, lines.collect::<String>().as_bytes())?;
        self.loaded = None;
        Ok(())
    }

    /// Reads the files now and gives them in the order in which they run.
    pub fn list(&mut self, switches: Switches<'_>) -> Result<Vec<Listed>, Said> {
        self.loaded = None;
        let (items, _) = self.load(switches)?;
        let listed = items.iter().map(|s| {
            let on = !switches.off.contains(&s.name);
            // One that is off needs no yes until it is switched on.
            let counts = |fault: &&Fault| on || **fault != Fault::NoYes;
            Listed {
                name: s.name.clone(),
                path: s.path.clone(),
                used: s.used,
                problem: s.fault().filter(counts).cloned(),
                on,
                question: s.question.clone().filter(|_| on),
            }
        });
        Ok(listed.collect())
    }

    pub fn on_copy(
        &mut self,
        clip: ScriptClip,
        switches: Switches<'_>,
        runner: Runner<'_>,
        clock: &dyn Fn() -> Instant,
    ) -> Ran {
        self.run(Use::Copy, None, clip, switches, runner, clock)
    }

    pub fn on_paste(
        &mut self,
        clip: ScriptClip,
        switches: Switches<'_>,
        runner: Runner<'_>,
        clock: &dyn Fn() -> Instant,
    ) -> Ran {
        self.run(Use::Paste, None, clip, switches, runner, clock)
    }

    pub fn on_demand(
        &mut self,
        name: &str,
        clip: ScriptClip,
        switches: Switches<'_>,
        runner: Runner<'_>,
        clock: &dyn Fn() -> Instant,
    ) -> Ran {
        self.run(Use::Demand, Some(name), clip, switches, runner, clock)
    }

    fn run(
        &mut self,
        used: Use,
        only: Option<&str>,
        clip: ScriptClip,
        switches: Switches<'_>,
        runner: Runner<'_>,
        clock: &dyn Fn() -> Instant,
    ) -> Ran {
        if !switches.scripts {
            self.loaded = None;
            let error = only.map(|_| Report(vec![Said::Off]));
            return unchanged(clip, error);
        }
        let start = clock();
        let wanted = self.wanted.clone();
        let (items, named) = match self.load(switches) {
            Ok(loaded) => loaded,
            Err(e) => {
                let ran = unchanged(clip, Some(Report(vec![e, Said::Left])));
                return Ran {
                    failed: true,
                    ..ran
                };
            }
        };

        let late = || clock().saturating_duration_since(start) >= TOTAL_TIME;
        // Not a copy of a text that no script gets.
        let is_too_large = clip.is_too_large();
        let mut current = None;
        let mut said = Vec::new();
        let (mut failed, mut found, mut was_late) = (false, false, false);
        let mut unread = false;
        for item in items {
            if is_unwanted(wanted.as_ref()) {
                break;
            }
            let name = &item.name;
            if switches.off.contains(name) {
                continue;
            }
            // It may be meant for this copy or paste, so it is named. It is not
            // known to be, so it does not undo what the others change.
            if item.used.is_none() && used != Use::Demand {
                unread |= item.unread;
                if let (false, Err(fault)) = (item.told, &item.script) {
                    item.told = true;
                    said.push(Said::DidNotRun {
                        name: name.clone(),
                        fault: fault.unquoted(),
                    });
                }
                continue;
            }
            if item.used != Some(used) || only.is_some_and(|only| only != name) {
                continue;
            }
            found = true;
            if !was_late && late() {
                (failed, was_late) = (true, true);
                said.push(Said::Late(name.clone()));
            }
            let script = match &item.script {
                Ok(script) => script,
                Err(fault) => {
                    failed = true;
                    let is_new = |asked: &Question| named.insert(asked.key) || only.is_some();
                    if item.question.as_ref().is_none_or(is_new) {
                        said.push(Said::DidNotRun {
                            name: name.clone(),
                            fault: fault.unquoted(),
                        });
                    }
                    continue;
                }
            };
            if is_too_large {
                failed = true;
                said.push(Said::Failed {
                    name: name.clone(),
                    line: None,
                    why: Why::ClipTooLarge,
                });
                continue;
            }
            // What the runner said is safe to show; what a script throws is not.
            let refused = RefCell::new(None);
            let watched = |program: &str, input: &str| {
                let answer = if late() {
                    Err(OUT_OF_TIME.to_owned())
                } else {
                    runner(program, input)
                };
                if let Err(e) = &answer {
                    *refused.borrow_mut() = Some(e.clone());
                }
                answer
            };
            let allowed = switches.may_start_programs() && item.calls_run;
            let watched: Option<Runner<'_>> = if allowed { Some(&watched) } else { None };
            // After a failure no change is kept, but the later scripts still
            // run, so that one which drops private copies can still do so.
            let input = current.as_ref().filter(|_| !failed).unwrap_or(&clip);
            match script.run_with(input.clone(), watched) {
                Ok(Outcome::Keep(changed)) => current = Some(changed),
                Ok(Outcome::Skip) => {
                    return Ran {
                        outcome: Outcome::Skip,
                        error: (!said.is_empty()).then_some(Report(said)),
                        failed,
                        unread,
                    };
                }
                Err(e) => {
                    failed = true;
                    said.push(describe(
                        name,
                        &e,
                        refused.into_inner().as_deref(),
                        switches,
                    ));
                }
            }
        }
        if only.is_some() && !found {
            return unchanged(clip, Some(Report(vec![Said::NoneToRun])));
        }
        if failed {
            if !said.is_empty() {
                said.push(Said::Left);
            }
            current = None;
        }
        let error = (!said.is_empty()).then_some(Report(said));
        Ran {
            outcome: Outcome::Keep(current.unwrap_or(clip)),
            error,
            failed,
            unread,
        }
    }

    /// Looks at the folder, and reads the files again if anything in it differs. Gives `named` too.
    fn load(&mut self, switches: Switches<'_>) -> Result<(&mut [Item], &mut HashSet<Hash>), Said> {
        let seen = look(&self.folder).map_err(|e| Said::Folder(e.to_string()))?;
        let (off, programs) = (switches.off, switches.may_start_programs());
        if self
            .loaded
            .as_ref()
            .is_none_or(|l| l.seen != seen || l.off != off || l.allowed.programs != programs)
        {
            let allowed = Allowed {
                computer: self.computer.clone(),
                programs,
                // What cannot be read holds no yes.
                agreed: read_agreed(&self.agreed).unwrap_or_default(),
            };
            let mut counted = 0;
            let items = seen
                .iter()
                .map(|entry| {
                    let within = off.contains(&entry.name) || {
                        counted += 1;
                        counted <= MAX_SCRIPTS
                    };
                    read_script(entry, within, &allowed)
                })
                .collect();
            self.loaded = Some(Loaded {
                seen,
                off: off.to_vec(),
                allowed,
                items,
            });
        } else if let Some(loaded) = &mut self.loaded {
            // Whoever held a file can let go of it without changing size or time.
            for (entry, item) in loaded.seen.iter().zip(&mut loaded.items) {
                if item.unread {
                    let mut again = read_script(entry, item.within, &loaded.allowed);
                    again.told = item.told && again.fault() == item.fault();
                    *item = again;
                }
            }
        }
        let items = self.loaded.as_mut().map_or(&mut [][..], |l| &mut l.items);
        Ok((items, &mut self.named))
    }
}

fn unchanged(clip: ScriptClip, error: Option<Report>) -> Ran {
    Ran {
        outcome: Outcome::Keep(clip),
        error,
        failed: false,
        unread: false,
    }
}

fn look(folder: &Path) -> io::Result<Vec<Seen>> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut seen = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        // Notepad can add .txt, and such a script must not be left out unsaid.
        let file_name = entry.file_name().to_string_lossy().to_lowercase();
        let is_script = file_name.ends_with(".rhai") || file_name.ends_with(".rhai.txt");
        let hidden = entry.file_name().as_encoded_bytes().starts_with(b".");
        if !is_script || hidden || entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        // Through a link, to what it points at.
        let metadata = fs::metadata(&path).ok();
        seen.push(Seen {
            name: path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            file: metadata.as_ref().is_some_and(fs::Metadata::is_file),
            len: metadata.as_ref().map_or(0, fs::Metadata::len),
            modified: metadata.and_then(|m| m.modified().ok()),
            path,
        });
    }
    seen.sort_by_cached_key(|s| (s.name.to_lowercase(), s.path.clone()));
    Ok(seen)
}

/// Not more of the file than is needed to see that it is too large.
fn read(entry: &Seen) -> (Vec<u8>, io::Result<()>) {
    let mut bytes = Vec::new();
    // Anything but a file, a pipe for one, could block the read.
    let read = if entry.file {
        fs::File::open(&entry.path).and_then(|f| {
            f.take(MAX_FILE_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .map(drop)
        })
    } else {
        Err(io::Error::other(
            "it is not a file, or a link that leads nowhere",
        ))
    };
    (bytes, read)
}

fn text_in(bytes: &[u8]) -> Cow<'_, str> {
    String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
}

fn read_script(entry: &Seen, within_count: bool, allowed: &Allowed) -> Item {
    if entry.is_misnamed() {
        return Item {
            name: entry.name.clone(),
            path: entry.path.clone(),
            within: within_count,
            used: None,
            script: Err(Fault::Rename),
            calls_run: false,
            question: None,
            told: false,
            unread: false,
        };
    }
    let (bytes, read) = read(entry);
    // The use is read even from a file that cannot run, so that a copy or a
    // paste can say that it did not.
    let text = text_in(&bytes);
    let used = use_of(&text);
    let unread = entry.file && read.is_err();
    let mut script = if let Err(e) = read {
        Err(Fault::Unreadable(e.to_string()))
    } else if !within_count {
        Err(Fault::TooMany)
    } else if bytes.len() > MAX_FILE_BYTES {
        Err(Fault::TooLarge)
    } else if std::str::from_utf8(&bytes).is_err() {
        Err(Fault::NotUtf8)
    } else if used.is_none() {
        Err(Fault::NoUse)
    } else {
        Script::compile(&text).map_err(|e| Fault::Mistake {
            line: e.line,
            engine: Some(e.to_string()),
        })
    };
    // The hash is of the bytes that were compiled, not of what the file holds at some other time.
    let question = script.as_ref().ok();
    let question = question.and_then(|_| allowed.question(&entry.name, &bytes));
    if question.is_some() {
        script = Err(Fault::NoYes);
    }
    Item {
        name: entry.name.clone(),
        path: entry.path.clone(),
        within: within_count,
        used,
        script,
        calls_run: calls_run(&text),
        question,
        told: false,
        unread,
    }
}

fn use_of(text: &str) -> Option<Use> {
    let comment = text.lines().next()?.trim().strip_prefix("//")?;
    match comment.trim().strip_prefix("use:")?.trim() {
        "copy" => Some(Use::Copy),
        "paste" => Some(Use::Paste),
        "demand" => Some(Use::Demand),
        _ => None,
    }
}

impl Fault {
    /// Without the engine's words, for what goes to the log.
    fn unquoted(&self) -> Fault {
        match self {
            Fault::Mistake { line, .. } => Fault::Mistake {
                line: *line,
                engine: None,
            },
            other => other.clone(),
        }
    }
}

const OUT_OF_TIME: &str = "the scripts ran out of time";

/// The engine's messages can quote values from the clip, so none is passed on.
/// Each known one becomes a reason of our own.
fn describe(
    name: &str,
    error: &ScriptError,
    program_failed: Option<&str>,
    switches: Switches<'_>,
) -> Said {
    let message = error.message.as_str();
    let runtime = message.strip_prefix("Runtime error: ").unwrap_or(message);
    // From inside a function of the script, rhai adds where it was.
    let runtime = match runtime.split_once("\nin ") {
        Some((inner, _)) => inner.rfind(" (line ").map_or(inner, |at| &inner[..at]),
        None => runtime,
    };
    // Core's two limits come with their number.
    let number = || runtime.chars().filter(char::is_ascii_digit).collect();
    let why = if let Some(failed) = program_failed.filter(|f| *f == runtime) {
        if failed == OUT_OF_TIME {
            Why::OutOfTime
        } else {
            Why::Program(failed.to_owned())
        }
    } else if runtime == "scripts may not start programs" {
        if switches.elevated {
            Why::Elevated
        } else {
            Why::ProgramsOff
        }
    } else if message.starts_with("time limit") {
        Why::Milliseconds(number())
    } else if message.starts_with("limit of") {
        Why::OperationLimit(number())
    } else {
        [
            ("text is too long for a pattern search", Why::TextTooLong),
            ("pattern is too long", Why::PatternTooLong),
            ("pattern has too many groups", Why::TooManyGroups),
            ("replacement is too long", Why::ReplacementTooLong),
            ("result is too long", Why::ResultTooLong),
            ("Length of string too large", Why::ResultTooLong),
            ("Size of array/BLOB too large", Why::ResultTooLong),
            ("the program's answer is too long", Why::AnswerTooLong),
            ("bad pattern", Why::BadPattern),
            ("programs took more than", Why::ProgramsSlow),
            ("Too many operations", Why::Operations),
            ("Function not found", Why::NoFunction),
            ("Variable not found", Why::NoVariable),
            ("Data type incorrect", Why::WrongType),
            ("Division by zero", Why::DivisionByZero),
            ("Array index", Why::PastList),
            ("String index", Why::PastText),
        ]
        .into_iter()
        .find(|(start, _)| runtime.starts_with(start))
        .map_or(Why::Unknown, |(_, why)| why)
    };
    Said::Failed {
        name: name.to_owned(),
        line: error.line,
        why,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::thread;

    const ON: Switches = Switches {
        scripts: true,
        outside_programs: true,
        elevated: false,
        off: &[],
    };

    fn folder(files: &[(&str, &str)]) -> (tempfile::TempDir, Scripts) {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("scripts")).unwrap();
        for (file, body) in files {
            fs::write(dir.path().join("scripts").join(file), body).unwrap();
        }
        let mut scripts = Scripts::new(dir.path());
        say_yes(&mut scripts);
        (dir, scripts)
    }

    /// To every script as it is now.
    pub(crate) fn say_yes(scripts: &mut Scripts) {
        for listed in scripts.list(ON).unwrap() {
            if let Some(question) = &listed.question {
                scripts.agree(question).unwrap();
            }
        }
    }

    fn clip(text: &str) -> ScriptClip {
        ScriptClip {
            text: Some(text.to_owned()),
            app: None,
            title: None,
            group: None,
        }
    }

    fn no_programs(_: &str, _: &str) -> Result<String, String> {
        panic!("no program was expected")
    }

    fn en() -> Lang {
        Lang::new("en", &[])
    }

    fn told(ran: Ran) -> Option<String> {
        ran.error.map(|report| report.sentence(&en()))
    }

    fn problem(listed: &Listed) -> String {
        listed.problem.as_ref().unwrap().sentence(&en())
    }

    fn text(ran: &Ran) -> &str {
        match &ran.outcome {
            Outcome::Keep(clip) => clip.text.as_deref().unwrap(),
            Outcome::Skip => panic!("skipped"),
        }
    }

    fn copy(scripts: &mut Scripts, input: &str) -> Ran {
        scripts.on_copy(clip(input), ON, &no_programs, &Instant::now)
    }

    #[test]
    fn scripts_run_in_name_order_for_their_use_only() {
        let (_dir, mut s) = folder(&[
            ("20-b.rhai", "// use: copy\nclip.text += \"b\";"),
            ("10-A.rhai", "// use: copy\nclip.text += \"a\";"),
            ("15-p.rhai", "// use: paste\nclip.text += \"p\";"),
            ("30-d.RHAI", "\u{feff}//use:demand\r\nclip.text += \"d\";"),
            ("notes.txt", "// use: copy\nskip();"),
        ]);
        assert_eq!(text(&copy(&mut s, "")), "ab");
        let pasted = s.on_paste(clip(""), ON, &no_programs, &Instant::now);
        assert_eq!(text(&pasted), "p");
        let asked = s.on_demand("30-d", clip(""), ON, &no_programs, &Instant::now);
        assert_eq!((text(&asked), asked.error.as_ref()), ("d", None));
        let asked = s.on_demand("10-A", clip(""), ON, &no_programs, &Instant::now);
        assert!(told(asked).unwrap().contains("no script with this name"));
        let names: Vec<String> = s.list(ON).unwrap().into_iter().map(|l| l.name).collect();
        assert_eq!(names, ["10-A", "15-p", "20-b", "30-d"]);
    }

    #[test]
    fn switched_off_reads_nothing_and_changes_nothing() {
        let (_dir, mut s) = folder(&[("a.rhai", "// use: copy\nclip.text = \"x\";")]);
        let off = Switches {
            scripts: false,
            ..ON
        };
        let ran = s.on_copy(clip("kept"), off, &no_programs, &Instant::now);
        assert_eq!((text(&ran), ran.error.as_ref()), ("kept", None));
        assert!(s.loaded.is_none());
        let ran = s.on_demand("a", clip("kept"), off, &no_programs, &Instant::now);
        assert!(told(ran).unwrap().contains("Scripts are off"));
    }

    #[test]
    fn no_folder_is_no_scripts() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Scripts::new(dir.path());
        assert_eq!(s.list(ON), Ok(Vec::new()));
        assert_eq!(copy(&mut s, "a").error, None);
        assert!(!dir.path().join("scripts").exists());
    }

    #[test]
    fn failed_script_leaves_the_clip_unchanged_and_names_the_line() {
        let (_dir, mut s) = folder(&[
            ("1.rhai", "// use: copy\nclip.text = \"changed\";"),
            ("2 bad.rhai", "// use: copy\nlet a = 1;\nthrow clip.text;"),
            ("3.rhai", "// use: copy\nclip.text += \"!\";"),
        ]);
        let ran = copy(&mut s, "secret");
        assert_eq!(text(&ran), "secret");
        let error = told(ran).unwrap();
        assert!(error.contains("“2 bad” failed at line 3"), "{error}");
        assert!(!error.contains("secret"), "{error}");
    }

    #[test]
    fn no_message_quotes_the_clip() {
        for body in [
            "throw clip.text;",
            "throw \"the program failed with exit code \" + clip.text;",
            "throw \"time\" + clip.text;",
            "Fn(clip.text).call();",
            "matches(\"a\", clip.text + \"(\");",
            "let m = #{}; m[clip.text] += 1;",
            "parse_int(clip.text);",
            "let a = []; a[parse_int(\"9\")]; clip.text",
            "run(clip.text, clip.text); throw clip.text;",
        ] {
            let (_dir, mut s) = folder(&[("a.rhai", &format!("// use: copy\n{body}"))]);
            let fails = |_: &str, _: &str| Ok(String::new());
            let ran = s.on_copy(clip("hunter2"), ON, &fails, &Instant::now);
            let error = told(ran).expect(body);
            assert!(!error.contains("hunter2"), "{body}: {error}");
        }
    }

    #[test]
    fn known_failures_say_why() {
        for (body, why) in [
            // Which of the two limits comes first depends on the machine.
            ("loop { }", "limit"),
            ("fn inner() { loop { } }\ninner();", "limit"),
            ("nothing();", "function that does not exist"),
            ("x = 1;", "never set"),
            ("clip.text = 1;", "wrong type"),
            ("1 / 0;", "divides by zero"),
            ("matches(\"a\", \"(\");", "pattern is not valid"),
        ] {
            let (_dir, mut s) = folder(&[("a.rhai", &format!("// use: copy\n{body}"))]);
            let error = told(copy(&mut s, "a")).expect(body);
            assert!(error.contains(why), "{body}: {error}");
        }
    }

    #[test]
    fn a_later_script_can_still_drop_the_clip_after_an_error() {
        let (_dir, mut s) = folder(&[
            ("1.rhai", "// use: copy\nnothing();"),
            (
                "2.rhai",
                "// use: copy\nif clip.text == \"secret\" { skip(); }",
            ),
        ]);
        let ran = copy(&mut s, "secret");
        assert_eq!(ran.outcome, Outcome::Skip);
        assert!(told(ran).unwrap().contains("“1”"));
    }

    #[test]
    fn bad_files_are_listed_and_said_at_their_use() {
        let large = format!("// use: copy\n//{}", "x".repeat(MAX_FILE_BYTES));
        let (dir, mut s) = folder(&[
            ("large.rhai", &large),
            ("broken.rhai", "// use: paste\nlet = ;"),
            ("unsaid.rhai", "skip();"),
        ]);
        fs::write(
            dir.path().join("scripts/latin.rhai"),
            b"// use: demand\n\xe9",
        )
        .unwrap();
        fs::create_dir(dir.path().join("scripts/folder.rhai")).unwrap();
        let listed = s.list(ON).unwrap();
        let problems: Vec<(&str, Option<Use>, String)> = listed
            .iter()
            .map(|l| (l.name.as_str(), l.used, problem(l)))
            .collect();
        assert_eq!(problems.len(), 4);
        assert!(problems[0].2.contains("line 2"), "{problems:?}");
        assert_eq!(problems[0].1, Some(Use::Paste));
        assert!(problems[1].2.contains("larger than 64 KiB"));
        assert!(problems[2].2.contains("UTF-8"));
        assert!(problems[3].2.contains("first line"));
        assert_eq!(problems[3].1, None);
        assert!(told(copy(&mut s, "a")).unwrap().contains("“large”"));
    }

    #[test]
    fn only_so_many_scripts_run() {
        let names: Vec<String> = (0..=MAX_SCRIPTS).map(|i| format!("{i:03}.rhai")).collect();
        let files: Vec<(&str, &str)> = names
            .iter()
            .map(|n| (n.as_str(), "// use: copy\n"))
            .collect();
        let (_dir, mut s) = folder(&files);
        let listed = s.list(ON).unwrap();
        assert_eq!(listed.iter().filter(|l| l.problem.is_none()).count(), 32);
        assert!(problem(&listed[32]).contains("first 32"));
        assert!(copy(&mut s, "a").error.is_some());
    }

    #[test]
    fn a_script_that_is_off_does_not_use_up_the_limit() {
        let names: Vec<String> = (0..=MAX_SCRIPTS).map(|i| format!("{i:03}.rhai")).collect();
        let files: Vec<(&str, &str)> = names
            .iter()
            .map(|n| (n.as_str(), "// use: copy\n"))
            .collect();
        let (_dir, mut s) = folder(&files);
        assert!(s.list(ON).unwrap()[32].problem.is_some());
        let off = ["000".to_string()];
        let switches = Switches { off: &off, ..ON };
        for listed in s.list(switches).unwrap() {
            if let Some(question) = &listed.question {
                s.agree(question).unwrap();
            }
        }
        assert_eq!(s.list(switches).unwrap()[32].problem, None);
        assert_eq!(
            s.on_copy(clip("a"), switches, &no_programs, &Instant::now)
                .error,
            None
        );
        assert!(copy(&mut s, "a").error.is_some());
    }

    #[test]
    fn no_runner_when_switched_off_or_elevated() {
        let (_dir, mut s) = folder(&[("a.rhai", "// use: copy\nclip.text = run(\"x\", \"\");")]);
        let off = Switches {
            outside_programs: false,
            ..ON
        };
        let elevated = Switches {
            elevated: true,
            ..ON
        };
        for (switches, why) in [(off, "is off"), (elevated, "as administrator")] {
            let ran = s.on_copy(clip("a"), switches, &no_programs, &Instant::now);
            assert_eq!(text(&ran), "a");
            let error = told(ran).unwrap();
            assert!(error.contains(why), "{error}");
        }
    }

    #[test]
    fn a_program_failure_says_what_the_runner_said() {
        let (_dir, mut s) = folder(&[("a.rhai", "// use: copy\nrun(\"x\", clip.text);")]);
        let fails = |_: &str, _: &str| Err("the program failed with exit code 3".to_owned());
        let ran = s.on_copy(clip("a"), ON, &fails, &Instant::now);
        assert!(told(ran).unwrap().contains("exit code 3"));
    }

    #[test]
    fn a_new_edited_or_removed_script_counts_at_the_next_copy() {
        let (dir, mut s) = folder(&[("a.rhai", "// use: copy\nclip.text += \"1\";")]);
        let file = |name: &str| dir.path().join("scripts").join(name);
        assert_eq!(text(&copy(&mut s, "")), "1");
        fs::write(file("a.rhai"), "// use: copy\nclip.text += \"22\";").unwrap();
        say_yes(&mut s);
        assert_eq!(text(&copy(&mut s, "")), "22");
        fs::write(file("b.rhai"), "// use: copy\nskip();").unwrap();
        say_yes(&mut s);
        assert_eq!(copy(&mut s, "").outcome, Outcome::Skip);
        fs::remove_file(file("b.rhai")).unwrap();
        assert_eq!(text(&copy(&mut s, "")), "22");
    }

    /// The question about the only script there is.
    fn question(s: &mut Scripts, switches: Switches<'_>) -> Option<Question> {
        s.list(switches).unwrap().remove(0).question
    }

    #[test]
    fn a_new_or_changed_script_waits_for_a_yes_and_is_named_once() {
        let first = "// use: copy\nclip.text = \"1\";";
        let (dir, mut s) = folder(&[("a.rhai", first)]);
        let file = dir.path().join("scripts/a.rhai");
        assert_eq!(question(&mut s, ON), None);
        assert_eq!(text(&copy(&mut s, "a")), "1");

        fs::write(&file, "// use: copy\nclip.text = \"22\";").unwrap();
        let ran = copy(&mut s, "a");
        assert!(ran.failed);
        assert_eq!(text(&ran), "a");
        let error = told(ran).unwrap();
        assert!(error.contains("“a” did not run"), "{error}");
        assert!(error.contains("new or has changed"), "{error}");
        let again = copy(&mut s, "a");
        assert_eq!((again.failed, again.error), (true, None));

        let asked = question(&mut s, ON).unwrap();
        assert_eq!(asked.text, "// use: copy\nclip.text = \"22\";");
        s.agree(&asked).unwrap();
        assert_eq!(text(&copy(&mut s, "a")), "22");
        // Also after a new start, and for what had a yes before.
        assert_eq!(text(&copy(&mut Scripts::new(dir.path()), "a")), "22");
        fs::write(&file, first).unwrap();
        assert_eq!(text(&copy(&mut s, "a")), "1");
    }

    #[test]
    fn a_script_without_a_yes_does_not_run_on_demand_either() {
        let (dir, mut s) = folder(&[]);
        let script = "// use: demand\nclip.text = \"changed\";";
        fs::write(dir.path().join("scripts/a.rhai"), script).unwrap();
        // Whoever asks for it is told each time.
        for _ in 0..2 {
            let ran = s.on_demand("a", clip("a"), ON, &no_programs, &Instant::now);
            assert_eq!(text(&ran), "a");
            assert!(told(ran).unwrap().contains("new or has changed"));
        }
    }

    #[test]
    fn a_yes_is_for_the_text_that_was_shown() {
        let (dir, mut s) = folder(&[]);
        let file = dir.path().join("scripts/a.rhai");
        fs::write(&file, "// use: copy\nclip.text = \"seen\";").unwrap();
        let asked = question(&mut s, ON).unwrap();
        fs::write(&file, "// use: copy\nclip.text = \"not seen\";").unwrap();
        s.agree(&asked).unwrap();
        assert_eq!(text(&copy(&mut s, "a")), "a");
        assert!(question(&mut s, ON).unwrap().text.contains("not seen"));
    }

    #[test]
    fn a_yes_counts_for_one_name_on_one_computer() {
        let (dir, mut s) = folder(&[("a.rhai", "// use: copy\nskip();")]);
        assert_eq!(question(&mut s, ON), None);
        s.computer = "another".into();
        assert!(question(&mut s, ON).is_some());

        let mut s = Scripts::new(dir.path());
        let at = dir.path().join("scripts");
        fs::rename(at.join("a.rhai"), at.join("b.rhai")).unwrap();
        assert!(question(&mut s, ON).is_some());
    }

    #[test]
    fn a_script_that_starts_programs_is_asked_about_again_once_it_may() {
        let without = Switches {
            outside_programs: false,
            ..ON
        };
        let body = "// use: copy\nclip.text = run(\"p\", \"\");";
        for (body, calls_run) in [(body, true), ("// use: copy\nskip();", false)] {
            let (dir, mut s) = folder(&[]);
            fs::write(dir.path().join("scripts/a.rhai"), body).unwrap();
            let asked = question(&mut s, without).unwrap();
            assert_eq!(asked.calls_run, calls_run);
            s.agree(&asked).unwrap();
            assert_eq!(question(&mut s, without), None);
            assert_eq!(question(&mut s, ON).is_some(), calls_run);
            if calls_run {
                // `no_programs` would panic.
                assert!(told(copy(&mut s, "a")).unwrap().contains("new or has"));
            }
            say_yes(&mut s);
            assert_eq!(question(&mut s, ON), None);
            assert_eq!(question(&mut s, without), None);
        }
    }

    #[test]
    fn what_does_not_say_run_starts_no_program_under_another_name() {
        let body = "// use: copy\nclip.text = [\"p\", clip.text].reduce(\"ru\" + \"n\");";
        let (dir, mut s) = folder(&[]);
        fs::write(dir.path().join("scripts/a.rhai"), body).unwrap();
        let asked = question(&mut s, ON).unwrap();
        assert!(!asked.calls_run);
        s.agree(&asked).unwrap();
        assert!(copy(&mut s, "a").failed);
        for text in ["run(\"p\", \"\")", "Fn(\"ru\" + \"n\")", "x.run ()"] {
            assert!(calls_run(text), "{text}");
        }
        assert!(!calls_run("runs prune run_1"));
    }

    #[test]
    fn a_script_without_a_use_is_said_once_and_undoes_nothing() {
        let (dir, mut s) = folder(&[
            ("a.rhai", "// use: copy\nclip.text = \"changed\";"),
            ("typo.rhai", "// use: cpoy\nskip();"),
            (".hidden.rhai", "skip();"),
        ]);
        let utf16: Vec<u8> = std::iter::once(0xfeff)
            .chain("// use: copy\nskip();".encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        fs::write(dir.path().join("scripts/wide.rhai"), utf16).unwrap();
        fs::create_dir(dir.path().join("scripts/folder.rhai")).unwrap();
        let first = copy(&mut s, "a");
        assert_eq!(text(&first), "changed");
        let error = told(first).unwrap();
        assert!(error.contains("“typo” did not run"), "{error}");
        assert!(!error.contains("unchanged"), "{error}");
        assert!(error.contains("“wide” did not run"), "{error}");
        assert!(
            !error.contains("hidden") && !error.contains("folder"),
            "{error}"
        );
        // The log keeps every line, so each sentence is given once.
        let pasted = s.on_paste(clip("a"), ON, &no_programs, &Instant::now);
        assert_eq!((text(&pasted), pasted.error.as_ref()), ("a", None));
        let second = copy(&mut s, "a");
        assert_eq!((text(&second), second.error.as_ref()), ("changed", None));
        fs::write(dir.path().join("scripts/typo.rhai"), "// use: cpy\n").unwrap();
        assert!(told(copy(&mut s, "a")).unwrap().contains("“typo”"));
    }

    #[cfg(unix)]
    #[test]
    fn links_and_other_things_that_are_no_files() {
        let (dir, mut s) = folder(&[]);
        let target = dir.path().join("elsewhere");
        fs::write(&target, "// use: copy\nclip.text = \"linked\";").unwrap();
        let link = |to: &Path, name: &str| {
            std::os::unix::fs::symlink(to, dir.path().join("scripts").join(name)).unwrap();
        };
        link(&target, "good.rhai");
        say_yes(&mut s);
        assert_eq!(text(&copy(&mut s, "a")), "linked");
        link(&dir.path().join("gone"), "dead.rhai");
        let _socket =
            std::os::unix::net::UnixListener::bind(dir.path().join("scripts/socket.rhai")).unwrap();
        let error = told(copy(&mut s, "a")).unwrap();
        assert!(error.contains("“dead” did not run"), "{error}");
        assert!(error.contains("“socket” did not run"), "{error}");
    }

    #[test]
    fn every_failure_of_a_copy_is_said() {
        let (_dir, mut s) = folder(&[
            ("1.rhai", "// use: copy\nnothing();"),
            ("2.rhai", "// use: copy\nlet = ;"),
            ("3.rhai", "// use: copy\n1 / 0;"),
        ]);
        let error = told(copy(&mut s, "a")).unwrap();
        for name in ["“1”", "“2”", "“3”"] {
            assert!(error.contains(name), "{error}");
        }
        assert_eq!(error.matches("The clip was left unchanged.").count(), 1);
    }

    #[test]
    fn a_mistake_in_a_script_is_quoted_only_in_the_list() {
        let (_dir, mut s) = folder(&[(
            "a.rhai",
            "// use: copy\nlet x = #{ hunter2: 1, hunter2: 2 };",
        )]);
        let error = told(copy(&mut s, "a")).unwrap();
        assert!(error.contains("It has a mistake at line 2."), "{error}");
        assert!(!error.contains("hunter2"), "{error}");
        let listed = s.list(ON).unwrap();
        assert!(problem(&listed[0]).contains("hunter2"));
    }

    #[test]
    fn after_the_time_is_up_scripts_still_run_without_programs() {
        let (_dir, mut s) = folder(&[
            (
                "1.rhai",
                "// use: copy\nrun(\"x\", \"\");\ntry { run(\"x\", \"\"); } catch { }",
            ),
            ("2.rhai", "// use: copy\n"),
            ("3.rhai", "// use: copy\nskip();"),
        ]);
        let now = std::cell::Cell::new(Instant::now());
        let asked = std::cell::Cell::new(0);
        let slow = |_: &str, _: &str| {
            asked.set(asked.get() + 1);
            now.set(now.get() + TOTAL_TIME);
            Ok(String::new())
        };
        let ran = s.on_copy(clip("a"), ON, &slow, &|| now.get());
        assert_eq!(ran.outcome, Outcome::Skip);
        assert_eq!(asked.get(), 1);
        let error = told(ran).unwrap();
        assert_eq!(error.matches("10 seconds").count(), 1, "{error}");
    }

    #[test]
    fn a_copy_whose_scripts_ran_out_of_time_counts_as_failed() {
        let files = ["1.rhai", "2.rhai"].map(|name| (name, "// use: copy\nclip.text += \"!\";"));
        let (_dir, mut s) = folder(&files);
        let now = std::cell::Cell::new(Instant::now());
        // Each look at the clock is six seconds later.
        let clock = || now.replace(now.get() + Duration::from_secs(6));
        let ran = s.on_copy(clip("a"), ON, &no_programs, &clock);
        assert_eq!((text(&ran), ran.failed), ("a", true));
        assert!(told(ran).unwrap().contains("10 seconds"));
    }

    #[test]
    fn a_failure_inside_a_function_says_why() {
        let (_dir, mut s) = folder(&[(
            "a.rhai",
            "// use: copy\nfn inner() { run(\"x\", \"\") }\nfn twice() { inner() }\ntwice();",
        )]);
        let fails = |_: &str, _: &str| Err("the program failed with exit code 3".to_owned());
        let error = told(s.on_copy(clip("a"), ON, &fails, &Instant::now)).unwrap();
        assert!(error.contains("exit code 3"), "{error}");
        let off = Switches {
            outside_programs: false,
            ..ON
        };
        let error = told(s.on_copy(clip("a"), off, &fails, &Instant::now)).unwrap();
        assert!(error.contains("is off"), "{error}");
    }

    /// Core gives only a message. A text that core words differently fails here.
    #[test]
    fn each_text_of_core_and_of_the_engine_is_known() {
        let grow = "let w = \"w\"; for i in 0..11 { w += w; }";
        for (body, why) in [
            (
                "matches(clip.text + clip.text, \"a\");".to_owned(),
                "text is too long for a pattern search",
            ),
            (
                format!("matches(\"a\", \"{}\");", "a".repeat(1001)),
                "pattern is too long",
            ),
            (
                format!("replace(\"a\", \"{}\", \"\");", "(a)".repeat(17)),
                "pattern has too many groups",
            ),
            (
                format!("{grow} replace(\"a\", \"a\", w);"),
                "replacement is too long",
            ),
            (
                "let w = \"w\"; for i in 0..10 { w += w; } replace(clip.text, \"\", w);".to_owned(),
                "result is too long",
            ),
            (
                "let w = \"w\"; loop { w += w; }".to_owned(),
                "result is too long",
            ),
            ("clip.text.to_chars();".to_owned(), "result is too long"),
            (
                "run(\"long\", \"\");".to_owned(),
                "the program's answer is too long",
            ),
            (
                "loop { run(\"slow\", \"\"); }".to_owned(),
                "its programs took too long",
            ),
            (
                "matches(\"a\", \"(\");".to_owned(),
                "a pattern is not valid",
            ),
            ("let a = []; a[5];".to_owned(), "past the end of a list"),
            ("let t = \"a\"; t[5];".to_owned(), "past the end of a text"),
        ] {
            let (_dir, mut s) = folder(&[("a.rhai", &format!("// use: copy\n{body}"))]);
            let runner = |name: &str, _: &str| {
                if name == "slow" {
                    thread::sleep(Duration::from_secs(5));
                    Ok(String::new())
                } else {
                    Ok("a".repeat(4 * 1024 * 1024 + 1))
                }
            };
            let input = "a".repeat(40 * 1024);
            let error = told(s.on_copy(clip(&input), ON, &runner, &Instant::now)).expect(why);
            assert!(error.contains(why), "{why}: {error}");
        }
        let (_dir, mut s) = folder(&[("a.rhai", "// use: copy\n")]);
        let error = told(copy(&mut s, &"a".repeat(4 * 1024 * 1024 + 1))).unwrap();
        assert!(error.contains("clip is too large for scripts"), "{error}");
    }

    #[test]
    fn a_folder_that_cannot_be_read_says_what_happens_to_the_clip() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("scripts"), "").unwrap();
        let mut s = Scripts::new(dir.path());
        let error = told(copy(&mut s, "a")).unwrap();
        assert!(error.contains("The clip was left unchanged."), "{error}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_that_could_not_be_read_is_tried_again_and_named_once() {
        let skip = "// use: copy\nskip();";
        let (dir, mut s) = folder(&[("skip.rhai", skip)]);
        let file = dir.path().join("scripts/skip.rhai");
        fs::remove_file(&file).unwrap();
        // Opens, but cannot be read, and root cannot either.
        std::os::unix::fs::symlink("/proc/self/mem", &file).unwrap();
        assert!(
            told(copy(&mut s, "a"))
                .unwrap()
                .contains("could not be read")
        );
        assert_eq!(copy(&mut s, "a").error, None);
        fs::remove_file(&file).unwrap();
        fs::write(&file, skip).unwrap();
        // As when another program lets go of a file: no size or time differs.
        s.loaded.as_mut().unwrap().seen = look(&s.folder).unwrap();
        assert_eq!(copy(&mut s, "a").outcome, Outcome::Skip);
    }

    #[test]
    fn a_name_that_ends_in_txt_is_listed_and_named() {
        let (_dir, mut s) = folder(&[
            ("a.rhai", "// use: copy\nclip.text = \"changed\";"),
            ("skip.RHAI.txt", "// use: copy\nskip();"),
            ("notes.txt", ""),
        ]);
        let ran = copy(&mut s, "a");
        assert_eq!(text(&ran), "changed");
        assert!(told(ran).unwrap().contains("ends in .rhai, not .rhai.txt"));
        let listed = s.list(ON).unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!((listed[1].used, listed[1].problem.is_some()), (None, true));
    }

    #[test]
    fn an_edit_of_the_same_length_counts_by_its_time() {
        let (dir, mut s) = folder(&[("a.rhai", "// use: copy\nclip.text += \"1\";")]);
        let file = dir.path().join("scripts/a.rhai");
        assert_eq!(text(&copy(&mut s, "")), "1");
        let before = fs::metadata(&file).unwrap().modified().unwrap();
        fs::write(&file, "// use: copy\nclip.text += \"2\";").unwrap();
        let edited = fs::File::options().write(true).open(&file).unwrap();
        edited
            .set_modified(before + Duration::from_secs(1))
            .unwrap();
        // It is another script, which nobody has said yes to.
        assert!(copy(&mut s, "").failed);
        say_yes(&mut s);
        assert_eq!(text(&copy(&mut s, "")), "2");
    }

    #[test]
    fn a_value_thrown_inside_a_function_is_not_quoted() {
        let (_dir, mut s) = folder(&[(
            "a.rhai",
            "// use: copy\nfn inner(t) { throw t; }\nfn outer(t) { inner(t) }\nouter(clip.text);",
        )]);
        let error = told(copy(&mut s, "hunter2")).unwrap();
        assert!(!error.contains("hunter2"), "{error}");
    }

    #[test]
    fn the_answer_says_whether_a_script_failed() {
        let stray = ("z.rhai", "no use");
        for (body, failed) in [("clip.text += \"b\";", false), ("nothing();", true)] {
            let script = format!("// use: copy\n{body}");
            let (_dir, mut s) = folder(&[("a.rhai", &script), stray]);
            assert_eq!(copy(&mut s, "a").failed, failed, "{body}");
        }
        let (_dir, mut s) = folder(&[
            ("a.rhai", "// use: copy\nnothing();"),
            ("b.rhai", "// use: copy\nskip();"),
        ]);
        assert!(copy(&mut s, "a").failed);
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("scripts"), "").unwrap();
        assert!(copy(&mut Scripts::new(dir.path()), "a").failed);
    }

    #[test]
    fn examples_in_the_docs_run() {
        let docs = include_str!("../../../docs/scripts.md").replace("\r\n", "\n");
        let (_, examples) = docs.split_once("\n## Examples\n").unwrap();
        let examples: Vec<&str> = examples
            .split("```rust\n")
            .skip(1)
            .map(|rest| rest.split_once("```").unwrap().0)
            .collect();
        let uses: Vec<Use> = examples.iter().map(|e| use_of(e).unwrap()).collect();
        for used in [Use::Copy, Use::Paste, Use::Demand] {
            assert!(uses.contains(&used), "{used:?}");
        }
        let sorts = |name: &str, input: &str| {
            assert_eq!(name, "sort");
            let mut lines: Vec<&str> = input.lines().collect();
            lines.sort_unstable();
            Ok(lines.join("\n"))
        };
        let mut results = Vec::new();
        for (example, used) in examples.iter().zip(uses) {
            let (_dir, mut s) = folder(&[("e.rhai", example)]);
            let input = match used {
                Use::Copy => "https://example.org/a?utm_source=y&b=1#c",
                Use::Paste => "done  \n\n",
                Use::Demand => "b\na",
            };
            let ran = match used {
                Use::Copy => s.on_copy(clip(input), ON, &sorts, &Instant::now),
                Use::Paste => s.on_paste(clip(input), ON, &sorts, &Instant::now),
                Use::Demand => s.on_demand("e", clip(input), ON, &sorts, &Instant::now),
            };
            assert_eq!(ran.error, None, "{example}");
            results.push(text(&ran).to_owned());
            // An image has no text, and no example may fail on it.
            let image = ScriptClip {
                text: None,
                ..clip("")
            };
            let ran = match used {
                Use::Copy => s.on_copy(image, ON, &sorts, &Instant::now),
                Use::Paste => s.on_paste(image, ON, &sorts, &Instant::now),
                Use::Demand => s.on_demand("e", image, ON, &sorts, &Instant::now),
            };
            assert_eq!(ran.error, None, "{example}");
            // Nor on a long one.
            let long = clip(&"a".repeat(70 * 1024));
            let ran = match used {
                Use::Copy => s.on_copy(long, ON, &sorts, &Instant::now),
                Use::Paste => s.on_paste(long, ON, &sorts, &Instant::now),
                Use::Demand => s.on_demand("e", long, ON, &sorts, &Instant::now),
            };
            assert_eq!(ran.error, None, "{example}");
        }
        for (link, want) in [
            ("https://x/a?utm_source=x", "https://x/a"),
            ("https://x/a?b=1&utm_source_platform=x", "https://x/a?b=1"),
            ("https://x/a?utm_a=1&utm_b=2#c", "https://x/a#c"),
        ] {
            let (_dir, mut s) = folder(&[("e.rhai", examples[1])]);
            assert_eq!(text(&copy(&mut s, link)), want);
        }
        for app in [
            "KeePassXC.exe",
            "1Password.exe",
            "org.keepassxc.keepassxc",
            "com.1password.1password",
        ] {
            let (_dir, mut s) = folder(&[("e.rhai", examples[0])]);
            let input = ScriptClip {
                app: Some(app.to_owned()),
                ..clip("a")
            };
            let ran = s.on_copy(input, ON, &no_programs, &Instant::now);
            assert_eq!(ran.outcome, Outcome::Skip, "{app}");
        }
        assert_eq!(
            results,
            [
                "https://example.org/a?utm_source=y&b=1#c",
                "https://example.org/a?b=1#c",
                "done",
                "a\nb",
            ]
        );
    }

    #[test]
    fn a_script_that_is_off_is_neither_run_nor_offered() {
        let (dir, mut s) = folder(&[
            ("a.rhai", "// use: copy\nclip.text = \"changed\";"),
            ("broken.rhai", "clip.text = ;"),
            ("d.rhai", "// use: demand\nclip.text = \"changed\";"),
        ]);
        let off = ["a".to_string(), "broken".into(), "d".into()];
        let switches = Switches { off: &off, ..ON };

        // Nor is there a question about it, whatever is in it.
        fs::write(dir.path().join("scripts/d.rhai"), "// use: demand\n").unwrap();
        let listed = s.list(switches).unwrap();
        assert!(listed.iter().all(|l| !l.on && l.question.is_none()));
        assert_eq!(listed[2].problem, None);
        let copied = s.on_copy(clip("kept"), switches, &no_programs, &Instant::now);
        assert_eq!((text(&copied), copied.error.as_ref()), ("kept", None));
        let asked = s.on_demand("d", clip("kept"), switches, &no_programs, &Instant::now);
        assert_eq!(asked.error, Some(Report(vec![Said::NoneToRun])));

        // A new name is a new script, and that is on.
        let at = dir.path().join("scripts");
        fs::rename(at.join("a.rhai"), at.join("b.rhai")).unwrap();
        say_yes(&mut s);
        let copied = s.on_copy(clip("kept"), switches, &no_programs, &Instant::now);
        assert_eq!(text(&copied), "changed");
    }

    #[test]
    fn every_reason_has_a_sentence_in_both_languages() {
        let line = Some(3);
        let faults = [
            Fault::Rename,
            Fault::Unreadable("denied".into()),
            Fault::TooMany,
            Fault::TooLarge,
            Fault::NotUtf8,
            Fault::NoUse,
            Fault::Mistake {
                line: None,
                engine: None,
            },
            Fault::Mistake { line, engine: None },
            Fault::Mistake {
                line,
                engine: Some("Expecting ';'".into()),
            },
            Fault::NoYes,
        ];
        let whys = [
            Why::Elevated,
            Why::ProgramsOff,
            Why::OutOfTime,
            Why::Operations,
            Why::Milliseconds("250".into()),
            Why::OperationLimit("1000".into()),
            Why::ClipTooLarge,
            Why::TextTooLong,
            Why::PatternTooLong,
            Why::TooManyGroups,
            Why::ReplacementTooLong,
            Why::ResultTooLong,
            Why::AnswerTooLong,
            Why::BadPattern,
            Why::ProgramsSlow,
            Why::NoFunction,
            Why::NoVariable,
            Why::WrongType,
            Why::DivisionByZero,
            Why::PastList,
            Why::PastText,
            Why::Unknown,
        ];
        let name = || String::from("a");
        let failed = |line| Said::Failed {
            name: name(),
            line,
            why: Why::Unknown,
        };
        let said = [
            Said::Off,
            Said::NoneToRun,
            Said::Folder("denied".into()),
            Said::DidNotRun {
                name: name(),
                fault: Fault::NoUse,
            },
            Said::Late(name()),
            failed(None),
            failed(line),
            Said::Left,
            Said::NoAnswer,
            Said::Emptied,
            Said::StillAtWork,
            Said::NotSent,
        ];
        // A new reason does not compile here until it has been put in a list above.
        for fault in &faults {
            match fault {
                Fault::Rename
                | Fault::Unreadable(_)
                | Fault::TooMany
                | Fault::TooLarge
                | Fault::NotUtf8
                | Fault::NoUse
                | Fault::Mistake { .. }
                | Fault::NoYes => {}
            }
        }
        for why in &whys {
            match why {
                Why::Program(_)
                | Why::Elevated
                | Why::ProgramsOff
                | Why::OutOfTime
                | Why::Operations
                | Why::Milliseconds(_)
                | Why::OperationLimit(_)
                | Why::ClipTooLarge
                | Why::TextTooLong
                | Why::PatternTooLong
                | Why::TooManyGroups
                | Why::ReplacementTooLong
                | Why::ResultTooLong
                | Why::AnswerTooLong
                | Why::BadPattern
                | Why::ProgramsSlow
                | Why::NoFunction
                | Why::NoVariable
                | Why::WrongType
                | Why::DivisionByZero
                | Why::PastList
                | Why::PastText
                | Why::Unknown => {}
            }
        }
        for said in &said {
            match said {
                Said::Off
                | Said::NoneToRun
                | Said::Folder(_)
                | Said::DidNotRun { .. }
                | Said::Late(_)
                | Said::Failed { .. }
                | Said::Left
                | Said::NoAnswer
                | Said::Emptied
                | Said::StillAtWork
                | Said::NotSent => {}
            }
        }
        let german = Lang::new("de", &[]);
        let in_both = |say: &dyn Fn(&Lang) -> String| {
            let (english, german) = (say(&en()), say(&german));
            for sentence in [&english, &german] {
                assert!(!sentence.contains(['{', '}']), "{sentence}");
                assert!(!sentence.contains("scripts."), "{sentence}");
            }
            // A German key that is missing gives the English sentence.
            assert_ne!(english, german);
        };
        for fault in &faults {
            in_both(&|lang| fault.sentence(lang));
        }
        for why in &whys {
            in_both(&|lang| why.sentence(lang));
        }
        for said in &said {
            in_both(&|lang| said.sentence(lang));
        }
        // What the engine says is quoted as it is.
        let quoted = faults[8].sentence(&german);
        assert!(quoted.contains("Expecting ';'"), "{quoted}");
    }
}
