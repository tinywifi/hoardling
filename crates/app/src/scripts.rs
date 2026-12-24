//! The person's scripts: files in the `scripts` folder inside the data folder.
//!
//! Nothing here starts a thread or a timer. The caller gives the time, and runs
//! every call on one thread that does not own the database.

use std::cell::RefCell;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use hoardling_core::script::{Outcome, Runner, Script, ScriptClip, ScriptError};

pub const MAX_FILE_BYTES: usize = 64 * 1024;
pub const MAX_SCRIPTS: usize = 32;
/// For all the scripts of one copy or paste. A script that has started is not
/// stopped, so the last one can go past this by its own limits.
pub const TOTAL_TIME: Duration = Duration::from_secs(10);
pub const IDLE: Duration = Duration::from_secs(2 * 60);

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
    /// `None` if the first line does not say it.
    pub used: Option<Use>,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Switches {
    pub scripts: bool,
    pub outside_programs: bool,
    /// Whether this process runs as administrator, not what the setting says.
    pub elevated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    pub outcome: Outcome,
    /// For the log and the person. It never holds clip text.
    pub error: Option<String>,
}

pub struct Scripts {
    folder: PathBuf,
    loaded: Option<Vec<Loaded>>,
    last_used: Option<Instant>,
}

struct Loaded {
    name: String,
    used: Option<Use>,
    script: Result<Script, String>,
}

impl Scripts {
    /// Reads nothing yet.
    pub fn new(data_folder: &Path) -> Scripts {
        Scripts {
            folder: data_folder.join("scripts"),
            loaded: None,
            last_used: None,
        }
    }

    /// Forgets what was read, so that the next use reads the files again.
    pub fn reload(&mut self) {
        self.loaded = None;
    }

    /// Reads the files now and gives them in the order in which they run.
    pub fn list(&mut self, now: Instant) -> Result<Vec<Listed>, String> {
        self.reload();
        self.last_used = Some(now);
        Ok(self
            .load()?
            .iter()
            .map(|s| Listed {
                name: s.name.clone(),
                used: s.used,
                problem: s.script.as_ref().err().cloned(),
            })
            .collect())
    }

    pub fn on_copy(
        &mut self,
        clip: ScriptClip,
        switches: Switches,
        runner: Runner<'_>,
        clock: &dyn Fn() -> Instant,
    ) -> Ran {
        self.run(Use::Copy, None, clip, switches, runner, clock)
    }

    pub fn on_paste(
        &mut self,
        clip: ScriptClip,
        switches: Switches,
        runner: Runner<'_>,
        clock: &dyn Fn() -> Instant,
    ) -> Ran {
        self.run(Use::Paste, None, clip, switches, runner, clock)
    }

    pub fn on_demand(
        &mut self,
        name: &str,
        clip: ScriptClip,
        switches: Switches,
        runner: Runner<'_>,
        clock: &dyn Fn() -> Instant,
    ) -> Ran {
        self.run(Use::Demand, Some(name), clip, switches, runner, clock)
    }

    /// When the caller should call [`Scripts::expire`], if at all.
    pub fn expiry(&self) -> Option<Instant> {
        self.loaded.as_ref()?;
        Some(self.last_used? + IDLE)
    }

    pub fn expire(&mut self, now: Instant) {
        if self.expiry().is_some_and(|at| now >= at) {
            self.loaded = None;
        }
    }

