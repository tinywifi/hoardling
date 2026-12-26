mod orders;

pub use orders::{Line, Order, Stored, What};

use crate::recording::Recording;
use crate::worker::Job;
use hoardling_core::{Format, Source, Wanted};
use hoardling_sys::{Clipboard, Error, Pasted, Target};
use std::cell::{Cell, RefCell};
use std::mem;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use std::{io, thread};

const TRIES: u32 = 5;
const PAUSE: Duration = Duration::from_millis(10);
// The longest wait for a copy that may be unfinished: .NET on Windows promises it first and delivers
// it 1 to 15 ms later, or after about 90 ms if it is a large picture or the first one. A read after
// that still waits until the program answers before it opens the clipboard.
const SETTLE: Duration = Duration::from_millis(50);
// A call that took this long has waited for the other program itself.
const LONG: Duration = Duration::from_secs(1);

// After this long the person has gone on to something else.
const LATEST: Duration = Duration::from_secs(2);

/// When a clip was chosen, and whether that was in our window, which hides for it.
#[derive(Debug, Clone, Copy)]
pub struct Chosen {
    pub at: Instant,
    pub here: bool,
}

/// The app that a clip was chosen for, and when.
#[derive(Clone)]
pub struct Aim {
    pub target: Option<Target>,
    pub at: Instant,
    /// Our window was in front. Otherwise the app itself was, and it is not brought back there.
    pub here: bool,
    /// `Shared::openings` by then.
    opening: u64,
    /// `Shared::histories` by then.
    history: u64,
}

enum Request {
    /// With `Shared::pauses` at that time.
    Read(u64),
    Paste(Box<Order>, Aim),
    Forget,
    /// Whether the main thread waits for it.
    Stop(bool),
}

pub enum Done {
    Pasted(Pasted, Chosen),
    /// Nothing was typed, because that needs the permission that a paste needs, too. With a sentence
    /// for the person.
    NotAllowed(String, Chosen),
    /// Not everything went as it should, for another reason. With a sentence for the person.
    Failed(String, Chosen),
    /// All went well, and this is worth a word.
    Remark(String),
    NotRead(Error),
    /// A change was looked at, and no copy came out of it.
    NoCopy {
        /// Its number, from before the read.
        change: i64,
        /// It is what we wrote ourselves.
        own: bool,
        /// What to say if a rule kept the copy from being read.
        rule: Option<String>,
    },
}

/// The thread that reads and writes the system clipboard. It is apart from the history, so that
/// a copy made during a long import is not lost, and a program that is slow to hand over its
/// copy does not hold up a search.
pub struct Requests {
    queue: Sender<Request>,
    shared: Arc<Shared>,
}

struct Shared {
    read_waits: AtomicBool,
    /// How often a pause has begun or ended, so an odd number means that recording is paused.
    pauses: AtomicU64,
    /// How often the window has been opened.
    openings: AtomicU64,
    /// How often another history has taken the place of the one before.
    histories: AtomicU64,
    recording: Mutex<Arc<Recording>>,
    /// The number of the last copy that is done with. Two reads can find the same one, and only the
    /// first of them counts.
    handled: Mutex<i64>,
    /// No event has come since the pause. What is on the clipboard can then be from the pause, even if
    /// its number is a new one: on Windows it may rise when a program delivers what it has promised.
    quiet_since_pause: AtomicBool,
}

impl Shared {
    /// The key of the reason if what was chosen is not wanted there any more. A copy still is when
    /// the window has been opened again.
    fn gone_on(&self, aim: &Aim, copies: bool) -> Option<&'static str> {
        if self.histories.load(Ordering::SeqCst) != aim.history {
            Some("other-history")
        } else if !copies && self.openings.load(Ordering::SeqCst) != aim.opening {
            Some("moved")
        } else {
            None
        }
    }
}

impl Requests {
    /// One read is enough for several changes, since it sees what is there by then. During a pause
    /// it does nothing.
    pub fn read(&self) {
        let pauses = self.shared.pauses.load(Ordering::SeqCst);
        if !pauses.is_multiple_of(2) {
            return;
        }
        self.shared.quiet_since_pause.store(false, Ordering::SeqCst);
        if !self.shared.read_waits.swap(true, Ordering::SeqCst) {
            let _ = self.queue.send(Request::Read(pauses));
        }
    }

    /// Comes when the recording stops. What has not been read to its end by now is dropped, since
    /// the clipboard can already hold something that was copied during the pause.
    pub fn pause(&self) {
        self.shared.pauses.fetch_or(1, Ordering::SeqCst);
        // The one that waits is worthless, so the next copy asks again.
        self.shared.read_waits.store(false, Ordering::SeqCst);
    }

