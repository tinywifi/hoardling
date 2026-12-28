//! The thread that runs the person's scripts. It starts with the first work for it. After two minutes
//! without any it ends, and the engine goes with it.

use crate::lang::Lang;
use crate::log;
use crate::notice_queue::Cause;
use crate::programs::{Program, Programs};
use crate::scripts::{Ran, Report, Said, Scripts, Switches, Use, Uses};
use crate::settings::Settings;
use crate::view::Call;
use crate::worker::now_ms;
use blake3::Hash;
use hoardling_core::script::{Outcome, STACK, ScriptClip};
use std::collections::{HashSet, VecDeque};
use std::io;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

const IDLE: Duration = Duration::from_secs(2 * 60);
/// How many of the last messages the person can read again.
const MOST_MESSAGES: usize = 50;

type Work = Box<dyn FnOnce(&mut Scripts) + Send>;

pub struct ScriptThread {
    data_folder: PathBuf,
    elevated: bool,
    idle: Duration,
    allowed: Mutex<Arc<Allowed>>,
    uses: Mutex<Uses>,
    /// `None` while there is no thread.
    queue: Mutex<Option<Sender<Work>>>,
    /// With the time, the newest one last.
    messages: Mutex<VecDeque<(i64, Report)>>,
    /// `Scripts::named` while there is no thread.
    named: Mutex<HashSet<Hash>>,
}

/// What the settings say.
#[derive(Default)]
struct Allowed {
    scripts: bool,
    outside_programs: bool,
    programs: Vec<Program>,
    off: Vec<String>,
}

/// A question to the scripts about one clip. Once it is dropped, no further script and no program gets
/// the clip any more, and a program that runs is ended.
pub struct Asked {
    pub(crate) ran: Receiver<Ran>,
    scripts: Arc<ScriptThread>,
    _wanted: Arc<()>,
}

impl Asked {
    /// `None` while the scripts are still at work.
    pub fn answer(&self, within: Duration) -> Option<Ran> {
        match self.ran.recv_timeout(within) {
            Ok(ran) => Some(ran),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(self.no_answer()),
        }
    }

    /// For whoever does not wait any longer. The clip stays as it is, which is not the one in here.
    pub fn no_answer(&self) -> Ran {
        let error = Report(vec![Said::NoAnswer, Said::Left]);
        self.keep(&error);
        Ran {
            outcome: Outcome::Keep(ScriptClip::default()),
            error: Some(error),
            failed: true,
            unread: false,
        }
    }

    /// See `ScriptThread::keep`.
    pub fn keep(&self, report: &Report) {
        self.scripts.keep(report);
    }
}

/// Tells the person what a run had to say.
pub(crate) fn told(report: Report) -> Call {
    Box::new(move |view| view.tell(Cause::Script, &report.sentence(&view.lang())))
}

impl ScriptThread {
    /// Nothing is allowed until `allow`. `elevated` is what `instance::elevated` says.
    pub fn new(data_folder: &Path, elevated: bool) -> ScriptThread {
        ScriptThread {
            data_folder: data_folder.to_path_buf(),
            elevated,
            idle: IDLE,
            allowed: Mutex::default(),
            uses: Mutex::default(),
            queue: Mutex::default(),
            messages: Mutex::default(),
            named: Mutex::default(),
        }
    }

    /// Also counts for what is waiting.
    pub fn allow(&self, settings: &Settings) {
        let program = |one: &crate::settings::Program| Program {
            name: one.name.clone(),
            path: PathBuf::from(&one.path),
            args: one.args.clone(),
        };
        *lock(&self.allowed) = Arc::new(Allowed {
            scripts: settings.scripts,
            outside_programs: settings.outside_programs,
            programs: settings.programs.iter().map(program).collect(),
            off: settings.scripts_off.clone(),
        });
    }

    /// Whether there is a script to ask about this. Starts nothing.
    pub fn has_any(&self, used: Use) -> bool {
        let allowed = self.allowed();
        allowed.scripts && lock(&self.uses).has(&self.data_folder, used, &allowed.off)
    }

    /// A program gets the clip only once it is `settled`, since until then it can turn out to be private.
    pub fn on_copy(self: &Arc<Self>, clip: ScriptClip, settled: Instant) -> Asked {
        self.ask(Use::Copy, clip, Some(settled))
    }

    /// About a clip as it would be pasted.
    pub fn on_paste(self: &Arc<Self>, clip: ScriptClip) -> Asked {
        self.ask(Use::Paste, clip, None)
    }