    fn run(
        &mut self,
        used: Use,
        only: Option<&str>,
        clip: ScriptClip,
        switches: Switches,
        runner: Runner<'_>,
        clock: &dyn Fn() -> Instant,
    ) -> Ran {
        if !switches.scripts {
            self.loaded = None;
            let error = only.map(|_| "Scripts are off. Turn them on in the settings.".to_owned());
            return unchanged(clip, error);
        }
        let start = clock();
        self.last_used = Some(start);
        let all = match self.load() {
            Ok(all) => all,
            Err(error) => return unchanged(clip, Some(error)),
        };
        let chosen: Vec<&Loaded> = all
            .iter()
            .filter(|s| s.used == Some(used) && only.is_none_or(|name| s.name == name))
            .collect();
        if chosen.is_empty() {
            let error = only.map(|_| {
                "There is no script with this name to run on demand. Choose one from the list."
                    .to_owned()
            });
            return unchanged(clip, error);
        }

        let allowed = switches.outside_programs && !switches.elevated;
        let late = || clock().saturating_duration_since(start) >= TOTAL_TIME;
        let mut current = clip.clone();
        let mut error = None;
        for loaded in chosen {
            let name = &loaded.name;
            if late() {
                error.get_or_insert_with(|| {
                    format!(
                        "The scripts took more than {} seconds together, so \"{name}\" and those \
                         after it did not run. Make them faster or use fewer.",
                        TOTAL_TIME.as_secs()
                    )
                });
                break;
            }
            let script = match &loaded.script {
                Ok(script) => script,
                Err(problem) => {
                    error
                        .get_or_insert_with(|| format!("Script \"{name}\" did not run. {problem}"));
                    continue;
                }
            };
            // What the runner said is safe to show; what a script throws is not.
            let failed = RefCell::new(None);
            let watched = |program: &str, input: &str| {
                let answer = if late() {
                    Err("the scripts ran out of time".to_owned())
                } else {
                    runner(program, input)
                };
                if let Err(e) = &answer {
                    *failed.borrow_mut() = Some(e.clone());
                }
                answer
            };
            let watched: Option<Runner<'_>> = if allowed { Some(&watched) } else { None };
            // After an error no change is kept, but the later scripts still run,
            // so that one which drops private copies can still do so.
            let input = if error.is_none() {
                current.clone()
            } else {
                clip.clone()
            };
            match script.run_with(input, watched) {
                Ok(Outcome::Keep(changed)) => current = changed,
                Ok(Outcome::Skip) => {
                    return Ran {
                        outcome: Outcome::Skip,
                        error,
                    };
                }
                Err(e) => {
                    error.get_or_insert_with(|| {
                        describe(name, &e, failed.into_inner().as_deref(), switches)
                    });
                }
            }
        }
        self.last_used = Some(clock());
        match error {
            None => Ran {
                outcome: Outcome::Keep(current),
                error: None,
            },
            Some(e) => unchanged(clip, Some(format!("{e} The clip was left unchanged."))),
        }
    }

    fn load(&mut self) -> Result<&[Loaded], String> {
        if self.loaded.is_none() {
            self.loaded = Some(read_folder(&self.folder).map_err(|e| {
                format!("The scripts folder could not be read ({e}). Check that you may open it.")
            })?);
        }
        Ok(self.loaded.as_deref().unwrap_or_default())
    }
}

fn unchanged(clip: ScriptClip, error: Option<String>) -> Ran {
    Ran {
        outcome: Outcome::Keep(clip),
        error,
    }
}

fn read_folder(folder: &Path) -> io::Result<Vec<Loaded>> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry?.path();
        let is_script = path
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("rhai"));
        // Anything but a file, a pipe for one, could block the read.
        if is_script && path.is_file() {
            let name = path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            files.push((name, path));
        }
    }
    files.sort_by_cached_key(|(name, path)| (name.to_lowercase(), path.clone()));
    Ok(files
        .into_iter()
        .enumerate()
        .map(|(at, (name, path))| read_script(name, &path, at < MAX_SCRIPTS))
        .collect())
}