    /// Comes when the recording goes on. `number` is that of the last change during the pause, which
    /// no later read may take for a new copy.
    pub fn resume(&self, number: i64, recording: Arc<Recording>) {
        *lock(&self.shared.recording) = recording;
        let mut handled = lock(&self.shared.handled);
        // Only the UI thread changes it.
        let pauses = self.shared.pauses.load(Ordering::SeqCst);
        if pauses % 2 == 1 {
            *handled = number;
            self.shared.quiet_since_pause.store(true, Ordering::SeqCst);
            self.shared.pauses.store(pauses + 1, Ordering::SeqCst);
        }
    }

    /// For the reads that begin from now on.
    pub fn set_recording(&self, recording: Arc<Recording>) {
        *lock(&self.shared.recording) = recording;
    }

    /// Comes when the window opens. A paste that is still on its way would take the keyboard from
    /// it, so it is only told of.
    pub fn opened(&self) {
        self.shared.openings.fetch_add(1, Ordering::SeqCst);
    }

    /// Comes when another history takes the place of this one, before anything is read from it. The
    /// orders that are under way have the numbers of clips, which are other clips there.
    pub fn forget(&self) {
        self.shared.histories.fetch_add(1, Ordering::SeqCst);
        let _ = self.queue.send(Request::Forget);
    }

    /// For a clip that is chosen now.
    pub fn aim(&self, target: Option<Target>, here: bool) -> Aim {
        Aim {
            target,
            at: Instant::now(),
            here,
            opening: self.shared.openings.load(Ordering::SeqCst),
            history: self.shared.histories.load(Ordering::SeqCst),
        }
    }

    /// The window was opened to ask something about this clip.
    pub fn opened_for(&self, aim: &mut Aim) {
        aim.opening = self.shared.openings.load(Ordering::SeqCst);
    }

    /// The key of the reason if the window was opened again since, or another history.
    pub fn gone_on(&self, aim: &Aim) -> Option<&'static str> {
        self.shared.gone_on(aim, false)
    }

    pub fn paste(&self, order: Order, aim: Aim) {
        let _ = self.queue.send(Request::Paste(Box::new(order), aim));
    }

    /// Ends this thread and then the worker, once both have done what they were given before. Only a
    /// paste ends on its way, since it can take minutes and types into another program.
    /// `main_waits` says that the main thread does nothing else until then.
    pub fn stop(&self, main_waits: bool) {
        self.opened();
        let _ = self.queue.send(Request::Stop(main_waits));
    }
}

/// Copies go to the worker as jobs. `done` is called on the new thread.
pub fn spawn(
    clipboard: Box<dyn Clipboard>,
    recording: Arc<Recording>,
    jobs: Sender<Job>,
    done: impl Fn(Done) + Send + 'static,
) -> io::Result<Requests> {
    let (send, queue) = mpsc::channel();
    let shared = Arc::new(Shared {
        read_waits: AtomicBool::default(),
        pauses: AtomicU64::default(),
        openings: AtomicU64::default(),
        histories: AtomicU64::default(),
        recording: Mutex::new(recording),
        handled: Mutex::default(),
        quiet_since_pause: AtomicBool::default(),
    });
    let turn = Turn {
        clipboard,
        shared: shared.clone(),
        jobs,
        done,
        looked_at: Cell::default(),
        text: RefCell::default(),
        taken: Cell::default(),
    };
    thread::Builder::new()
        .name("clipboard".into())
        .spawn(move || turn.run(&queue))?;
    Ok(Requests {
        queue: send,
        shared,
    })
}

/// What the thread needs for each request.
struct Turn<F> {
    clipboard: Box<dyn Clipboard>,
    shared: Arc<Shared>,
    jobs: Sender<Job>,
    done: F,
    /// The number of a change that has been looked at without getting a copy out of it, or that we
    /// made ourselves. An event can still come for it.
    looked_at: Cell<i64>,
    /// What a template puts in for the clipboard while that holds our own copy. `None` when there is
    /// too much of it.
    text: RefCell<Option<String>>,
    /// When the program that got the last paste has had its time to take it.
    taken: Cell<Option<Instant>>,
}

impl<F: Fn(Done)> Turn<F> {
    fn run(self, queue: &Receiver<Request>) {
        // What was there before us is not ours to record.
        self.looked_at.set(self.clipboard.number());
        for request in queue {
            match request {
                Request::Read(pauses) => {
                    self.settle();
                    self.shared.read_waits.store(false, Ordering::SeqCst);
                    self.read(pauses, false);
                }
                Request::Paste(order, aim) => {
                    let done = self.carry_out(&order, &aim);
                    (self.done)(done);
                }
                Request::Forget => {
                    self.text.take();
                }
                Request::Stop(main_waits) => {
                    self.read_what_nobody_has(main_waits);
                    break;
                }
            }
        }
        let _ = self.jobs.send(Job::Stop);
    }