    fn ask(self: &Arc<Self>, used: Use, clip: ScriptClip, settled: Option<Instant>) -> Asked {
        let (answer, ran) = mpsc::channel();
        let wanted = Arc::new(());
        let (this, is_wanted) = (self.clone(), Arc::downgrade(&wanted));
        // An error is in the log, and the answer to the question is that there is none.
        let _ = self.give(move |scripts| {
            if is_wanted.strong_count() > 0 {
                let _ = answer.send(this.run(scripts, used, "", clip, &is_wanted, settled));
            }
        });
        Asked {
            ran,
            scripts: self.clone(),
            _wanted: wanted,
        }
    }

    /// Runs the scripts for this use, or for `Use::Demand` the one with this name. Only for `work` that
    /// was given to this thread.
    pub fn run(
        &self,
        scripts: &mut Scripts,
        used: Use,
        name: &str,
        clip: ScriptClip,
        wanted: &Weak<()>,
        settled: Option<Instant>,
    ) -> Ran {
        let allowed = self.allowed();
        scripts.wanted = Some(wanted.clone());
        let mut programs = Programs::new(&allowed.programs);
        programs.wanted = Some(wanted.clone());
        let runner = |program: &str, text: &str| {
            if let Some(at) = settled {
                thread::sleep(at.saturating_duration_since(Instant::now()));
            }
            if wanted.strong_count() == 0 {
                return Err("nobody waits for this clip any more".into());
            }
            programs.run(program, text).map_err(|e| e.to_string())
        };
        let switches = Switches {
            scripts: allowed.scripts,
            outside_programs: allowed.outside_programs,
            elevated: self.elevated,
            off: &allowed.off,
        };
        let ran = match used {
            Use::Copy => scripts.on_copy(clip, switches, &runner, &Instant::now),
            Use::Paste => scripts.on_paste(clip, switches, &runner, &Instant::now),
            Use::Demand => scripts.on_demand(name, clip, switches, &runner, &Instant::now),
        };
        if wanted.strong_count() > 0
            && let Some(report) = &ran.error
        {
            self.keep(report);
        }
        ran
    }

    /// Puts what a run has to tell into the log and the list of messages.
    pub fn keep(&self, report: &Report) {
        log::note("scripts", &report.sentence(&Lang::new("en", &[])));
        let mut messages = lock(&self.messages);
        if messages.len() == MOST_MESSAGES {
            messages.pop_front();
        }
        messages.push_back((now_ms(), report.clone()));
    }

    /// The newest one first.
    pub fn messages(&self) -> Vec<(i64, Report)> {
        lock(&self.messages).iter().rev().cloned().collect()
    }

    /// Does the work after what was given before it.
    pub fn give(
        self: &Arc<Self>,
        work: impl FnOnce(&mut Scripts) + Send + 'static,
    ) -> io::Result<()> {
        let mut queue = lock(&self.queue);
        let mut work: Work = Box::new(work);
        if let Some(sender) = &*queue {
            match sender.send(work) {
                Ok(()) => return Ok(()),
                Err(e) => work = e.0,
            }
        }
        let (sender, receiver) = mpsc::channel();
        let this = self.clone();
        let thread = thread::Builder::new()
            .name("scripts".into())
            .stack_size(STACK);
        if let Err(e) = thread.spawn(move || this.work(&receiver)) {
            *queue = None;
            log::note("scripts", &format!("the thread did not start: {e}"));
            return Err(e);
        }
        let _ = sender.send(work);
        *queue = Some(sender);
        Ok(())
    }

    fn work(&self, queue: &Receiver<Work>) {
        let mut scripts = Scripts::new(&self.data_folder);
        scripts.named = mem::take(&mut lock(&self.named));
        loop {
            let work = queue.recv_timeout(self.idle).ok().or_else(|| {
                // Work can have come right before nobody can send any more.
                let mut sender = lock(&self.queue);
                let last = queue.try_recv().ok();
                if last.is_none() {
                    *lock(&self.named) = mem::take(&mut scripts.named);
                    *sender = None;
                }
                last
            });
            match work {
                Some(work) => work(&mut scripts),
                None => break,
            }
        }
    }

