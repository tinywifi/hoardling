use crate::recording::Recording;
use crate::view::Call;
use crate::worker::Job;
use hoardling_core::{Format, Source, Wanted};
use hoardling_sys::{Blocked, Clipboard, Error, Pasted, Target};
use std::cell::RefCell;
use std::mem;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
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

/// The app that a clip was chosen for, and when.
pub struct Aim {
    pub target: Option<Target>,
    pub at: Instant,
    /// How often the window had been opened by then.
    pub opening: u64,
}

/// Makes the answer out of what came of a request.
type Then<T> = Box<dyn FnOnce(Result<T, Error>) -> Call + Send>;

enum Request {
    /// With `Shared::pauses` at that time.
    Read(u64),
    Paste(Vec<Format>, Aim),
    /// Makes a text of our own and puts it there.
    Write(Box<dyn FnOnce() -> String + Send>),
    Copy(Vec<Format>, Then<()>),
    /// With the most bytes that are of use.
    Text(usize, Then<Option<String>>),
    /// Whether the main thread waits for it.
    Stop(bool),
}

pub enum Done {
    /// With the time when the clip was chosen, like `NotPasted`.
    Pasted(Pasted, Instant),
    /// It took too long or another app is meant by now, and the clipboard was left as it is.
    TooLate,
    /// The same, but the clip was on the clipboard already.
    TooLateToPaste,
    NotPasted(Error, Instant),
    /// What came of `Requests::write`.
    Written(Result<(), Error>),
    NotRead(Error),
    /// A copy went to the worker, or had gone there before.
    Copied {
        change: i64,
        /// The lists whose rules did nothing for it, for want of a permission.
        not_working: Vec<&'static str>,
    },
    /// A change was looked at, and no copy came out of it.
    NoCopy {
        /// Its number, from before the read.
        change: i64,
        /// It is what we wrote ourselves.
        own: bool,
        /// What to say if a rule kept the copy from being read.
        rule: Option<String>,
    },
    /// What `copy` and `text` came to.
    Then(Call),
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
    openings: AtomicU64,
    recording: Mutex<Arc<Recording>>,
    /// The number of the last copy that is done with. Two reads can find the same one, and only the
    /// first of them counts.
    handled: Mutex<i64>,
    /// The number of the last copy that a rule or a pause has left out.
    left_out: AtomicI64,
}

impl Requests {
    /// One read is enough for several changes, since it sees what is there by then. During a pause
    /// it does nothing.
    pub fn read(&self) {
        let pauses = self.shared.pauses.load(Ordering::SeqCst);
        if !pauses.is_multiple_of(2) {
            return;
        }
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
            if mem::replace(&mut *handled, number) != number {
                self.shared.left_out.store(number, Ordering::SeqCst);
            }
            self.shared.pauses.store(pauses + 1, Ordering::SeqCst);
        }
    }

    pub(crate) fn recording(&self) -> Arc<Recording> {
        lock(&self.shared.recording).clone()
    }

    /// Also for a read that is under way.
    pub fn set_recording(&self, recording: Arc<Recording>) {
        *lock(&self.shared.recording) = recording;
    }

    /// Comes when the window opens. A paste that is still on its way would take the keyboard from
    /// it, so it is only told of.
    pub fn opened(&self) {
        self.shared.openings.fetch_add(1, Ordering::SeqCst);
    }

    /// For a clip that is chosen now.
    pub fn aim(&self, target: Option<Target>) -> Aim {
        Aim {
            target,
            at: Instant::now(),
            opening: self.shared.openings.load(Ordering::SeqCst),
        }
    }

    pub fn paste(&self, formats: Vec<Format>, aim: Aim) {
        let _ = self.queue.send(Request::Paste(formats, aim));
    }

    /// `text` is called on this thread, so it may ask the drive.
    pub fn write(&self, text: impl FnOnce() -> String + Send + 'static) {
        let _ = self.queue.send(Request::Write(Box::new(text)));
    }

    /// For a field of ours. It counts as our own copy, so it is not recorded. `then` is not called any more
    /// once this thread has ended.
    pub fn copy(
        &self,
        text: String,
        then: impl FnOnce(Result<(), Error>) -> Call + Send + 'static,
    ) {
        let text = Format {
            name: "text/plain".into(),
            data: text.into(),
        };
        let _ = self.queue.send(Request::Copy(vec![text], Box::new(then)));
    }

    /// What somebody pastes into a field of ours, up to that many bytes. See `Clipboard::text`.
    pub fn text(
        &self,
        most: usize,
        then: impl FnOnce(Result<Option<String>, Error>) -> Call + Send + 'static,
    ) {
        let _ = self.queue.send(Request::Text(most, Box::new(then)));
    }

    /// Ends this thread and then the worker, once both have done what they were given before.
    /// `main_waits` says that the main thread does nothing else until then.
    pub fn stop(&self, main_waits: bool) {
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
        recording: Mutex::new(recording),
        handled: Mutex::default(),
        left_out: AtomicI64::default(),
    });
    let turn = Turn {
        clipboard,
        shared: shared.clone(),
        jobs,
        done,
        looked_at: 0,
        incomplete: 0,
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
    looked_at: i64,
    /// The number of a copy that could not be read, or not as a whole. If its program delivers it
    /// later, that is a second chance.
    incomplete: i64,
}

