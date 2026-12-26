//! What the thread of the clipboard does for a command that pastes, copies or types clips.

use super::{Aim, Chosen, Done, LATEST, Turn, lock};
use crate::lang::Lang;
use crate::paste_run::{
    self, Filled, JoinError, Outcome, Queue, System, Then, Typing, Why, as_chosen, fill, questions,
    takes_clipboard, text_of,
};
use crate::settings::Settings;
use crate::worker::{Job, now_ms};
use hoardling_core::template::{MAX_FILLED, Values};
use hoardling_core::{ClipId, Format, Source, Wanted};
use hoardling_sys::keystroke::Keystroke;
use hoardling_sys::type_text::Typed;
use hoardling_sys::{Blocked, Error, Fields, Pasted, Target, utc_offset_minutes};
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// What the person wants, as it was at the moment of the command.
#[derive(Clone)]
pub struct Order {
    /// In the order in which they were picked.
    pub clips: Vec<ClipId>,
    pub what: What,
    /// The names that the templates among them ask for, each with its answer.
    pub answers: Vec<(String, String)>,
    pub settings: Settings,
    pub lang: Arc<Lang>,
    /// See `paste_run::Target::new`.
    pub own_keys: bool,
}

#[derive(Clone)]
pub enum What {
    /// Each clip in its own format, one after another. Enter comes once, at the end.
    Paste {
        plain: bool,
        enter: bool,
    },
    /// One clip goes on the clipboard, and no key is sent.
    Copy,
    Joined,
    Paths,
    Names,
    /// The next one of a line.
    Next(Arc<Mutex<Line>>),
    /// One clip, as keystrokes.
    Type {
        agreed: bool,
    },
}

/// Clips that are pasted one for each press of a key.
pub struct Line {
    queue: Queue,
    answers: Vec<(String, String)>,
    /// When the last press was dealt with. The one after it may have waited for that.
    last: Instant,
}

impl Line {
    /// Setting `ended` ends it, also for a press that is still waiting.
    pub fn new(clips: Vec<ClipId>, answers: Vec<(String, String)>, ended: Arc<AtomicBool>) -> Line {
        Line {
            queue: Queue::new(clips, ended),
            answers,
            last: Instant::now(),
        }
    }
}

/// A clip as the history has it. Without formats when it is gone.
pub struct Stored {
    pub formats: Vec<Format>,
    pub template: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Late {
    /// The clipboard was left as it was.
    No,
    BeforeCopy,
    BeforePaste,
}

/// Everything that one order reaches from this thread.
struct Desk<'a, F> {
    turn: RefCell<&'a mut Turn<F>>,
    aim: &'a Aim,
    order: &'a Order,
    /// Later than this the person has gone on to something else. `None` once a clip has arrived.
    until: Cell<Option<Instant>>,
    late: Cell<Late>,
    /// The text of the clipboard goes into what is written next.
    takes_clipboard: Cell<bool>,
}

impl<F: Fn(Done)> Turn<F> {
    pub(super) fn carry_out(&mut self, order: &Order, aim: &Aim) -> Done {
        let from = match &order.what {
            What::Next(line) => aim.at.max(lock(line).last),
            _ => aim.at,
        };
        let desk = Desk {
            turn: RefCell::new(self),
            aim,
            order,
            until: Cell::new(Some(from + LATEST)),
            late: Cell::new(Late::No),
            takes_clipboard: Cell::default(),
        };
        let (Ok(done) | Err(done)) = desk.run();
        match done {
            Done::TooLate if matches!(order.what, What::Copy) => desk.failed("too-late-to-copy"),
            done => done,
        }
    }
}