    fn allowed(&self) -> Arc<Allowed> {
        lock(&self.allowed).clone()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::scripts::tests::say_yes;
    use std::fs;

    const PATIENCE: Duration = Duration::from_secs(20);

    fn on() -> Settings {
        Settings {
            scripts: true,
            ..Settings::default()
        }
    }

    pub(crate) fn with_scripts(
        dir: &Path,
        files: &[(&str, &str)],
        settings: &Settings,
    ) -> ScriptThread {
        fs::create_dir(dir.join("scripts")).unwrap();
        for (name, body) in files {
            fs::write(dir.join("scripts").join(name), body).unwrap();
        }
        say_yes(&mut Scripts::new(dir));
        let thread = ScriptThread::new(dir, false);
        thread.allow(settings);
        thread
    }

    fn clip(text: &str) -> ScriptClip {
        ScriptClip {
            text: Some(text.into()),
            ..ScriptClip::default()
        }
    }

    fn text(ran: Ran) -> String {
        match ran.outcome {
            Outcome::Keep(clip) => clip.text.unwrap(),
            Outcome::Skip => panic!("skipped"),
        }
    }

    fn is_running(thread: &ScriptThread) -> bool {
        lock(&thread.queue).is_some()
    }

    #[test]
    fn nothing_starts_without_a_script_that_is_on() {
        let dir = tempfile::tempdir().unwrap();
        let nothing = Arc::new(ScriptThread::new(dir.path(), false));
        nothing.allow(&on());
        assert!(!nothing.has_any(Use::Copy));

        let files = [("a.rhai", "// use: copy\nskip();")];
        let made = Arc::new(with_scripts(dir.path(), &files, &Settings::default()));
        assert!(!made.has_any(Use::Copy));
        made.allow(&Settings {
            scripts_off: vec!["a".into()],
            ..on()
        });
        assert!(!made.has_any(Use::Copy));
        assert!(!is_running(&made) && !is_running(&nothing));

        made.allow(&on());
        assert!(made.has_any(Use::Copy));
        let asked = made.on_copy(clip("a"), Instant::now());
        assert_eq!(asked.answer(PATIENCE).unwrap().outcome, Outcome::Skip);
    }

    #[test]
    fn only_scripts_for_the_same_use_are_asked() {
        let dir = tempfile::tempdir().unwrap();
        let files = [("a.rhai", "\u{feff}// use: copy\n")];
        let made = with_scripts(dir.path(), &files, &on());
        let asked = || [Use::Copy, Use::Paste, Use::Demand].map(|used| made.has_any(used));
        for _ in 0..2 {
            assert_eq!(asked(), [true, false, false]);
        }
        // One that does not say its use is named by the next run, whatever that is for.
        let folder = dir.path().join("scripts");
        fs::write(folder.join("b.rhai"), "// use: cpoy\n").unwrap();
        assert!(made.has_any(Use::Paste));
        assert_eq!(asked(), [true, false, false]);
        fs::write(folder.join("b.rhai"), "// use: paste\n").unwrap();
        assert_eq!(asked(), [true, true, false]);

        fs::remove_dir_all(&folder).unwrap();
        assert_eq!(asked(), [false; 3]);
        // The run says that the folder cannot be read.
        fs::write(&folder, "").unwrap();
        assert_eq!(asked(), [true; 3]);
    }

    #[test]
    fn engine_is_gone_after_two_minutes() {
        assert_eq!(IDLE, Duration::from_secs(120));
        let dir = tempfile::tempdir().unwrap();
        let files = [("a.rhai", "// use: copy\nclip.text += \"!\";")];
        let mut made = with_scripts(dir.path(), &files, &on());
        made.idle = Duration::from_millis(100);
        let made = Arc::new(made);
        for _ in 0..2 {
            let asked = made.on_copy(clip("a"), Instant::now());
            assert_eq!(text(asked.answer(PATIENCE).unwrap()), "a!");
            drop(asked);
            let start = Instant::now();
            // The thread holds the other one, and with it the engine.
            while is_running(&made) || Arc::strong_count(&made) > 1 {
                assert!(start.elapsed() < PATIENCE, "the thread is still there");
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    #[test]
    fn a_script_without_a_yes_is_named_once_also_by_the_next_thread() {
        let dir = tempfile::tempdir().unwrap();
        let mut made = with_scripts(dir.path(), &[], &on());
        made.idle = Duration::from_millis(100);
        let made = Arc::new(made);
        fs::write(dir.path().join("scripts/a.rhai"), "// use: copy\nskip();").unwrap();
        for _ in 0..2 {
            assert!(made.has_any(Use::Copy));
            let asked = made.on_copy(clip("a"), Instant::now());
            assert_eq!(text(asked.answer(PATIENCE).unwrap()), "a");
            let start = Instant::now();
            while is_running(&made) {
                assert!(start.elapsed() < PATIENCE, "the thread is still there");
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(made.messages().len(), 1);
        }
    }

    #[test]
    fn a_run_goes_on_with_no_script_once_nobody_waits() {
        let dir = tempfile::tempdir().unwrap();
        let files = [("a.rhai", "// use: copy\nclip.text += \"!\";")];
        let made = Arc::new(with_scripts(dir.path(), &files, &on()));
        let asked = |wanted: Weak<()>| {
            let (this, (answer, ran)) = (made.clone(), mpsc::channel());
            made.give(move |scripts| {
                let ran = this.run(scripts, Use::Copy, "", clip("a"), &wanted, None);
                answer.send(ran).unwrap();
            })
            .unwrap();
            text(ran.recv_timeout(PATIENCE).unwrap())
        };
        assert_eq!(asked(Weak::new()), "a");
        let wanted = Arc::new(());
        assert_eq!(asked(Arc::downgrade(&wanted)), "a!");
    }

    #[test]
    fn lists_in_lists_fit_on_the_stack() {
        let dir = tempfile::tempdir().unwrap();
        let list = format!("{}a{}", "[".repeat(12), "]".repeat(12));
        let script = format!(
            "// use: copy\nlet a = 1; for i in 0..60 {{ a = {list}; }}\n\
             if a == a {{ clip.text = `${{a}}`; }}"
        );
        let made = Arc::new(with_scripts(dir.path(), &[("a.rhai", &script)], &on()));
        let asked = made.on_copy(clip("a"), Instant::now());
        assert_eq!(text(asked.answer(PATIENCE).unwrap()).len(), 1441);
    }

    #[test]
    fn a_thread_that_broke_off_is_an_answer_and_the_next_one_starts() {
        let dir = tempfile::tempdir().unwrap();
        let files = [("a.rhai", "// use: copy\nclip.text += \"!\";")];
        let made = Arc::new(with_scripts(dir.path(), &files, &on()));
        made.give(|_| panic!("on purpose")).unwrap();
        let asked = made.on_copy(clip("a"), Instant::now());
        let ran = asked.answer(PATIENCE).unwrap();
        // Whichever of the two came first.
        assert!(!ran.failed && text(ran) == "a!" || !made.messages().is_empty());
        let asked = made.on_copy(clip("a"), Instant::now());
        assert_eq!(text(asked.answer(PATIENCE).unwrap()), "a!");
    }

    #[test]
    fn an_error_is_kept_with_its_line_and_without_the_text() {
        let dir = tempfile::tempdir().unwrap();
        let files = [("a.rhai", "// use: paste\nlet a = 1;\nthrow clip.text;")];
        let made = Arc::new(with_scripts(dir.path(), &files, &on()));
        let asked = made.on_paste(clip("hunter2"));
        let ran = asked.answer(PATIENCE).unwrap();
        assert!(ran.failed);
        assert_eq!(text(ran), "hunter2");
        let messages = made.messages();
        let said = messages[0].1.sentence(&Lang::new("en", &[]));
        assert!(said.contains("“a” failed at line 3"), "{said}");
        assert!(!said.contains("hunter2"), "{said}");
    }

    #[cfg(unix)]
    mod with_a_program {
        use super::*;

        /// Its program leaves a file behind, and writes what it got.
        fn with_program(dir: &Path, elevated: bool, outside_programs: bool) -> Arc<ScriptThread> {
            let settings = Settings {
                outside_programs,
                programs: vec![crate::settings::Program {
                    name: "p".into(),
                    path: "/bin/sh".into(),
                    args: ["-c", "touch \"$0\"; tr a-z A-Z"]
                        .map(String::from)
                        .into_iter()
                        .chain([dir.join("started").to_string_lossy().into_owned()])
                        .collect(),
                }],
                ..on()
            };
            let files = [("a.rhai", "// use: copy\nclip.text = run(\"p\", clip.text);")];
            let mut made = with_scripts(dir, &files, &settings);
            made.elevated = elevated;
            Arc::new(made)
        }

        #[test]
        fn no_program_starts_when_switched_off_or_elevated() {
            for (elevated, allowed) in [(false, false), (true, true)] {
                let dir = tempfile::tempdir().unwrap();
                let made = with_program(dir.path(), elevated, allowed);
                let asked = made.on_copy(clip("a"), Instant::now());
                let ran = asked.answer(PATIENCE).unwrap();
                assert!(ran.failed);
                assert_eq!(text(ran), "a");
                assert!(!dir.path().join("started").exists());
            }
        }

        #[test]
        fn a_program_gets_a_copy_only_once_it_cannot_be_marked_private_any_more() {
            let dir = tempfile::tempdir().unwrap();
            let made = with_program(dir.path(), false, true);
            let settled = Instant::now() + Duration::from_millis(300);
            let asked = made.on_copy(clip("a"), settled);
            assert_eq!(text(asked.answer(PATIENCE).unwrap()), "A");
            assert!(Instant::now() >= settled);
            fs::remove_file(dir.path().join("started")).unwrap();

            let settled = Instant::now() + Duration::from_millis(300);
            let asked = made.on_copy(clip("secret"), settled);
            thread::sleep(Duration::from_millis(50));
            drop(asked);
            let (done, ended) = mpsc::channel();
            made.give(move |_| done.send(()).unwrap()).unwrap();
            ended.recv_timeout(PATIENCE).unwrap();
            assert!(!dir.path().join("started").exists());
            // Nobody asked any more, so nobody has to be told.
            assert!(made.messages().is_empty());
        }
    }
}