impl<F: Fn(Done)> Turn<F> {
    fn run(mut self, queue: &Receiver<Request>) {
        // What was there before us is not ours to record.
        self.looked_at = self.clipboard.number();
        for request in queue {
            match request {
                Request::Read(pauses) => {
                    self.settle();
                    self.shared.read_waits.store(false, Ordering::SeqCst);
                    self.read(pauses, false);
                }
                Request::Paste(formats, aim) => {
                    let pasted = self.paste(&formats, &aim);
                    (self.done)(pasted.unwrap_or_else(|e| Done::NotPasted(e, aim.at)));
                }
                Request::Write(text) => {
                    self.read_what_nobody_has(false);
                    let text = Format {
                        name: "text/plain".into(),
                        data: text().into(),
                    };
                    let written = self.write(&[text]);
                    (self.done)(Done::Written(written));
                }
                Request::Copy(formats, then) => {
                    self.read_what_nobody_has(false);
                    let copied = self.write(&formats);
                    (self.done)(Done::Then(then(copied)));
                }
                Request::Text(most, then) => {
                    let text = patiently(|| self.clipboard.text(most));
                    (self.done)(Done::Then(then(text)));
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
    fn read(&mut self, pauses: u64, main_waits: bool) {
        let change = self.clipboard.number();
        if self.stays_left_out() || self.is_only_delivered() {
            return self.no_copy(change, None);
        }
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
                let seen = self.looked_at.max(*lock(&self.shared.handled));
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
        // `resume` waits for it, so the pause cannot come to its end in between.
        let mut handled = lock(&self.shared.handled);
        if paused_since() {
            return;
        }
        // The copy can be one that was made after the rules had changed.
        if !Arc::ptr_eq(&recording, &lock(&self.shared.recording)) {
            drop(handled);
            return self.read(pauses, main_waits);
        }
        match read {
            Ok(Some(copied)) => {
                let (change, not_working) = (copied.number, recording.not_working(&copied.source));
                if change == 0 || mem::replace(&mut *handled, change) != change {
                    // Its number can come again if the system starts over.
                    self.shared.left_out.store(0, Ordering::SeqCst);
                    // What is only for programs of the same maker often never comes.
                    if copied.missing.iter().any(|name| !name.starts_with("win:")) {
                        self.incomplete = change;
                    }
                    let copy = Job::Capture(Box::new(copied), recording, Instant::now());
                    let _ = self.jobs.send(copy);
                }
                (self.done)(Done::Copied {
                    change,
                    not_working,
                });
            }
            Ok(None) => {
                self.looked_at = number;
                let rule = refused.take();
                if rule.is_some() {
                    self.shared.left_out.store(number, Ordering::SeqCst);
                    self.incomplete = 0;
                }
                self.no_copy(number, rule);
            }
            Err(e) => {
                self.looked_at = number;
                self.incomplete = number;
                (self.done)(Done::NotRead(e));
            }
        }
    }

    fn no_copy(&self, change: i64, rule: Option<String>) {
        (self.done)(Done::NoCopy {
            change,
            own: self.clipboard.holds_own_copy(),
            rule,
        });
    }

    /// Whether what a rule or a pause has left out last is still there. In doubt it is, for whoever
    /// wants to keep something out is hurt more by a copy too many than by one too few.
    fn stays_left_out(&self) -> bool {
        let same = self.clipboard.same_since()..=self.clipboard.number();
        let is_there = |number: i64| number != 0 && same.contains(&number);
        is_there(self.shared.left_out.load(Ordering::SeqCst)) && !is_there(self.incomplete)
    }

    /// Whether the last change only was the delivery of a copy that is done with. Many programs on
    /// Windows deliver when they are closed, and what a rule or a pause has kept out would be read
    /// then, without the program and the title that it came from.
    fn is_only_delivered(&self) -> bool {
        let Some((before, now)) = self.clipboard.delivered() else {
            return false;
        };
        let numbers = [before, now];
        let handled = *lock(&self.shared.handled);
        let is_done_with = |number| [handled, self.looked_at].contains(&number);
        !numbers.contains(&self.incomplete) && numbers.into_iter().any(is_done_with)
    }

    /// Saves a copy whose event has not come yet, before it is gone. Another program that takes the
    /// copy does not raise the number, even if it was only promised until then.
    fn read_what_nobody_has(&mut self, main_waits: bool) {
        let pauses = self.shared.pauses.load(Ordering::SeqCst);
        let is_new = |number| {
            number != 0 && number != self.looked_at && number != *lock(&self.shared.handled)
        };
        if pauses.is_multiple_of(2) && is_new(self.clipboard.number()) {
            self.settle();
            self.read(pauses, main_waits);
        }
    }

    fn paste(&mut self, formats: &[Format], aim: &Aim) -> Result<Done, Error> {
        // The person may have copied something else since.
        if self.is_too_late(aim) {
            return Ok(Done::TooLate);
        }
        self.read_what_nobody_has(false);
        if self.is_too_late(aim) {
            return Ok(Done::TooLate);
        }
        self.write(formats)?;
        if self.is_too_late(aim) {
            return Ok(Done::TooLateToPaste);
        }
        let pasted = match &aim.target {
            Some(target) => self.clipboard.paste(target)?,
            None => Pasted::OnlyCopied(Blocked::NoTarget),
        };
        Ok(Done::Pasted(pasted, aim.at))
    }

    fn is_too_late(&self, aim: &Aim) -> bool {
        is_late(aim.at)
            || self.clipboard.target() != aim.target
            || self.shared.openings.load(Ordering::SeqCst) != aim.opening
    }

    /// Takes the place of what is there, which belongs into the history before.
    fn write(&mut self, formats: &[Format]) -> Result<(), Error> {
        patiently(|| self.clipboard.write(formats))?;
        let change = self.clipboard.number();
        if self.clipboard.holds_own_copy() {
            self.looked_at = change;
            (self.done)(Done::NoCopy {
                change,
                own: true,
                rule: None,
            });
        }
        Ok(())
    }
}

/// Tries again while another program has the clipboard open.
fn patiently<T>(work: impl Fn() -> Result<T, Error>) -> Result<T, Error> {
    for _ in 0..TRIES {
        let started = Instant::now();
        match work() {
            Err(Error::Busy) if started.elapsed() < LONG => thread::sleep(PAUSE),
            result => return result,
        }
    }
    work()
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
    use hoardling_core::{Capture, Origin};
    use hoardling_sys::fake::Fake;
    use hoardling_sys::{Copied, Fields, Platform};
    use std::path::Path;

    const PATIENCE: Duration = Duration::from_secs(20);

    fn clip(text: &str) -> [Format; 1] {
        [Format {
            name: "text/plain".into(),
            data: text.into(),
        }]
    }

    fn capture(text: &str) -> Capture {
        Capture {
            formats: clip(text).to_vec(),
            source_app: None,
            at: 0,
            origin: Origin::default(),
        }
    }

    fn copy(fake: &Fake, text: &str, program: &str) {
        let source = Source {
            program: Some(program.into()),
            ..Source::default()
        };
        fake.copy(capture(text), vec![source]);
    }

    /// Leaves out what the program Vault copies.
    fn recording() -> Arc<Recording> {
        let mut loaded = Settings::load(Path::new("no such folder"));
        loaded.settings.skip_apps = vec!["Vault".into()];
        Arc::new(Recording::new(&loaded, Arc::new(Lang::new("en", &[]))))
    }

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
            let (send, jobs) = mpsc::channel();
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
            assert!(matches!(desk.paste_from(3), Done::TooLate));
            desk
        }

        fn paste_from(&self, seconds: u64) -> Done {
            let mut aim = self.requests.aim(Platform::target(&self.fake));
            aim.at -= Duration::from_secs(seconds);
            self.requests.paste(clip("ours").to_vec(), aim);
            self.next()
        }

        /// Leaves out the copies, which `saved` tells, and what we wrote ourselves.
        fn next(&self) -> Done {
            loop {
                match self.next_of_all() {
                    Done::Copied { .. } | Done::NoCopy { own: true, .. } => {}
                    done => return done,
                }
            }
        }

        fn next_of_all(&self) -> Done {
            let done = self.done.recv_timeout(PATIENCE);
            done.expect("an answer")
        }

        /// Nothing that a person hears of.
        fn is_silent(&self) -> bool {
            let quiet =
                |done| matches!(done, Done::Copied { .. } | Done::NoCopy { rule: None, .. });
            self.done.try_iter().all(quiet)
        }

        /// What an event leads to, if it is a copy.
        fn read(&self) -> Option<String> {
            self.requests.read();
            self.saved()
        }

        fn saved(&self) -> Option<String> {
            match self.jobs.recv_timeout(Duration::from_millis(300)) {
                Ok(Job::Capture(copied, ..)) => copied.capture.text().map(str::to_string),
                _ => None,
            }
        }
    }

    fn wait_for_a_read(fake: &Fake) {
        let start = Instant::now();
        while fake.reads() == 0 {
            assert!(start.elapsed() < PATIENCE, "nothing has been read");
            thread::yield_now();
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
            let Done::NoCopy { change, own, rule } = desk.next_of_all() else {
                panic!("something else was said");
            };
            assert_eq!(change, desk.fake.number());
            assert_eq!(own, !formats.is_empty());
            assert_eq!(rule, None);
        }
    }

    #[test]
    fn every_change_that_was_dealt_with_is_told() {
        let desk = desk();
        copy(&desk.fake, "one", "Mail");
        // The second one finds nothing new, and the change was not missed all the same.
        for _ in 0..2 {
            desk.requests.read();
            let Done::Copied {
                change,
                not_working,
            } = desk.next_of_all()
            else {
                panic!("something else was said");
            };
            assert_eq!((change, not_working), (desk.fake.number(), Vec::new()));
        }
        // Nobody may take what a paste puts there for a copy that was missed.
        assert!(matches!(desk.paste_from(0), Done::Pasted(Pasted::Sent, _)));
        assert_eq!(desk.saved().as_deref(), Some("one"));
        desk.requests.write(|| "the facts".into());
        let Done::NoCopy { change, own, .. } = desk.next_of_all() else {
            panic!("something else was said");
        };
        assert_eq!((change, own), (desk.fake.number(), true));
        assert!(matches!(desk.next_of_all(), Done::Written(Ok(()))));
        assert_eq!(desk.fake.written(), clip("the facts"));
    }

    #[test]
    fn a_copy_without_its_event_is_saved_before_our_own_text_takes_its_place() {
        let desk = desk();
        copy(&desk.fake, "one", "Mail");
        desk.requests.write(|| "the facts".into());
        assert!(matches!(desk.next(), Done::Written(Ok(()))));
        assert_eq!(desk.saved().as_deref(), Some("one"));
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
    fn a_copy_right_after_a_pause_is_saved_before_a_paste_and_one_from_it_is_not() {
        let desk = desk();
        let pause = || {
            desk.requests.pause();
            copy(&desk.fake, "secret", "Mail");
            desk.requests.resume(desk.fake.number(), recording());
        };
        pause();
        assert!(matches!(desk.paste_from(0), Done::Pasted(Pasted::Sent, _)));
        assert_eq!((desk.saved(), desk.fake.reads()), (None, 0));
        pause();
        copy(&desk.fake, "one", "Mail");
        assert!(matches!(desk.paste_from(0), Done::Pasted(Pasted::Sent, _)));
        assert_eq!(desk.saved().as_deref(), Some("one"));
    }

    #[test]
    fn a_delivery_is_no_new_copy() {
        let desk = desk();
        let deliver = || {
            let reads = desk.fake.reads();
            desk.fake.deliver();
            for _ in 0..2 {
                assert_eq!(desk.read(), None);
            }
            assert_eq!(desk.fake.reads(), reads);
            assert!(desk.is_silent());
        };
        copy(&desk.fake, "one", "Mail");
        assert_eq!(desk.read().as_deref(), Some("one"));
        deliver();
        copy(&desk.fake, "secret", "Vault");
        assert_eq!(desk.read(), None);
        assert!(matches!(desk.next(), Done::NoCopy { rule: Some(_), .. }));
        deliver();
        desk.requests.pause();
        copy(&desk.fake, "secret", "Mail");
        desk.requests.resume(desk.fake.number(), recording());
        deliver();

        copy(&desk.fake, "two", "Mail");
        assert_eq!(desk.read().as_deref(), Some("two"));
        // The event of the delivery is still on its way.
        desk.fake.deliver();
        let first = desk.paste_from(0);
        assert!(matches!(first, Done::NoCopy { rule: None, .. }));
        assert!(matches!(desk.next(), Done::Pasted(Pasted::Sent, _)));
        assert_eq!(desk.saved(), None);
    }

    #[test]
    fn a_copy_that_was_left_out_stays_out() {
        let desk = desk();
        let deliver = || {
            let reads = desk.fake.reads();
            // At once, or when the program ends, and then with nothing left to deliver.
            for deliver in [Fake::deliver, Fake::deliver_again, Fake::deliver_again] {
                deliver(&desk.fake);
                assert_eq!(desk.read(), None);
            }
            assert_eq!(desk.fake.reads(), reads);
            assert!(desk.is_silent(), "it was told again");
        };
        copy(&desk.fake, "secret", "Vault");
        assert_eq!(desk.read(), None);
        assert!(matches!(desk.next(), Done::NoCopy { rule: Some(_), .. }));
        deliver();
        desk.requests.pause();
        copy(&desk.fake, "secret", "Mail");
        desk.requests.resume(desk.fake.number(), recording());
        deliver();
        // The system layer does not take a mark as private for the same copy, so it is heard. And
        // the number is 0 when the system does not tell it. Then it starts over here.
        for number in [desk.fake.number() + 1, 0] {
            let reads = desk.fake.reads();
            desk.fake.set_clipboard_number(number);
            desk.read();
            assert_eq!(desk.fake.reads(), reads + 1);
        }

        copy(&desk.fake, "one", "Mail");
        assert_eq!(desk.read().as_deref(), Some("one"));
        desk.fake.deliver_again();
        assert_eq!(desk.read().as_deref(), Some("one"));
        // Nothing new was copied during this pause.
        desk.requests.pause();
        desk.requests.resume(desk.fake.number(), recording());
        desk.fake.deliver_again();
        assert_eq!(desk.read().as_deref(), Some("one"));
    }

    #[test]
    fn a_delivery_before_the_first_read_is_saved_once() {
        let desk = desk();
        copy(&desk.fake, "one", "Mail");
        desk.fake.deliver();
        assert_eq!(desk.read().as_deref(), Some("one"));
        assert_eq!(desk.read(), None);
        assert!(desk.is_silent());
        copy(&desk.fake, "two", "Mail");
        desk.fake.deliver();
        assert!(matches!(desk.paste_from(0), Done::Pasted(Pasted::Sent, _)));
        assert_eq!(desk.saved().as_deref(), Some("two"));
    }

    #[test]
    fn a_delivery_is_the_second_chance_for_a_copy_that_could_not_be_read() {
        let desk = desk();
        for has_pause in [false, true] {
            desk.fake.refuse("read");
            copy(&desk.fake, "one", "Mail");
            assert_eq!(desk.read(), None);
            assert!(matches!(desk.next(), Done::NotRead(_)));
            desk.fake.refuse_nothing();
            if has_pause {
                desk.requests.pause();
                desk.requests.resume(desk.fake.number(), recording());
            }
            desk.fake.deliver();
            assert_eq!(desk.read().as_deref(), Some("one"));
        }

        let html = |name: &str| Format {
            name: name.into(),
            data: b"<b>two</b>".to_vec(),
        };
        for (name, is_read_again) in [("text/html", true), ("win:Other", false)] {
            let mut capture = capture("two");
            capture.formats.push(html(name));
            let source = Source {
                program: Some("Mail".into()),
                ..Source::default()
            };
            desk.fake.copy(capture, vec![source]);
            desk.fake.lose(name);
            assert_eq!(desk.read().as_deref(), Some("two"));
            desk.fake.deliver();
            assert_eq!(desk.read().is_some(), is_read_again, "{name}");
        }
    }

    #[test]
    fn a_copy_without_its_event_is_saved_before_the_end() {
        for main_waits in [false, true] {
            let desk = desk();
            copy(&desk.fake, "one", "Mail");
            desk.requests.stop(main_waits);
            assert_eq!(desk.saved().as_deref(), Some("one"));
            assert!(matches!(desk.jobs.recv_timeout(PATIENCE), Ok(Job::Stop)));
            assert_eq!(desk.fake.calls().contains(&"read_last"), main_waits);
        }
    }

    #[test]
    fn a_field_of_ours_copies_and_pastes_without_a_new_clip() {
        let desk = desk();
        let next = || match desk.next() {
            Done::Then(_) => {}
            _ => panic!("something else was said"),
        };
        let (tell, told) = mpsc::channel();
        let ask = |most| {
            let tell = tell.clone();
            desk.requests.text(most, move |text| {
                let _ = tell.send(text.map_err(|e| e.to_string()));
                Box::new(|_| {})
            });
            next();
            told.recv().unwrap()
        };
        copy(&desk.fake, "one", "Mail");
        assert_eq!(ask(3).unwrap().as_deref(), Some("one"));
        assert!(ask(2).is_err());
        assert_eq!(desk.saved(), None);

        // The copy that nobody has seen yet is saved, and ours never is.
        desk.fake.keep_busy(1);
        desk.requests.copy("ours".into(), |copied| {
            copied.unwrap();
            Box::new(|_| {})
        });
        next();
        assert_eq!(desk.saved().as_deref(), Some("one"));
        assert_eq!(desk.fake.written(), clip("ours"));
        assert_eq!(ask(9).unwrap().as_deref(), Some("ours"));
        let reads = desk.fake.reads();
        assert!(matches!(desk.paste_from(0), Done::Pasted(Pasted::Sent, _)));
        assert_eq!(desk.fake.reads(), reads);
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
        assert!(matches!(desk.paste_from(3), Done::TooLate));
        assert_eq!(desk.fake.calls(), ["remember_target", "write", "paste"]);
    }

    #[test]
    fn a_paste_that_gets_late_during_the_last_read_leaves_the_clipboard_alone() {
        let desk = desk();
        copy(&desk.fake, "one", "Mail");
        let held = desk.fake.hold_reads();
        let aim = desk.requests.aim(Platform::target(&desk.fake));
        desk.requests.paste(clip("ours").to_vec(), aim);
        wait_for_a_read(&desk.fake);
        desk.fake.put_in_front(Some(2));
        desk.fake.remember_target();
        drop(held);
        assert!(matches!(desk.next(), Done::TooLate));
        assert_eq!(desk.fake.written(), []);
    }

    /// The person goes to another app during each write. Also tells what the reads are allowed.
    struct Restless(Fake, Sender<Wanted>);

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

        fn text(&self, most: usize) -> Result<Option<String>, Error> {
            self.0.text(most)
        }

        fn write(&self, formats: &[Format]) -> Result<(), Error> {
            self.0.put_in_front(Some(2));
            self.0.remember_target();
            self.0.write(formats)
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

        fn paste(&self, target: &Target) -> Result<Pasted, Error> {
            self.0.paste(target)
        }
    }

    #[test]
    fn a_paste_that_gets_late_during_the_write_is_only_copied() {
        let fake = Fake::default();
        let restless = Restless(fake.clone(), mpsc::channel().0);
        let desk = Desk::new(fake.clone(), Box::new(restless));
        assert!(matches!(desk.paste_from(0), Done::TooLateToPaste));
        assert_eq!(fake.written(), clip("ours"));
        assert!(!fake.calls().contains(&"paste"));
    }

    #[test]
    fn a_read_that_is_under_way_takes_nothing_of_what_comes_during_a_pause() {
        let fake = Fake::default();
        let (send, asked) = mpsc::channel();
        let desk = Desk::new(fake.clone(), Box::new(Restless(fake.clone(), send)));
        let held = fake.hold_reads();
        copy(&fake, "one", "Mail");
        desk.requests.read();
        wait_for_a_read(&fake);
        desk.requests.pause();
        copy(&fake, "secret", "Mail");
        drop(held);
        let wanted = asked.recv_timeout(PATIENCE).unwrap();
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
        let wait = Duration::from_millis(300);
        assert!(desk.jobs.recv_timeout(wait).is_err());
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

    #[test]
    fn a_number_that_comes_again_is_a_new_copy() {
        let desk = desk();
        copy(&desk.fake, "secret", "Vault");
        assert_eq!(desk.read(), None);
        let left_out = desk.fake.number();
        copy(&desk.fake, "one", "Mail");
        assert_eq!(desk.read().as_deref(), Some("one"));
        desk.fake.set_clipboard_number(left_out - 1);
        copy(&desk.fake, "two", "Mail");
        assert_eq!(desk.fake.number(), left_out);
        assert_eq!(desk.read().as_deref(), Some("two"));
    }

    #[test]
    fn what_a_new_rule_leaves_out_on_the_second_chance_is_told_once() {
        let desk = desk();
        desk.fake.refuse("read");
        copy(&desk.fake, "secret", "Mail");
        assert_eq!(desk.read(), None);
        assert!(matches!(desk.next(), Done::NotRead(_)));
        desk.fake.refuse_nothing();
        let mut loaded = Settings::load(Path::new("no such folder"));
        loaded.settings.skip_apps = vec!["Mail".into()];
        let strict = Recording::new(&loaded, Arc::new(Lang::new("en", &[])));
        desk.requests.set_recording(Arc::new(strict));
        desk.fake.deliver();
        assert_eq!(desk.read(), None);
        assert!(matches!(desk.next(), Done::NoCopy { rule: Some(_), .. }));
        let reads = desk.fake.reads();
        desk.fake.deliver_again();
        assert_eq!(desk.read(), None);
        assert_eq!(desk.fake.reads(), reads);
    }
}