// An error is what there is to say when something did not go as it should.
impl<F: Fn(Done)> Desk<'_, F> {
    fn run(&self) -> Result<Done, Done> {
        if self.is_too_late() {
            return Err(Done::TooLate);
        }
        let window = self.aim.target.clone();
        let app = window
            .as_ref()
            .and_then(|window| self.turn.borrow().clipboard.app_of(window));
        let target = paste_run::Target::new(
            window,
            !self.aim.here,
            &app.unwrap_or_default(),
            &self.order.settings,
            self.order.own_keys,
        );
        match &self.order.what {
            What::Paste { plain, enter } => self.paste_each(*plain, *enter, target),
            What::Copy => self.copy(),
            What::Joined => {
                let clips = self.order.clips.iter().map(|id| self.formats(*id));
                let joined = paste_run::join(clips, &self.order.settings.paste_separator);
                let joined = joined.map_err(|e| match e {
                    JoinError::Read(done) => done,
                    JoinError::TooLarge => {
                        let e: JoinError<Error> = JoinError::TooLarge;
                        self.not_pasted(&e.to_string())
                    }
                })?;
                self.paste_together(joined, &target)
            }
            What::Paths => {
                let clips = self.order.clips.iter().map(|id| self.formats(*id));
                self.paste_together(paste_run::file_paths(clips)?, &target)
            }
            What::Names => {
                let clips = self.order.clips.iter().map(|id| self.formats(*id));
                self.paste_together(paste_run::file_names(clips)?, &target)
            }
            What::Next(line) => self.paste_next(&mut lock(line), &target),
            What::Type { agreed } => self.type_out(*agreed, &target),
        }
    }

    fn paste_each(
        &self,
        plain: bool,
        enter: bool,
        mut target: paste_run::Target<Target>,
    ) -> Result<Done, Done> {
        let clips = &self.order.clips;
        let mut left_out = 0;
        let mut cursor_stays = false;
        for (pasted, id) in clips.iter().enumerate() {
            let is_only = clips.len() == 1;
            let one = self.filled(*id, &self.order.answers).and_then(|filled| {
                let filled = filled.map_err(|why| self.told(why))?;
                let chosen = as_chosen(filled.formats, plain, &self.order.settings);
                left_out += chosen.left_out;
                cursor_stays = is_only && !enter && filled.cursor_stays;
                let then = Then {
                    left: if is_only { filled.left } else { 0 },
                    enter: enter && pasted + 1 == clips.len(),
                };
                let outcome = paste_run::paste(&chosen.formats, then, &target, self);
                self.judge(outcome, &[*id])
            });
            if let Err(done) = one {
                if pasted > 0 {
                    self.say_how_far(pasted, clips.len());
                }
                return Err(done);
            }
            self.until.set(None);
            target.is_in_front_now();
        }
        if cursor_stays {
            self.remark(self.say("cursor-stays", &[]));
        }
        Ok(self.pasted(left_out))
    }

    fn paste_together(
        &self,
        all: paste_run::Combined,
        target: &paste_run::Target<Target>,
    ) -> Result<Done, Done> {
        let outcome = paste_run::paste(&all.formats, Then::default(), target, self);
        self.judge(outcome, &self.order.clips)?;
        Ok(self.pasted(all.left_out))
    }

    fn paste_next(
        &self,
        line: &mut Line,
        target: &paste_run::Target<Target>,
    ) -> Result<Done, Done> {
        let clip = Cell::new(None);
        // A clip that can never be pasted makes room for the next one.
        let read = |id| -> Result<_, Done> {
            clip.set(Some(id));
            let filled = self.filled(id, &line.answers)?;
            Ok(filled.map(|filled| filled.formats).unwrap_or_default())
        };
        let turn = line.queue.next(read, target, self);
        line.last = Instant::now();
        let Some(turn) = turn? else {
            return Err(self.failed("no-line"));
        };
        let mut said = String::new();
        let count = |n: usize| self.order.lang.number(n as u64);
        if turn.skipped > 0 {
            said += &self.say("passed-over", &[("count", &count(turn.skipped))]);
            said += " ";
        }
        let is_over = turn.progress.left == 0;
        match turn.outcome {
            Outcome::Nothing => {
                said += &self.say("line-over", &[]);
                return Err(self.told(said));
            }
            Outcome::NotCopied(e) if !matches!(e, Error::Busy) => {
                said += &self.say("missed", &[("why", &e.to_string())]);
                return Err(self.told(said));
            }
            outcome => self.judge(outcome, clip.get().as_slice())?,
        }
        let (done, all) = (count(turn.progress.pasted), count(turn.progress.total));
        said += &self.say("how-far", &[("done", &done), ("all", &all)]);
        if is_over {
            said += " ";
            said += &self.say("line-over", &[]);
        }
        self.remark(said);
        Ok(self.pasted(0))
    }

    fn copy(&self) -> Result<Done, Done> {
        let mut formats = Vec::new();
        for id in self.order.clips.iter().take(1) {
            formats = self.formats(*id)?;
        }
        if formats.is_empty() {
            return Err(self.failed("nothing"));
        }
        match self.write_clipboard(&formats) {
            // It stays in its place in the list, where the second click of a double click may follow.
            Ok(()) => Ok(Done::Remark(self.say("copied", &[]))),
            Err(_) if self.late.get() == Late::BeforeCopy => Err(Done::TooLate),
            Err(e) => Err(self.told(format!("Not copied: {e}"))),
        }
    }

    fn type_out(&self, agreed: bool, target: &paste_run::Target<Target>) -> Result<Done, Done> {
        let mut formats = Vec::new();
        for id in self.order.clips.iter().take(1) {
            formats = self.formats(*id)?;
        }
        if self.is_too_late() {
            return Err(Done::TooLate);
        }
        self.until.set(None);
        // Esc and another window end it without our help.
        let stop = AtomicBool::new(false);
        match paste_run::type_out(&formats, agreed, target, &stop, self) {
            Typing::Done => {
                self.used(&self.order.clips);
                Ok(Done::Pasted(Pasted::Sent, self.aim.chosen()))
            }
            // Only the answers or the clipboard can have brought that into a template.
            Typing::Ask(_) => Err(self.failed("not-typed-unasked")),
            Typing::Stopped { .. } => Err(self.aside(self.say("typing-stopped", &[]))),
            Typing::Refused(e) => {
                Err(self.told(self.say("typing-refused", &[("why", &e.to_string())])))
            }
            Typing::NotTyped(why) => {
                Err(self.told(self.say("not-typed", &[("why", &self.reason(&why))])))
            }
            Typing::Nothing => Err(self.failed("nothing-to-type")),
        }
    }

    /// The clip with its placeholders filled in. The inner error is a sentence, and the same would
    /// happen to this clip again.
    fn filled(
        &self,
        id: ClipId,
        answers: &[(String, String)],
    ) -> Result<Result<Filled, String>, Done> {
        let clip = self.stored(id)?;
        if clip.formats.is_empty() {
            return Ok(Err(self.say("gone", &[])));
        }
        if !clip.template {
            return Ok(Ok(Filled {
                formats: clip.formats,
                left: 0,
                cursor_stays: false,
            }));
        }
        let answer_to = |name: &String| {
            let given = answers.iter().find(|(asked, _)| asked == name);
            given.map(|(_, answer)| answer.clone())
        };
        let answers: Option<Vec<String>> = questions(&clip.formats).iter().map(answer_to).collect();
        let Some(answers) = answers else {
            return Ok(Err(self.say("template-changed", &[])));
        };
        let mut clipboard = String::new();
        if takes_clipboard(&clip.formats) {
            clipboard = self.clipboard_text()?;
            self.takes_clipboard.set(true);
        }
        let now = now_ms();
        let values = Values {
            now,
            offset_minutes: utc_offset_minutes(now),
            clipboard: &clipboard,
            answers: &answers,
        };
        Ok(fill(clip.formats, &values).map_err(|e| format!("Not pasted: {e}")))
    }

    fn formats(&self, id: ClipId) -> Result<Vec<Format>, Done> {
        let filled = self.filled(id, &self.order.answers)?;
        Ok(filled.map_err(|why| self.told(why))?.formats)
    }

    fn stored(&self, id: ClipId) -> Result<Stored, Done> {
        let (to, answer) = mpsc::channel();
        let _ = self.turn.borrow().jobs.send(Job::Read { id, to });
        let now = Instant::now();
        let until = self.until.get().unwrap_or(now + LATEST);
        match answer.recv_timeout(until.saturating_duration_since(now)) {
            Ok(Ok(clip)) => Ok(clip),
            Ok(Err(why)) => Err(self.not_pasted(&why)),
            Err(_) => Err(Done::TooLate),
        }
    }

    /// What `{=clipboard}` stands for. Our own copy cannot be read back, and after a template it is
    /// the text from before it, or a second paste would hold the first one.
    fn clipboard_text(&self) -> Result<String, Done> {
        let mut turn = self.turn.borrow_mut();
        turn.read_what_nobody_has(false);
        if !turn.clipboard.holds_own_copy() {
            let only_text = |_: &Source| Wanted::Chosen {
                only: vec!["text/plain".into()],
                without: Vec::new(),
                judge: false,
            };
            let with = Fields {
                max_bytes: MAX_FILLED,
                ..Fields::default()
            };
            let read = turn.clipboard.read(&only_text, with);
            let copied = read.map_err(|_| self.failed("clipboard-not-read"))?;
            let text = copied.as_ref().and_then(|copied| copied.capture.text());
            turn.text = Some(text.unwrap_or_default().to_string());
        }
        let text = turn.text.clone();
        text.ok_or_else(|| self.failed("clipboard-not-read"))
    }

    fn is_too_late(&self) -> bool {
        let is_late = self.until.get().is_some_and(|until| Instant::now() > until);
        let copies = matches!(self.order.what, What::Copy);
        is_late || !copies && (self.is_open_again() || self.window() != self.aim.target)
    }

    fn is_open_again(&self) -> bool {
        self.turn.borrow().shared.openings.load(Ordering::SeqCst) != self.aim.opening
    }

    fn window(&self) -> Option<Target> {
        self.turn.borrow().clipboard.target()
    }

    /// Says what went wrong, if anything did.
    fn judge(&self, outcome: Outcome, clips: &[ClipId]) -> Result<(), Done> {
        let on_clipboard = |outcome: &Outcome| {
            use Outcome::{OnlyCopied, Pasted, Unfinished};
            matches!(outcome, Pasted | Unfinished(_) | OnlyCopied(_))
        };
        if on_clipboard(&outcome) {
            self.used(clips);
        }
        Err(match outcome {
            Outcome::Pasted => return Ok(()),
            Outcome::Unfinished(why) => {
                let enters = matches!(self.order.what, What::Paste { enter: true, .. });
                let key = if enters { "no-enter" } else { "no-cursor" };
                // The clip has arrived, so there is no need for our window.
                self.aside(self.say(key, &[("why", &self.reason(&why))]))
            }
            Outcome::OnlyCopied(Why::Blocked(why)) => {
                Done::Pasted(Pasted::OnlyCopied(why), self.aim.chosen())
            }
            Outcome::OnlyCopied(_) if self.late.get() == Late::BeforePaste => Done::TooLateToPaste,
            Outcome::OnlyCopied(Why::KeysHeld) => self.failed("keys-held"),
            Outcome::OnlyCopied(why @ Why::Partly(_)) => {
                self.told(self.say("perhaps-pasted", &[("why", &self.reason(&why))]))
            }
            Outcome::OnlyCopied(why) => {
                self.told(self.say("only-copied", &[("why", &self.reason(&why))]))
            }
            Outcome::Replaced => self.failed("replaced"),
            Outcome::NotCopied(_) if self.late.get() == Late::BeforeCopy => Done::TooLate,
            Outcome::NotCopied(e) => Done::NotPasted(e, self.aim.chosen()),
            Outcome::Nothing => self.failed("nothing"),
        })
    }

    /// The part of a sentence after its colon.
    fn reason(&self, why: &Why) -> String {
        let key = match why {
            Why::Blocked(Blocked::NeedsPermission) => "needs-permission",
            Why::Blocked(Blocked::ElevatedTarget) => "elevated-target",
            Why::Blocked(Blocked::NoTarget) => "no-target",
            Why::Blocked(Blocked::NotInFront) => "not-in-front",
            Why::TargetChanged => "target-changed",
            Why::Replaced => "replaced",
            Why::Ended => "ended",
            Why::KeysHeld => "keys-held",
            Why::Keys(e) | Why::Partly(e) => return e.to_string(),
        };
        self.say(&format!("why.{key}"), &[])
    }

    fn used(&self, clips: &[ClipId]) {
        let _ = self.turn.borrow().jobs.send(Job::Used(clips.to_vec()));
    }

    fn pasted(&self, left_out: usize) -> Done {
        if left_out > 0 {
            let count = self.order.lang.number(left_out as u64);
            self.remark(self.say("left-out", &[("count", &count)]));
        }
        Done::Pasted(Pasted::Sent, self.aim.chosen())
    }

    fn say_how_far(&self, done: usize, all: usize) {
        let count = |n: usize| self.order.lang.number(n as u64);
        let said = self.say("how-far", &[("done", &count(done)), ("all", &count(all))]);
        (self.turn.borrow().done)(self.aside(said));
    }

    fn remark(&self, text: String) {
        (self.turn.borrow().done)(Done::Remark(text));
    }

    fn say(&self, key: &str, values: &[(&str, &str)]) -> String {
        self.order.lang.say(&format!("paste.{key}"), values)
    }

    fn failed(&self, key: &str) -> Done {
        self.told(self.say(key, &[]))
    }

    fn not_pasted(&self, why: &str) -> Done {
        self.told(format!("Not pasted: {why}"))
    }

    fn told(&self, text: String) -> Done {
        Done::Failed(text, self.aim.chosen())
    }

    /// Told without our window.
    fn aside(&self, text: String) -> Done {
        let here = false;
        Done::Failed(
            text,
            Chosen {
                here,
                ..self.aim.chosen()
            },
        )
    }
}