    fn settle(&self) {
        let start = Instant::now();
        while self.clipboard.may_be_unfinished() && start.elapsed() < SETTLE {
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// `pauses` is `Shared::pauses` when the read was asked for.
    fn read(&self, pauses: u64, main_waits: bool) {
        let paused_since = || self.shared.pauses.load(Ordering::SeqCst) != pauses;
        if paused_since() {
            return;
        }
        // The program may take its time to answer, and the mark was there before that.
        let began = Instant::now();
        let recording = lock(&self.shared.recording).clone();
        let refused = RefCell::new(None);
        // A read goes on to a newer copy if there is one, so this can be about another copy than at
        // first, and one that was made during a pause.
        let want = |source: &Source| {
            if source.private {
                refused.take();
                // On macOS a mark does not raise the number, so it belongs to what we have seen already.
                let seen = self.looked_at.get().max(*lock(&self.shared.handled));
                let number = (seen != 0 && self.clipboard.number() == seen).then_some(seen);
                let marked = Job::MarkedPrivate(Box::new(source.clone()), began, number);
                let _ = self.jobs.send(marked);
                let rule = String::new();
                return Wanted::Nothing { rule };
            }
            let is_paused = paused_since() || recording.is_paused();
            let wanted = if is_paused {
                let rule = String::new();
                Wanted::Nothing { rule }
            } else {
                recording.rules().before_reading(source)
            };
            refused.replace(match &wanted {
                Wanted::Nothing { rule } if !is_paused => Some(recording.left_out(rule, source)),
                _ => None,
            });
            wanted
        };
        let number = self.clipboard.number();
        let read = if main_waits {
            self.clipboard.read_last(&want, recording.fields())
        } else {
            self.clipboard.read(&want, recording.fields())
        };
        // Somebody else has copied since our last paste.
        if !self.clipboard.holds_own_copy() {
            self.text.take();
        }
        // `resume` waits for it, so the pause cannot come to its end in between.
        let mut handled = lock(&self.shared.handled);
        if paused_since() {
            return;
        }
        match read {
            Ok(Some(copied)) => {
                let number = copied.number;
                if number != 0 && mem::replace(&mut *handled, number) == number {
                    return;
                }
                let copy = Job::Capture(Box::new(copied), recording, Instant::now());
                let _ = self.jobs.send(copy);
            }
            Ok(None) => {
                self.looked_at.set(number);
                (self.done)(Done::NoCopy {
                    change: number,
                    own: self.clipboard.holds_own_copy(),
                    rule: refused.take(),
                });
            }
            Err(e) => {
                self.looked_at.set(number);
                (self.done)(Done::NotRead(e));
            }
        }
    }

    /// Saves a copy whose event has not come yet, before it is gone. It only asks for a number if there
    /// is none.
    fn read_what_nobody_has(&self, main_waits: bool) {
        let pauses = self.shared.pauses.load(Ordering::SeqCst);
        let is_new = |number| {
            number != 0 && number != self.looked_at.get() && number != *lock(&self.shared.handled)
        };
        // A copy made right after the pause waits for its event, and is lost if a paste is faster.
        if self.shared.quiet_since_pause.load(Ordering::SeqCst) {
            return;
        }
        if pauses.is_multiple_of(2) && is_new(self.clipboard.number()) {
            self.settle();
            self.read(pauses, main_waits);
        }
    }

    /// `is_wanted` is asked right before each try.
    fn write(
        &self,
        formats: &[Format],
        is_private: bool,
        is_wanted: impl Fn() -> bool,
    ) -> Result<(), Error> {
        for _ in 0..=TRIES {
            if !is_wanted() {
                return Err(Error::Busy);
            }
            let started = Instant::now();
            let written = match is_private {
                true => self.clipboard.write_private(formats),
                false => self.clipboard.write(formats),
            };
            match written {
                Err(Error::Busy) if started.elapsed() < LONG => thread::sleep(PAUSE),
                result => return result,
            }
            // Whoever kept the clipboard busy may have put a copy there.
            self.read_what_nobody_has(false);
        }
        Err(Error::Busy)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn is_late(chosen: Instant) -> bool {
    chosen.elapsed() > LATEST
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::Lang;
    use crate::settings::Settings;
    use hoardling_core::{App, Capture, ClipId, Origin};
    use hoardling_sys::fake::Fake;
    use hoardling_sys::keystroke::Keystroke;
    use hoardling_sys::type_text::Typed;
    use hoardling_sys::{Blocked, Copied, Fields, Platform};
    use std::path::Path;

    const PASTE: What = What::Paste {
        plain: false,
        enter: false,
    };

    fn clip(text: &str) -> [Format; 1] {
        [Format {
            name: "text/plain".into(),
            data: text.into(),
        }]
    }

    fn copy(fake: &Fake, text: &str, program: &str) {
        let capture = Capture {
            formats: clip(text).to_vec(),
            source_app: None,
            at: 0,
            origin: Origin::default(),
        };
        let source = Source {
            program: Some(program.into()),
            ..Source::default()
        };
        fake.copy(capture, vec![source]);
    }

    /// Leaves out what the program Vault copies.
    fn recording() -> Arc<Recording> {
        let mut loaded = Settings::load(Path::new("no such folder"));
        loaded.settings.skip_apps = vec!["Vault".into()];
        Arc::new(Recording::new(&loaded, Arc::new(Lang::new("en", &[]))))
    }

    fn order(what: What) -> Order {
        Order {
            clips: vec![ClipId(1)],
            what,
            answers: Vec::new(),
            settings: Settings::default(),
            lang: Arc::new(Lang::new("en", &[])),
            own_keys: true,
        }
    }

    /// A history with one clip, which passes on everything else that it is asked.
    fn history(asked: Receiver<Job>) -> Receiver<Job> {
        let (pass_on, jobs) = mpsc::channel();
        thread::spawn(move || {
            for job in asked {
                let _ = match job {
                    Job::Fetch { to, .. } => {
                        let formats = clip("ours").to_vec();
                        let template = false;
                        let _ = to.send(Ok(Stored { formats, template }));
                        continue;
                    }
                    Job::Used(_) => continue,
                    job => pass_on.send(job),
                };
            }
        });
        jobs
    }

    /// What is said without our window.
    fn aside(done: Done) -> String {
        match done {
            Done::Failed(text, chosen) if !chosen.here => text,
            _ => panic!("something else was said"),
        }
    }

    const TOO_LATE: &str = "Not pasted: it took too long. Try again.";
    const MOVED: &str = "Not pasted: another window was chosen meanwhile. Try again.";

    struct Desk {
        fake: Fake,
        requests: Requests,
        jobs: Receiver<Job>,
        done: Receiver<Done>,
    }

    impl Desk {
        /// The thread has begun, so that what is copied from now on is new to it.
        fn new(fake: Fake, clipboard: Box<dyn Clipboard>) -> Desk {
            fake.remember_target();
            let (send, asked) = mpsc::channel();
            let jobs = history(asked);
            let (tell, done) = mpsc::channel();
            let done_with = move |done| {
                let _ = tell.send(done);
            };
            let requests = spawn(clipboard, recording(), send, done_with).unwrap();
            let desk = Desk {
                fake,
                requests,
                jobs,
                done,
            };
            assert_eq!(aside(desk.paste_from(3)), TOO_LATE);
            desk
        }

        fn paste_from(&self, seconds: u64) -> Done {
            let mut aim = self.requests.aim(Platform::target(&self.fake), true);
            aim.at -= Duration::from_secs(seconds);
            self.requests.paste(order(PASTE), aim);
            self.next()
        }

        fn next(&self) -> Done {
            let done = self.done.recv_timeout(Duration::from_secs(20));
            done.expect("an answer")
        }

        /// What an event leads to, if it is a copy.
        fn read(&self) -> Option<String> {
            self.requests.read();
            self.saved()
        }

        fn saved(&self) -> Option<String> {
            // On a busy machine the thread can take a while.
            match self.jobs.recv_timeout(Duration::from_secs(1)) {
                Ok(Job::Capture(copied, ..)) => copied.capture.text().map(str::to_string),
                _ => None,
            }
        }
    }

    fn desk() -> Desk {
        let fake = Fake::default();
        Desk::new(fake.clone(), fake.clipboard())
    }

    #[test]
    fn nothing_is_read_during_a_pause() {
        let desk = desk();
        copy(&desk.fake, "one", "Mail");
        assert_eq!(desk.read().as_deref(), Some("one"));
        for _ in 0..2 {
            desk.requests.pause();
            copy(&desk.fake, "secret", "Mail");
            assert_eq!(desk.read(), None);
        }
        for _ in 0..2 {
            let number = desk.fake.number();
            desk.requests.resume(number, recording());
            // Something else can ask for it, too.
            assert_eq!(desk.read(), None);
        }
        copy(&desk.fake, "two", "Mail");
        assert_eq!(desk.read().as_deref(), Some("two"));
    }

    #[test]
    fn a_finished_copy_is_read_at_once() {
        let desk = desk();
        // The machine can be busy with something else now and then.
        let mut tries = 0..10;
        assert!(tries.any(|_| {
            copy(&desk.fake, "one", "Mail");
            let start = Instant::now();
            assert_eq!(desk.read().as_deref(), Some("one"));
            start.elapsed() < SETTLE
        }));
        assert!(tries.any(|_| {
            copy(&desk.fake, "two", "Mail");
            let start = Instant::now();
            assert!(matches!(desk.paste_from(0), Done::Pasted(..)));
            assert_eq!(desk.saved().as_deref(), Some("two"));
            start.elapsed() < SETTLE
        }));
    }

    #[test]
    fn a_copy_that_gets_finished_is_read_at_once_and_as_a_whole() {
        let desk = desk();
        assert!((0..10).any(|_| {
            desk.fake.set_unfinished(true);
            copy(&desk.fake, "half", "Mail");
            let start = Instant::now();
            desk.requests.read();
            thread::sleep(Duration::from_millis(5));
            copy(&desk.fake, "whole", "Mail");
            desk.fake.set_unfinished(false);
            desk.saved().as_deref() == Some("whole") && start.elapsed() < SETTLE
        }));
    }

    #[test]
    fn an_unfinished_copy_has_a_moment_to_settle() {
        let desk = desk();
        desk.fake.set_unfinished(true);
        let start = Instant::now();
        for text in ["one", "two"] {
            copy(&desk.fake, text, "Mail");
            desk.requests.read();
        }
        assert_eq!(desk.saved().as_deref(), Some("two"));
        assert!(start.elapsed() >= SETTLE);
        assert_eq!(desk.saved(), None);
        copy(&desk.fake, "three", "Mail");
        let start = Instant::now();
        assert!(matches!(desk.paste_from(0), Done::Pasted(..)));
        assert!(start.elapsed() >= SETTLE);
        assert_eq!(desk.saved().as_deref(), Some("three"));
    }

    #[test]
    fn a_copy_that_is_read_twice_counts_once() {
        let desk = desk();
        copy(&desk.fake, "one", "Mail");
        assert_eq!(desk.read().as_deref(), Some("one"));
        assert_eq!(desk.read(), None);
        copy(&desk.fake, "one", "Mail");
        assert_eq!(desk.read().as_deref(), Some("one"));
        // The system does not say which it is.
        desk.fake.set_clipboard_number(0);
        for _ in 0..2 {
            assert_eq!(desk.read().as_deref(), Some("one"));
        }
    }

    #[test]
    fn what_a_rule_keeps_out_is_told_and_not_read() {
        let desk = desk();
        copy(&desk.fake, "secret", "Vault");
        assert_eq!(desk.read(), None);
        let Done::NoCopy { rule, .. } = desk.next() else {
            panic!("something else was said");
        };
        let why = "A copy was left out by the rule \"Vault\".";
        assert_eq!(rule.as_deref(), Some(why));
    }

    #[test]
    fn a_read_without_a_copy_is_told_with_its_change() {
        let desk = desk();
        // Emptied by another program, as after a password.
        for formats in [&[][..], &clip("ours")] {
            desk.fake.write(formats).unwrap();
            assert_eq!(desk.read(), None);
            let Done::NoCopy { change, own, rule } = desk.next() else {
                panic!("something else was said");
            };
            assert_eq!(change, desk.fake.number());
            assert_eq!(own, !formats.is_empty());
            assert_eq!(rule, None);
        }
    }

    #[test]
    fn of_a_private_copy_only_its_program_is_passed_on() {
        let desk = desk();
        let vault = Source {
            program: Some("Vault".into()),
            ..Source::default()
        };
        let is_passed_on = || {
            let job = desk.jobs.recv_timeout(Duration::from_secs(20));
            matches!(job, Ok(Job::MarkedPrivate(source, ..)) if source.program == vault.program)
        };
        desk.fake.mark_private(vec![vault.clone()]);
        desk.requests.read();
        assert!(is_passed_on());
        // The rule about this program has nothing to say to it.
        assert!(matches!(desk.next(), Done::NoCopy { rule: None, .. }));
        // Its event has not come yet.
        desk.fake.mark_private(vec![vault.clone()]);
        let first = desk.paste_from(0);
        assert!(matches!(first, Done::NoCopy { rule: None, .. }));
        assert!(matches!(desk.next(), Done::Pasted(Pasted::Sent, _)));
        assert!(is_passed_on());
        assert!(desk.done.try_recv().is_err());
        assert!(desk.jobs.try_recv().is_err());
    }

    #[test]
    fn a_copy_without_its_event_is_saved_before_a_paste_takes_its_place() {
        let desk = desk();
        copy(&desk.fake, "one", "Mail");
        assert!(matches!(desk.paste_from(0), Done::Pasted(Pasted::Sent, _)));
        assert_eq!(desk.saved().as_deref(), Some("one"));
        assert_eq!(desk.fake.written(), clip("ours"));
        // What we wrote ourselves, what has been looked at and what comes during a pause.
        let reads = desk.fake.reads();
        assert!(matches!(desk.paste_from(0), Done::Pasted(Pasted::Sent, _)));
        assert_eq!(desk.fake.reads(), reads);
        copy(&desk.fake, "secret", "Vault");
        assert_eq!(desk.read(), None);
        assert!(matches!(desk.next(), Done::NoCopy { .. }));
        assert!(matches!(desk.paste_from(0), Done::Pasted(Pasted::Sent, _)));
        assert_eq!(desk.fake.reads(), reads + 1);
        desk.requests.pause();
        copy(&desk.fake, "secret", "Mail");
        assert!(matches!(desk.paste_from(0), Done::Pasted(Pasted::Sent, _)));
        assert_eq!(desk.fake.reads(), reads + 1);
        assert_eq!(desk.saved(), None);
    }

    #[test]
    fn a_copy_from_a_pause_stays_out_when_its_number_rises_after_it() {
        let desk = desk();
        desk.requests.pause();
        copy(&desk.fake, "secret", "Mail");
        let number = desk.fake.number();
        desk.requests.resume(number, recording());
        // Its program delivers it to another one.
        desk.fake.set_clipboard_number(number + 1);
        assert!(matches!(desk.paste_from(0), Done::Pasted(Pasted::Sent, _)));
        assert_eq!(desk.saved(), None);

        copy(&desk.fake, "one", "Mail");
        assert_eq!(desk.read().as_deref(), Some("one"));
        copy(&desk.fake, "two", "Mail");
        assert!(matches!(desk.paste_from(0), Done::Pasted(Pasted::Sent, _)));
        assert_eq!(desk.saved().as_deref(), Some("two"));
    }

    #[test]
    fn a_copy_without_its_event_is_saved_before_the_end() {
        for main_waits in [false, true] {
            let desk = desk();
            copy(&desk.fake, "one", "Mail");
            desk.requests.stop(main_waits);
            assert_eq!(desk.saved().as_deref(), Some("one"));
            assert!(matches!(desk.jobs.recv(), Ok(Job::Stop)));
            assert_eq!(desk.fake.calls().contains(&"read_last"), main_waits);
        }
    }

    #[test]
    fn what_was_there_at_the_start_is_not_saved() {
        let fake = Fake::default();
        copy(&fake, "old", "Mail");
        let desk = Desk::new(fake.clone(), fake.clipboard());
        assert!(matches!(desk.paste_from(0), Done::Pasted(Pasted::Sent, _)));
        assert_eq!(desk.saved(), None);
    }

    #[test]
    fn a_late_paste_leaves_the_clipboard_alone() {
        let desk = desk();
        assert!(matches!(desk.paste_from(1), Done::Pasted(Pasted::Sent, _)));
        assert_eq!(aside(desk.paste_from(3)), TOO_LATE);
        assert_eq!(desk.fake.calls(), ["remember_target", "write", "paste"]);
    }

    #[test]
    fn a_paste_that_is_not_wanted_any_more_after_the_last_read_leaves_the_clipboard_alone() {
        type Happens = fn(&Desk);
        let another_app = |desk: &Desk| {
            desk.fake.put_in_front(Some(2));
            desk.fake.remember_target();
        };
        let another_history = "Not pasted: another history was opened meanwhile.";
        let cases: [(Happens, &str); 3] = [
            (another_app, MOVED),
            (|desk| desk.requests.opened(), MOVED),
            (|desk| desk.requests.forget(), another_history),
        ];
        for (happens, said) in cases {
            let desk = desk();
            copy(&desk.fake, "one", "Mail");
            let held = desk.fake.hold_reads();
            let aim = desk.requests.aim(Platform::target(&desk.fake), true);
            desk.requests.paste(order(PASTE), aim);
            while desk.fake.reads() == 0 {
                thread::yield_now();
            }
            happens(&desk);
            drop(held);
            assert_eq!(aside(desk.next()), said);
            assert_eq!(desk.fake.written(), []);
        }
    }

    #[test]
    fn a_copy_is_dropped_with_its_history_and_not_when_the_window_opens() {
        let desk = desk();
        let paste = |happens: &dyn Fn()| {
            let aim = desk.requests.aim(Platform::target(&desk.fake), true);
            happens();
            desk.requests.paste(order(What::Copy), aim);
            desk.next()
        };
        let done = paste(&|| desk.requests.forget());
        let said = "Not copied: another history was opened meanwhile.";
        assert_eq!(aside(done), said);
        assert_eq!(desk.fake.written(), []);
        assert!(matches!(paste(&|| desk.requests.opened()), Done::Remark(_)));
        assert_eq!(desk.fake.written(), clip("ours"));
    }

    type Happens = fn(&Fake) -> Result<(), Error>;

    /// Something happens before each write, which can also fail for it. Also tells what the reads are
    /// allowed.
    struct Restless(Fake, Sender<Wanted>, Happens);

    impl Restless {
        fn desk(happens: Happens) -> Desk {
            let fake = Fake::default();
            let restless = Restless(fake.clone(), mpsc::channel().0, happens);
            Desk::new(fake, Box::new(restless))
        }
    }

    impl Clipboard for Restless {
        fn read(
            &self,
            want: &dyn Fn(&Source) -> Wanted,
            with: Fields,
        ) -> Result<Option<Copied>, Error> {
            let asked = |source: &Source| {
                let wanted = want(source);
                let _ = self.1.send(wanted.clone());
                wanted
            };
            self.0.read(&asked, with)
        }

        fn write(&self, formats: &[Format]) -> Result<(), Error> {
            self.2(&self.0)?;
            self.0.write(formats)
        }

        fn write_private(&self, formats: &[Format]) -> Result<(), Error> {
            self.2(&self.0)?;
            self.0.write_private(formats)
        }

        fn number(&self) -> i64 {
            self.0.number()
        }

        fn clear(&self, number: i64) -> Result<bool, Error> {
            self.0.clear(number)
        }

        fn holds_own_copy(&self) -> bool {
            self.0.holds_own_copy()
        }

        fn target(&self) -> Option<Target> {
            Clipboard::target(&self.0)
        }

        fn app_of(&self, target: &Target) -> Option<App> {
            self.0.app_of(target)
        }

        fn bring_forward(&self, target: &Target) -> Result<(), Blocked> {
            self.0.bring_forward(target)
        }

        fn paste_if_in_front(&self, target: &Target, keys: &[Keystroke]) -> Result<Pasted, Error> {
            self.0.paste_if_in_front(target, keys)
        }

        fn type_text(
            &self,
            target: &Target,
            text: &str,
            delay: Duration,
            stop: &mut dyn FnMut() -> bool,
        ) -> Result<Typed, Error> {
            self.0.type_text(target, text, delay, stop)
        }

        fn wait_for_modifiers_up(&self, limit: Duration) -> bool {
            self.0.wait_for_modifiers_up(limit)
        }
    }

    #[test]
    fn a_paste_that_gets_late_during_the_write_is_only_copied() {
        let another_app = |fake: &Fake| {
            fake.put_in_front(Some(2));
            fake.remember_target();
            Ok(())
        };
        let slow = |_: &Fake| {
            thread::sleep(LATEST + Duration::from_millis(100));
            Ok(())
        };
        let cases: [(Happens, &str); 2] = [
            (another_app, "another window was chosen meanwhile"),
            (slow, "it took too long"),
        ];
        for (happens, why) in cases {
            let desk = Restless::desk(happens);
            let said = format!("Copied, but not pasted: {why}. Try again.");
            assert_eq!(aside(desk.paste_from(0)), said);
            assert_eq!(desk.fake.written(), clip("ours"));
            assert!(!desk.fake.calls().contains(&"paste"));
        }
    }

    #[test]
    fn a_copy_that_keeps_the_clipboard_busy_is_saved_before_the_next_try() {
        let desk = Restless::desk(|fake| {
            if fake.number() > 0 {
                return Ok(());
            }
            copy(fake, "theirs", "Mail");
            Err(Error::Busy)
        });
        assert!(matches!(desk.paste_from(0), Done::Pasted(Pasted::Sent, _)));
        assert_eq!(desk.saved().as_deref(), Some("theirs"));
        assert_eq!(desk.fake.written(), clip("ours"));
    }

    #[test]
    fn a_private_copy_between_two_tries_to_write_the_next_clip_stays() {
        let desk = Restless::desk(|fake| {
            if fake.sent().is_empty() {
                return Ok(());
            }
            fake.set_clipboard_number(fake.number() + 1);
            Err(Error::Busy)
        });
        let mut order = order(PASTE);
        order.clips.push(ClipId(1));
        let aim = desk.requests.aim(Platform::target(&desk.fake), true);
        desk.requests.paste(order, aim);
        let said = loop {
            match desk.next() {
                Done::Failed(text, _) if !text.starts_with("Pasted 1 of 2") => break text,
                _ => {}
            }
        };
        assert_eq!(said, "Not pasted: something else was copied meanwhile.");
        let calls = desk.fake.calls();
        assert_eq!(calls.iter().filter(|call| **call == "write").count(), 1);
    }

    #[test]
    fn a_read_that_is_under_way_takes_nothing_of_what_comes_during_a_pause() {
        let fake = Fake::default();
        let (send, asked) = mpsc::channel();
        let restless = Restless(fake.clone(), send, |_| Ok(()));
        let desk = Desk::new(fake.clone(), Box::new(restless));
        let held = fake.hold_reads();
        copy(&fake, "one", "Mail");
        desk.requests.read();
        while fake.reads() == 0 {
            thread::yield_now();
        }
        desk.requests.pause();
        copy(&fake, "secret", "Mail");
        drop(held);
        let wanted = asked.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(matches!(wanted, Wanted::Nothing { rule } if rule.is_empty()));
        assert_eq!(desk.saved(), None);
        assert!(desk.done.try_recv().is_err());
    }

    #[test]
    fn a_mark_without_a_new_number_names_the_copy_it_was_added_to() {
        let desk = desk();
        let marked = || match desk.jobs.recv_timeout(Duration::from_secs(20)) {
            Ok(Job::MarkedPrivate(_, _, number)) => number,
            _ => panic!("no mark"),
        };
        copy(&desk.fake, "secret", "Safe");
        assert_eq!(desk.read().as_deref(), Some("secret"));
        desk.fake.add_mark(safe());
        desk.requests.read();
        assert_eq!(marked(), Some(desk.fake.number()));
        // It must not take another clip because this copy never became one.
        copy(&desk.fake, "left out", "Vault");
        assert_eq!(desk.read(), None);
        desk.fake.add_mark(safe());
        desk.requests.read();
        assert_eq!(marked(), Some(desk.fake.number()));
        // Emptied and put there again.
        copy(&desk.fake, "secret", "Safe");
        assert_eq!(desk.read().as_deref(), Some("secret"));
        desk.fake.mark_private(safe());
        desk.requests.read();
        assert_eq!(marked(), None);
    }

    fn safe() -> Vec<Source> {
        vec![Source {
            program: Some("Safe".into()),
            ..Source::default()
        }]
    }

    /// Its program does not answer for a moment.
    #[test]
    fn a_mark_counts_from_when_its_read_began() {
        let desk = desk();
        copy(&desk.fake, "secret", "Safe");
        assert_eq!(desk.read().as_deref(), Some("secret"));
        let held = desk.fake.hold_reads();
        desk.fake.mark_private(safe());
        let asked = Instant::now();
        desk.requests.read();
        thread::sleep(Duration::from_millis(700));
        drop(held);
        let Ok(Job::MarkedPrivate(_, at, _)) = desk.jobs.recv() else {
            panic!("no mark");
        };
        assert!(at.saturating_duration_since(asked) < Duration::from_millis(500));
    }

    #[test]
    fn the_time_for_a_mark_begins_when_the_copy_has_been_read() {
        let desk = desk();
        let held = desk.fake.hold_reads();
        copy(&desk.fake, "secret", "Safe");
        desk.requests.read();
        while desk.fake.reads() == 0 {
            thread::yield_now();
        }
        let answered = Instant::now();
        drop(held);
        let Ok(Job::Capture(_, _, at)) = desk.jobs.recv() else {
            panic!("no copy");
        };
        assert!(at >= answered);
    }

    #[test]
    fn a_pause_during_its_read_does_not_hide_a_mark() {
        let desk = desk();
        copy(&desk.fake, "secret", "Safe");
        assert_eq!(desk.read().as_deref(), Some("secret"));
        let reads = desk.fake.reads();
        let held = desk.fake.hold_reads();
        desk.fake.mark_private(safe());
        desk.requests.read();
        while desk.fake.reads() == reads {
            thread::yield_now();
        }
        desk.requests.pause();
        drop(held);
        let told = desk.jobs.recv_timeout(Duration::from_secs(20));
        assert!(matches!(told, Ok(Job::MarkedPrivate(..))));
    }

    #[test]
    fn an_unfinished_copy_is_not_waited_for_much_longer() {
        let desk = desk();
        desk.fake.set_unfinished(true);
        // The machine can be busy with something else now and then.
        assert!((0..10).any(|_| {
            copy(&desk.fake, "one", "Mail");
            let start = Instant::now();
            assert_eq!(desk.read().as_deref(), Some("one"));
            start.elapsed() < 2 * SETTLE
        }));
    }
}