fn read_script(name: String, path: &Path, within_count: bool) -> Loaded {
    let mut bytes = Vec::new();
    let read = fs::File::open(path).and_then(|f| {
        f.take(MAX_FILE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map(drop)
    });
    // The use is read even from a file that cannot run, so that a copy or a
    // paste can say that it did not.
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let used = use_of(text);
    let script = if let Err(e) = read {
        Err(format!(
            "The file could not be read ({e}). Check that you may open it."
        ))
    } else if !within_count {
        Err(format!(
            "Only the first {MAX_SCRIPTS} scripts run. Remove some."
        ))
    } else if bytes.len() > MAX_FILE_BYTES {
        Err(format!(
            "The file is larger than {} KiB. Make it shorter.",
            MAX_FILE_BYTES / 1024
        ))
    } else if std::str::from_utf8(&bytes).is_err() {
        Err("The file is not UTF-8 text. Save it as UTF-8.".to_owned())
    } else if used.is_none() {
        Err("The first line has to be // use: copy, // use: paste or // use: demand.".to_owned())
    } else {
        Script::compile(text).map_err(|e| format!("It has a mistake: {e}."))
    };
    Loaded { name, used, script }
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

/// The engine's messages can quote values from the clip, so none is passed on.
/// Each known one becomes a sentence of our own.
fn describe(
    name: &str,
    error: &ScriptError,
    program_failed: Option<&str>,
    switches: Switches,
) -> String {
    let message = error.message.as_str();
    let runtime = message.strip_prefix("Runtime error: ").unwrap_or(message);
    let why = if let Some(failed) = program_failed.filter(|f| *f == runtime) {
        failed.to_owned()
    } else if runtime == "scripts may not start programs" {
        if switches.elevated {
            "programs cannot be started while Hoardling runs as administrator".to_owned()
        } else {
            "it starts a program, and \"Let scripts start programs\" is off".to_owned()
        }
    } else if message.starts_with("time limit")
        || message.starts_with("limit of")
        || [
            "clip is too large for scripts",
            "text is too long for a pattern search",
            "pattern is too long",
            "pattern has too many groups",
            "replacement is too long",
            "result is too long",
            "the program's answer is too long",
        ]
        .contains(&runtime)
    {
        runtime.to_owned()
    } else {
        [
            ("bad pattern", "a pattern is not valid"),
            ("programs took more than", "its programs took too long"),
            (
                "Function not found",
                "it calls a function that does not exist, or with the wrong kind of value",
            ),
            ("Variable not found", "it uses a name that was never set"),
            ("Data type incorrect", "a value has the wrong type"),
            ("Division by zero", "it divides by zero"),
            ("Array index", "it reads past the end of a list"),
            ("String index", "it reads past the end of a text"),
        ]
        .iter()
        .find(|(start, _)| runtime.starts_with(start))
        .map_or("this step cannot be done", |(_, why)| why)
        .to_owned()
    };
    let at = error
        .line
        .map(|line| format!(" at line {line}"))
        .unwrap_or_default();
    format!("Script \"{name}\" failed{at}: {why}.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::thread;

    const ON: Switches = Switches {
        scripts: true,
        outside_programs: true,
        elevated: false,
    };

    fn folder(files: &[(&str, &str)]) -> (tempfile::TempDir, Scripts) {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("scripts")).unwrap();
        for (file, body) in files {
            fs::write(dir.path().join("scripts").join(file), body).unwrap();
        }
        let scripts = Scripts::new(dir.path());
        (dir, scripts)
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
        assert_eq!((text(&asked), asked.error.as_deref()), ("d", None));
        let asked = s.on_demand("10-A", clip(""), ON, &no_programs, &Instant::now);
        assert!(asked.error.unwrap().contains("no script with this name"));
        let names: Vec<String> = s
            .list(Instant::now())
            .unwrap()
            .into_iter()
            .map(|l| l.name)
            .collect();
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
        assert_eq!((text(&ran), ran.error.as_deref()), ("kept", None));
        assert!(s.loaded.is_none());
        let ran = s.on_demand("a", clip("kept"), off, &no_programs, &Instant::now);
        assert!(ran.error.unwrap().contains("Scripts are off"));
    }

    #[test]
    fn no_folder_is_no_scripts() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Scripts::new(dir.path());
        assert_eq!(s.list(Instant::now()), Ok(Vec::new()));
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
        let error = ran.error.unwrap();
        assert!(error.contains("\"2 bad\" failed at line 3"), "{error}");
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
            let error = ran.error.expect(body);
            assert!(!error.contains("hunter2"), "{body}: {error}");
        }
    }

    #[test]
    fn known_failures_say_why() {
        for (body, why) in [
            // Which of the two limits comes first depends on the machine.
            ("loop { }", "limit"),
            ("nothing();", "function that does not exist"),
            ("x = 1;", "never set"),
            ("clip.text = 1;", "wrong type"),
            ("1 / 0;", "divides by zero"),
            ("matches(\"a\", \"(\");", "pattern is not valid"),
        ] {
            let (_dir, mut s) = folder(&[("a.rhai", &format!("// use: copy\n{body}"))]);
            let error = copy(&mut s, "a").error.expect(body);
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
        assert!(ran.error.unwrap().contains("\"1\""));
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
        let listed = s.list(Instant::now()).unwrap();
        let problems: Vec<(&str, Option<Use>, &str)> = listed
            .iter()
            .map(|l| (l.name.as_str(), l.used, l.problem.as_deref().unwrap()))
            .collect();
        assert_eq!(problems.len(), 4);
        assert!(problems[0].2.contains("line 2"), "{problems:?}");
        assert_eq!(problems[0].1, Some(Use::Paste));
        assert!(problems[1].2.contains("larger than 64 KiB"));
        assert!(problems[2].2.contains("UTF-8"));
        assert!(problems[3].2.contains("first line"));
        assert_eq!(problems[3].1, None);
        assert!(copy(&mut s, "a").error.unwrap().contains("\"large\""));
    }

    #[test]
    fn only_so_many_scripts_run() {
        let names: Vec<String> = (0..=MAX_SCRIPTS).map(|i| format!("{i:03}.rhai")).collect();
        let files: Vec<(&str, &str)> = names
            .iter()
            .map(|n| (n.as_str(), "// use: copy\n"))
            .collect();
        let (_dir, mut s) = folder(&files);
        let listed = s.list(Instant::now()).unwrap();
        assert_eq!(listed.iter().filter(|l| l.problem.is_none()).count(), 32);
        assert!(listed[32].problem.as_deref().unwrap().contains("first 32"));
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
            let error = ran.error.unwrap();
            assert!(error.contains(why), "{error}");
        }
    }

    #[test]
    fn a_program_failure_says_what_the_runner_said() {
        let (_dir, mut s) = folder(&[("a.rhai", "// use: copy\nrun(\"x\", clip.text);")]);
        let fails = |_: &str, _: &str| Err("the program failed with exit code 3".to_owned());
        let ran = s.on_copy(clip("a"), ON, &fails, &Instant::now);
        assert!(ran.error.unwrap().contains("exit code 3"));
    }

    #[test]
    fn one_copy_has_a_total_time() {
        let (_dir, mut s) = folder(&[
            ("1.rhai", "// use: copy\nclip.text = run(\"x\", \"\");"),
            ("2.rhai", "// use: copy\nskip();"),
        ]);
        let now = std::cell::Cell::new(Instant::now());
        let slow = |_: &str, _: &str| {
            now.set(now.get() + TOTAL_TIME);
            Ok("late".to_owned())
        };
        let ran = s.on_copy(clip("a"), ON, &slow, &|| now.get());
        assert_eq!(text(&ran), "a");
        assert!(ran.error.unwrap().contains("\"2\""));
    }

    #[test]
    fn engine_is_gone_after_two_minutes() {
        let (dir, mut s) = folder(&[("a.rhai", "// use: copy\nclip.text = \"old\";")]);
        assert_eq!(s.expiry(), None);
        let start = Instant::now();
        s.on_copy(clip("a"), ON, &no_programs, &|| start);
        fs::write(
            dir.path().join("scripts/a.rhai"),
            "// use: copy\nclip.text = \"new\";",
        )
        .unwrap();
        // A copy does not look at the folder again.
        assert_eq!(text(&copy(&mut s, "a")), "old");
        let at = s.expiry().unwrap();
        s.expire(at - Duration::from_secs(1));
        assert!(s.loaded.is_some());
        s.expire(at);
        assert!(s.loaded.is_none() && s.expiry().is_none());
        assert_eq!(text(&copy(&mut s, "a")), "new");
    }

    #[test]
    fn copies_keep_their_order_while_a_program_runs() {
        let (_dir, mut s) = folder(&[(
            "a.rhai",
            "// use: copy\nif clip.text == \"first\" { clip.text = run(\"slow\", clip.text); }",
        )]);
        // As the app does it: one thread owns the scripts and takes copies in turn.
        let (copies, inbox) = mpsc::channel();
        let (done, results) = mpsc::channel();
        let worker = thread::spawn(move || {
            let slow = |_: &str, input: &str| {
                thread::sleep(Duration::from_millis(200));
                Ok(input.to_owned())
            };
            for input in inbox {
                let ran = s.on_copy(input, ON, &slow, &Instant::now);
                done.send(ran).unwrap();
            }
        });
        for input in ["first", "second", "third"] {
            copies.send(clip(input)).unwrap();
        }
        // The thread that sends is free while the program runs.
        assert!(results.try_recv().is_err());
        drop(copies);
        let order: Vec<String> = results.iter().map(|r| text(&r).to_owned()).collect();
        assert_eq!(order, ["first", "second", "third"]);
        worker.join().unwrap();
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
                Use::Copy => "https://example.org/a?utm_source=x",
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
        }
        assert_eq!(
            results,
            [
                "https://example.org/a?utm_source=x",
                "https://example.org/a",
                "done",
                "a\nb",
            ]
        );
    }
}