impl<F: Fn(Done)> System for Desk<'_, F> {
    type Window = Target;

    fn target(&self) -> Option<Target> {
        let is_over = self.late.get() != Late::No || self.is_open_again();
        self.window().filter(|_| !is_over)
    }

    fn write_clipboard(&self, formats: &[Format]) -> Result<(), Error> {
        self.turn.borrow_mut().read_what_nobody_has(false);
        // The person may have copied something else since.
        if self.is_too_late() {
            self.late.set(Late::BeforeCopy);
            return Err(Error::Busy);
        }
        let mut turn = self.turn.borrow_mut();
        turn.write(formats)?;
        let number = turn.clipboard.number();
        if turn.clipboard.holds_own_copy() {
            turn.looked_at = number;
        }
        if !self.takes_clipboard.take() {
            let text = text_of(formats).unwrap_or_default();
            turn.text = (text.len() <= MAX_FILLED).then(|| text.to_string());
        }
        drop(turn);
        if self.is_too_late() {
            self.late.set(Late::BeforePaste);
        }
        Ok(())
    }

    fn holds_own_copy(&self) -> bool {
        self.turn.borrow().clipboard.holds_own_copy()
    }

    fn bring_forward(&self, window: &Target) -> Result<(), Blocked> {
        self.turn.borrow().clipboard.bring_forward(window)
    }

    fn paste_if_in_front(&self, window: &Target, keys: &[Keystroke]) -> Result<Pasted, Error> {
        self.turn.borrow().clipboard.paste_if_in_front(window, keys)
    }

    fn type_text(
        &self,
        window: &Target,
        text: &str,
        delay: Duration,
        stop: &AtomicBool,
    ) -> Result<Typed, Error> {
        let turn = self.turn.borrow();
        turn.clipboard.type_text(window, text, delay, stop)
    }

    fn wait_for_modifiers_up(&self, limit: Duration) -> bool {
        self.turn.borrow().clipboard.wait_for_modifiers_up(limit)
    }

    fn pause(&self, time: Duration) {
        thread::sleep(time);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::{Requests, spawn};
    use crate::recording::Recording;
    use crate::settings::AppKeystrokes;
    use hoardling_core::{App, Capture, Origin};
    use hoardling_sys::Platform;
    use hoardling_sys::fake::Fake;
    use std::path::Path;
    use std::sync::mpsc::{Receiver, Sender};

    const PASTE: What = What::Paste {
        plain: false,
        enter: false,
    };
    const PASTE_KEYS: &str = if cfg!(target_os = "macos") {
        "Cmd+V"
    } else {
        "Ctrl+V"
    };
    const LINE_END: &str = if cfg!(windows) { "\r\n" } else { "\n" };
    const PATIENCE: Duration = Duration::from_secs(20);

    fn format(name: &str, text: &str) -> Format {
        Format {
            name: name.into(),
            data: text.into(),
        }
    }

    fn text(text: &str) -> Stored {
        Stored {
            formats: vec![format("text/plain", text)],
            template: false,
        }
    }

    fn template(written: &str) -> Stored {
        Stored {
            template: true,
            ..text(written)
        }
    }

    fn files(addresses: &str) -> Stored {
        Stored {
            formats: vec![format("text/uri-list", addresses)],
            template: false,
        }
    }

    fn gone() -> Stored {
        Stored {
            formats: Vec::new(),
            template: false,
        }
    }

    fn order(what: What, clips: &[i64]) -> Order {
        Order {
            clips: clips.iter().map(|id| ClipId(*id)).collect(),
            what,
            answers: Vec::new(),
            settings: Settings::default(),
            lang: Arc::new(Lang::new("en", &[])),
            own_keys: true,
        }
    }

    /// Answers with the clips, of which the first one has the id 1.
    fn history(asked: Receiver<Job>, clips: Vec<Stored>, slow: Duration, used: Sender<ClipId>) {
        for job in asked {
            match job {
                Job::Read { id, to } => {
                    thread::sleep(slow);
                    let clip = &clips[id.0 as usize - 1];
                    let _ = to.send(Ok(Stored {
                        formats: clip.formats.clone(),
                        template: clip.template,
                    }));
                }
                Job::Used(ids) => ids.iter().for_each(|id| used.send(*id).unwrap()),
                _ => {}
            }
        }
    }

    struct Thread {
        fake: Fake,
        requests: Requests,
        done: Receiver<Done>,
        used: Receiver<ClipId>,
    }

    impl Thread {
        fn new(clips: Vec<Stored>) -> Thread {
            Thread::slow(clips, Duration::ZERO)
        }

        fn slow(clips: Vec<Stored>, slow: Duration) -> Thread {
            let fake = Fake::default();
            fake.remember_target();
            let (jobs, asked) = mpsc::channel();
            let (tell_used, used) = mpsc::channel();
            thread::spawn(move || history(asked, clips, slow, tell_used));
            let (tell, done) = mpsc::channel();
            let loaded = Settings::load(Path::new("no such folder"));
            let lang = Arc::new(Lang::new("en", &[]));
            let recording = Arc::new(Recording::new(&loaded, lang));
            let done_with = move |done| {
                let _ = tell.send(done);
            };
            let requests = spawn(fake.clipboard(), recording, jobs, done_with).unwrap();
            Thread {
                fake,
                requests,
                done,
                used,
            }
        }

        fn begin(&self, order: Order) {
            let aim = self.requests.aim(Platform::target(&self.fake), true);
            self.requests.paste(order, aim);
        }

        /// Everything that is said about what has begun, in order.
        fn said(&self) -> Vec<String> {
            // A paste of long ago ends in its own words.
            let mut aim = self.requests.aim(Platform::target(&self.fake), true);
            aim.at -= Duration::from_secs(3);
            self.requests.paste(order(What::Copy, &[1]), aim);
            let mut said = Vec::new();
            loop {
                let one = match self.done.recv_timeout(PATIENCE).expect("an answer") {
                    Done::Failed(text, _) if text.contains("so it was not copied") => return said,
                    Done::Failed(text, _) | Done::Remark(text) => text,
                    Done::Pasted(Pasted::Sent, _) => "pasted".into(),
                    Done::Pasted(Pasted::OnlyCopied(why), _) => format!("{why:?}"),
                    Done::NotPasted(e, _) => e.to_string(),
                    Done::TooLate => "too late".into(),
                    Done::TooLateToPaste => "too late to paste".into(),
                    Done::NotRead(_) | Done::NoCopy { .. } => continue,
                };
                said.push(one);
            }
        }

        fn carry_out(&self, order: Order) -> Vec<String> {
            self.begin(order);
            self.said()
        }

        /// The keys that arrived, each with the text that was on the clipboard.
        fn sent(&self) -> Vec<(Vec<Keystroke>, String)> {
            let sent = self.fake.sent().into_iter();
            let text = |formats: &[Format]| text_of(formats).unwrap_or_default().to_string();
            sent.map(|sent| (sent.keys, text(&sent.clipboard)))
                .collect()
        }

        fn copy(&self, text: &str) {
            let capture = Capture {
                formats: vec![format("text/plain", text)],
                source_app: None,
                at: 0,
                origin: Origin::default(),
            };
            let source = Source {
                program: Some("Mail".into()),
                ..Source::default()
            };
            self.fake.copy(capture, vec![source]);
        }

        fn used(&self) -> Vec<i64> {
            self.used.try_iter().map(|id| id.0).collect()
        }
    }

    fn keys(names: &str) -> Vec<Keystroke> {
        let names = names.split(' ');
        names.map(|name| Keystroke::parse(name).unwrap()).collect()
    }

    fn pasted(text: &str) -> (Vec<Keystroke>, String) {
        (keys(PASTE_KEYS), text.into())
    }

    #[test]
    fn several_clips_are_pasted_as_picked_and_enter_comes_last() {
        let thread = Thread::new(vec![text("one"), text("two"), text("three")]);
        let what = What::Paste {
            plain: false,
            enter: true,
        };
        assert_eq!(thread.carry_out(order(what, &[3, 1, 2])), ["pasted"]);
        let enter = (keys("Enter"), "two".to_string());
        let all = [pasted("three"), pasted("one"), pasted("two"), enter];
        assert_eq!(thread.sent(), all);
        assert_eq!(thread.used(), [3, 1, 2]);
    }

    #[test]
    fn the_rest_stays_out_of_a_window_that_was_opened_meanwhile() {
        let thread = Thread::new(vec![text("one"), text("two"), text("three")]);
        let mut order = order(PASTE, &[1, 2, 3]);
        order.settings.paste_delay = 500;
        thread.begin(order);
        while thread.fake.sent().is_empty() {
            thread::sleep(Duration::from_millis(1));
        }
        thread.fake.put_in_front(Some(2));
        assert_eq!(thread.said(), ["Pasted 1 of 3 clips.", "NotInFront"]);
        assert_eq!(thread.sent(), [pasted("one")]);
        assert_eq!(thread.fake.written(), text("two").formats);
    }

    #[test]
    fn a_missing_clip_ends_a_paste_of_several_and_is_said() {
        let thread = Thread::new(vec![text("one"), gone(), text("three")]);
        let said = thread.carry_out(order(PASTE, &[1, 2, 3]));
        let gone = "That clip is no longer there.";
        assert_eq!(said, ["Pasted 1 of 3 clips.", gone]);
        assert_eq!(thread.sent(), [pasted("one")]);
    }

    #[test]
    fn joined_clips_are_one_paste_with_the_separator() {
        let clips = vec![text("one"), text("two"), files("file:///home/a.txt")];
        let thread = Thread::new(clips);
        let mut order = order(What::Joined, &[2, 3, 1]);
        order.settings.paste_separator = ", ".into();
        let left_out = "Left out, because there was nothing in it to paste: 1.";
        assert_eq!(thread.carry_out(order), [left_out, "pasted"]);
        assert_eq!(thread.sent(), [pasted("two, one")]);
        assert_eq!(thread.used(), [2, 3, 1]);
    }

    #[test]
    fn files_are_pasted_as_their_paths_or_names() {
        let clips = vec![
            files("file:///home/a%20b.txt\r\nfile:///home/c.txt"),
            text("one"),
        ];
        let thread = Thread::new(clips);
        thread.carry_out(order(What::Paths, &[1]));
        thread.carry_out(order(What::Names, &[1]));
        let paths = format!("/home/a b.txt{LINE_END}/home/c.txt");
        let names = format!("a b.txt{LINE_END}c.txt");
        assert_eq!(thread.sent(), [pasted(&paths), pasted(&names)]);
        // Nothing takes the place of what is on the clipboard.
        let said = thread.carry_out(order(What::Paths, &[2]));
        let nothing = "Not pasted, because there is nothing in it to paste.";
        assert_eq!(said, [nothing]);
        assert_eq!(text_of(&thread.fake.written()), Some(&*names));
    }

    #[test]
    fn a_copy_sends_no_key_and_does_not_count_as_a_paste() {
        let thread = Thread::new(vec![text("one"), gone()]);
        // Whichever window is in front by then.
        let aim = thread.requests.aim(Platform::target(&thread.fake), true);
        thread.fake.put_in_front(Some(2));
        thread.fake.remember_target();
        thread.requests.paste(order(What::Copy, &[1]), aim);
        assert_eq!(thread.said(), ["Copied."]);
        assert_eq!(thread.fake.written(), text("one").formats);
        assert!(thread.sent().is_empty());
        assert_eq!(thread.used(), []);
        let gone = "That clip is no longer there.";
        assert_eq!(thread.carry_out(order(What::Copy, &[2])), [gone]);
        assert_eq!(thread.fake.written(), text("one").formats);
    }

    fn line(clips: &[i64], answers: &[(&str, &str)]) -> (What, Arc<AtomicBool>) {
        let ended = Arc::new(AtomicBool::new(false));
        let clips = clips.iter().map(|id| ClipId(*id)).collect();
        let owned = |(name, answer): &(&str, &str)| (name.to_string(), answer.to_string());
        let answers = answers.iter().map(owned).collect();
        let line = Line::new(clips, answers, ended.clone());
        (What::Next(Arc::new(Mutex::new(line))), ended)
    }

    #[test]
    fn a_line_gives_one_clip_for_each_press() {
        let thread = Thread::new(vec![text("one"), gone(), text("three")]);
        let (next, _) = line(&[3, 2, 1], &[]);
        let press = || thread.carry_out(order(next.clone(), &[]));
        assert_eq!(press(), ["Pasted 1 of 3 clips.", "pasted"]);
        assert_eq!(thread.sent(), [pasted("three")]);
        let passed = "Clips that are gone or empty and were passed over: 1.";
        let last = format!("{passed} Pasted 2 of 3 clips. The line is finished.");
        assert_eq!(press(), [last.as_str(), "pasted"]);
        assert_eq!(thread.sent(), [pasted("three"), pasted("one")]);
        assert_eq!(thread.used(), [3, 1]);
        let over = "No clip is in line. Choose some and use “Paste one after another” first.";
        assert_eq!(press(), [over]);
        assert_eq!(thread.sent().len(), 2);
    }

    #[test]
    fn a_line_ends_with_its_last_clip_even_if_that_one_is_gone() {
        let thread = Thread::new(vec![gone()]);
        let (next, _) = line(&[1], &[]);
        let passed = "Clips that are gone or empty and were passed over: 1.";
        let said = thread.carry_out(order(next, &[]));
        assert_eq!(said, [format!("{passed} The line is finished.")]);
    }

    #[test]
    fn a_line_that_was_ended_pastes_nothing_more() {
        let thread = Thread::new(vec![text("one"), text("two")]);
        let (next, ended) = line(&[1, 2], &[]);
        thread.carry_out(order(next.clone(), &[]));
        ended.store(true, Ordering::Relaxed);
        thread.carry_out(order(next, &[]));
        assert_eq!(thread.sent(), [pasted("one")]);
    }

    #[test]
    fn a_clip_in_line_comes_again_if_the_keys_were_held() {
        let thread = Thread::new(vec![text("one")]);
        let (next, _) = line(&[1], &[]);
        thread.fake.hold_modifiers(true);
        let said = thread.carry_out(order(next.clone(), &[]));
        assert!(
            said[0].contains("the keys were still held down"),
            "{said:?}"
        );
        assert!(thread.sent().is_empty());
        thread.fake.hold_modifiers(false);
        thread.carry_out(order(next, &[]));
        assert_eq!(thread.sent(), [pasted("one")]);
    }

    #[test]
    fn presses_that_waited_for_the_one_before_are_not_late() {
        let slow = Duration::from_millis(800);
        let clips = vec![text("one"), text("two"), text("three"), text("four")];
        let thread = Thread::slow(clips, slow);
        let (next, _) = line(&[1, 2, 3, 4], &[]);
        for _ in 0..4 {
            thread.begin(order(next.clone(), &[]));
        }
        thread.said();
        let all = ["one", "two", "three", "four"].map(pasted);
        assert_eq!(thread.sent(), all);
    }

    #[test]
    fn the_answers_go_into_every_template() {
        let clips = vec![
            template("Dear {=ask:Name},"),
            template("{=ask:Place}, {=ask:Name}"),
            text("{=ask:Name}"),
        ];
        let answers = [("Name", "Ada"), ("Place", "Bonn")];
        let thread = Thread::new(clips);
        let mut order = order(What::Joined, &[1, 2, 3]);
        order.answers = answers.map(|(a, b)| (a.into(), b.into())).to_vec();
        order.settings.paste_separator = "|".into();
        thread.carry_out(order);
        let joined = "Dear Ada,|Bonn, Ada|{=ask:Name}";
        assert_eq!(thread.sent(), [pasted(joined)]);
        let (next, _) = line(&[2], &answers);
        thread.carry_out(super::tests::order(next, &[]));
        assert_eq!(thread.sent()[1], pasted("Bonn, Ada"));
    }

    #[test]
    fn a_template_that_asks_for_something_else_by_now_is_not_pasted() {
        let thread = Thread::new(vec![template("{=ask:Name} {=ask:Place}")]);
        let mut one = order(PASTE, &[1]);
        one.answers = vec![("Name".into(), "Ada".into())];
        let said = thread.carry_out(one);
        assert!(said[0].contains("asks for something else"), "{said:?}");
        assert_eq!(thread.fake.written(), []);
        // In a line it makes room for the next one.
        let (next, _) = line(&[1], &[]);
        let said = thread.carry_out(order(next, &[]));
        assert!(said[0].contains("passed over: 1"), "{said:?}");
    }

    #[test]
    fn a_template_takes_the_text_that_was_copied_before_it() {
        let clips = vec![template("<{=clipboard}>"), text("ours")];
        let thread = Thread::new(clips);
        thread.carry_out(order(PASTE, &[1]));
        thread.copy("theirs");
        for _ in 0..2 {
            thread.carry_out(order(PASTE, &[1]));
        }
        // Our own copy cannot be read back.
        thread.carry_out(order(PASTE, &[2]));
        for _ in 0..2 {
            thread.carry_out(order(PASTE, &[1]));
        }
        let all = ["<>", "<theirs>", "<theirs>", "ours", "<ours>", "<ours>"];
        assert_eq!(thread.sent(), all.map(pasted));
    }

    #[test]
    fn a_template_is_not_pasted_with_a_hole_for_the_clipboard() {
        let thread = Thread::new(vec![template("<{=clipboard}>")]);
        thread.copy(&"a".repeat(MAX_FILLED + 1));
        let said = thread.carry_out(order(PASTE, &[1]));
        assert!(said[0].starts_with("Not pasted, "), "{said:?}");
        thread.fake.refuse("read");
        thread.copy("theirs");
        let said = thread.carry_out(order(PASTE, &[1]));
        assert!(said[0].starts_with("Not pasted, "), "{said:?}");
        assert_eq!(thread.fake.written(), []);
    }

    #[test]
    fn the_cursor_goes_to_its_place_unless_enter_follows() {
        let thread = Thread::new(vec![template("Dear {=cursor},")]);
        thread.carry_out(order(PASTE, &[1]));
        let left = (keys("Left"), "Dear ,".to_string());
        assert_eq!(thread.sent(), [pasted("Dear ,"), left.clone()]);
        // Neither would it be right between two clips.
        thread.carry_out(order(PASTE, &[1, 1]));
        assert_eq!(
            thread.sent().iter().filter(|sent| **sent == left).count(),
            1
        );
        let what = What::Paste {
            plain: false,
            enter: true,
        };
        thread.carry_out(order(what, &[1]));
        assert_eq!(thread.sent().last().unwrap().0, keys("Enter"));
    }

    #[test]
    fn the_keys_are_those_of_the_app_unless_it_has_more_rights() {
        let thread = Thread::new(vec![text("one")]);
        thread.fake.set_app(App {
            program: Some("oldterm.exe".into()),
            ..App::default()
        });
        for (own_keys, sent) in [(true, "Shift+Insert"), (false, PASTE_KEYS)] {
            let mut order = order(PASTE, &[1]);
            order.settings.app_keystrokes = vec![AppKeystrokes {
                app: "oldterm.exe".into(),
                copy: Vec::new(),
                paste: vec!["Shift+Insert".into()],
            }];
            order.own_keys = own_keys;
            thread.carry_out(order);
            assert_eq!(thread.sent().last().unwrap().0, keys(sent));
        }
    }

    #[test]
    fn typing_leaves_the_clipboard_alone() {
        let clips = vec![text("one"), text("one\ntwo"), files("file:///home/a.txt")];
        let thread = Thread::new(clips);
        let typed = |agreed, clip| thread.carry_out(order(What::Type { agreed }, &[clip]));
        assert_eq!(typed(false, 1), ["pasted"]);
        assert_eq!(thread.used(), [1]);
        let said = typed(false, 2);
        assert!(said[0].starts_with("Nothing was typed"), "{said:?}");
        assert_eq!(thread.fake.typed(), "one");
        assert_eq!(typed(true, 2), ["pasted"]);
        assert_eq!(thread.fake.typed(), "oneone\ntwo");
        assert_eq!(typed(true, 3), ["This clip has no text to type."]);
        assert_eq!(thread.fake.written(), []);
        assert!(thread.sent().is_empty());
    }

    #[test]
    fn a_history_that_answers_late_leaves_everything_alone() {
        let slow = LATEST + Duration::from_millis(500);
        for what in [PASTE, What::Joined, What::Type { agreed: true }] {
            let thread = Thread::slow(vec![text("one")], slow);
            assert_eq!(thread.carry_out(order(what, &[1])), ["too late"]);
            assert_eq!(thread.fake.written(), []);
            assert_eq!(thread.fake.typed(), "");
            assert_eq!(thread.used(), []);
        }
    }

    #[test]
    fn the_wait_before_a_paste_does_not_make_it_late() {
        let thread = Thread::new(vec![text("one")]);
        let mut order = order(PASTE, &[1]);
        order.settings.paste_delay = 2100;
        assert_eq!(thread.carry_out(order), ["pasted"]);
        assert_eq!(thread.sent(), [pasted("one")]);
    }
}
