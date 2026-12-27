//! The copy buffers at work: `crate::buffers` with the clipboard, the rules and the history that this
//! thread has.

use super::{Chosen, Done, LATEST, LOOK, TRIES, Turn, lock};
use crate::buffers::{Buffers, Change, Content, Front, Refused, Slots, System, Taken};
use crate::recording::{Judged, Recording};
use crate::worker::Job;
use hoardling_core::template::MAX_FILLED;
use hoardling_core::{Format, Source};
use hoardling_sys::keep::{self, Whole};
use hoardling_sys::keystroke::{Copied, Keystroke};
use hoardling_sys::{Error, Fields, Target};
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

/// What the buffers reach for one order, or for one change of the clipboard.
struct Glue<'a, F> {
    turn: &'a Turn<F>,
    recording: Arc<Recording>,
    /// `Shared::histories` for the history that has the buffers.
    history: u64,
    /// For copying what is selected.
    keys: Vec<Keystroke>,
    /// What the rules did to the last copy.
    remarks: RefCell<Vec<String>>,
    /// The number of the last copy that was taken.
    taken: Cell<Option<i64>>,
    /// The program may take its time to answer, and a mark was there before that.
    began: Instant,
}

impl<F: Fn(Done)> Turn<F> {
    /// Copies what is selected into this buffer, and gives what else there is to say. An error is a
    /// sentence too.
    pub(super) fn copy_to_buffer(
        &self,
        slot: u8,
        front: Front<Target>,
        keys: Vec<Keystroke>,
        history: u64,
    ) -> Result<Vec<String>, &'static str> {
        self.let_take();
        self.read_what_nobody_has(false);
        if !self.clipboard.holds_own_copy() {
            // It can be about something from before a pause.
            self.text.take();
        }
        self.history.set(history);
        let glue = self.glue(keys);
        let copied = self.with_buffers(|buffers| buffers.copy(&glue, &mut &glue, slot, front));
        let mut remarks = glue.remarks.take();
        remarks.extend(copied?.map(String::from));
        Ok(remarks)
    }

    /// What this buffer holds, and what else there is to say.
    pub(super) fn buffer_contents(
        &self,
        slot: u8,
        history: u64,
    ) -> Result<(Vec<Format>, Option<&'static str>), &'static str> {
        self.history.set(history);
        let glue = self.glue(Vec::new());
        self.with_buffers(|buffers| buffers.contents(&glue, &mut &glue, slot))
    }

    /// Whether what is on the clipboard now is not to be recorded, because a buffer copy has left it
    /// there. The late answer of an app goes into its buffer before.
    pub(super) fn is_of_buffers(&self) -> bool {
        // Then this comes from a copy into a buffer, which has looked itself.
        if self.buffers.try_borrow_mut().is_err() {
            return false;
        }
        let glue = self.glue(Vec::new());
        let change = self.with_buffers(|buffers| buffers.changed(&glue, &mut &glue));
        if let Change::Late(said) = change {
            self.tell(said);
        }
        self.buffers.borrow().is_there(&glue)
    }

    pub(super) fn waits_for_answer(&self) -> bool {
        self.buffers.borrow().left_at().is_some()
    }

    /// Something of ours has taken the place of what was there, or the clipboard was emptied.
    pub(super) fn has_written(&self) {
        if let Ok(mut buffers) = self.buffers.try_borrow_mut() {
            buffers.wrote(&self.glue(Vec::new()));
        }
    }

    /// The buffers of another history are other ones.
    pub(super) fn forget_buffers(&self) {
        let glue = self.glue(Vec::new());
        if let Some(said) = self.with_buffers(|buffers| buffers.forget(&glue, &mut &glue)) {
            self.tell(said);
        }
    }

    /// This takes the place of what was said right after the key, such as that nothing was copied.
    fn tell(&self, said: &str) {
        let chosen = Chosen {
            at: Instant::now(),
            here: false,
            stays: false,
        };
        (self.done)(Done::Failed(said.into(), chosen));
    }

    /// Gives back what is still due. The history has to be open for it.
    pub(super) fn end_buffers(&self) -> Result<(), &'static str> {
        let glue = self.glue(Vec::new());
        self.with_buffers(|buffers| buffers.quit(&glue, &mut &glue))
    }

    /// The number under which something is there that had this one before a buffer copy.
    pub(super) fn number_now(&self, number: i64) -> i64 {
        let (first, last) = self.moved.get();
        match (first..=last).contains(&number) {
            true => last,
            false => number,
        }
    }

    fn glue(&self, keys: Vec<Keystroke>) -> Glue<'_, F> {
        Glue {
            turn: self,
            recording: lock(&self.shared.recording).clone(),
            history: self.history.get(),
            keys,
            remarks: RefCell::default(),
            taken: Cell::default(),
            began: Instant::now(),
        }
    }

    /// Takes note of what the work has put on the clipboard. For everybody else that is what was there
    /// before.
    fn with_buffers<T>(&self, work: impl FnOnce(&mut Buffers<Whole, Target>) -> T) -> T {
        let mut buffers = self.buffers.borrow_mut();
        let before = buffers.left_at();
        let before = before.unwrap_or_else(|| self.clipboard.same_since());
        let came_of_it = work(&mut buffers);
        // Taken before the question, or a copy made in between would never be read.
        let change = self.clipboard.number();
        if change != self.looked_at.get() && buffers.is_there(&self.glue(Vec::new())) {
            self.looked_at.set(change);
            self.keep_ours(before, change);
            let (first, last) = self.moved.get();
            let first = if before > last { before } else { first };
            self.moved.set((first, change));
            // Otherwise it is the text from before a template, see `clipboard_text`. What could not be
            // given back yet is not there.
            if self.text.borrow().is_none() && self.clipboard.holds_own_copy() {
                let text = self.clipboard.text(MAX_FILLED);
                self.text.replace(text.ok().map(Option::unwrap_or_default));
            }
            (self.done)(Done::NoCopy {
                change,
                own: true,
                rule: None,
            });
        }
        came_of_it
    }
}

impl<F: Fn(Done)> Glue<'_, F> {
    /// Waits for the history, which can be busy for long. What the person copies meanwhile is read, or
    /// the next copy would take its place unseen.
    fn wait_for<T>(&self, answer: &mpsc::Receiver<T>) -> Result<T, RecvTimeoutError> {
        let until = Instant::now() + LATEST;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match answer.recv_timeout(left.min(LOOK)) {
                Err(RecvTimeoutError::Timeout) if !left.is_zero() => {}
                came => return came,
            }
            // What was taken and could not be replaced yet is no copy of theirs.
            let is_taken = self.taken.get().is_some_and(|number| self.same(number));
            if !is_taken && !self.holds_own_copy() {
                self.turn.read_what_nobody_has(false);
            }
        }
    }
}

impl<F: Fn(Done)> System for Glue<'_, F> {
    type Kept = Whole;
    type Target = Target;

    fn number(&self) -> i64 {
        self.turn.clipboard.number()
    }

    fn same(&self, number: i64) -> bool {
        self.turn.clipboard.same(number)
    }

    fn holds_own_copy(&self) -> bool {
        self.turn.clipboard.holds_own_copy()
    }

    fn now(&self) -> Instant {
        Instant::now()
    }

    /// What the person has copied belongs into the history, and once it is put back it is ours.
    fn keep(&self) -> Result<Option<Whole>, Error> {
        for _ in 0..TRIES {
            let number = self.number();
            self.turn.read_what_nobody_has(false);
            let kept = self.turn.clipboard.keep()?;
            if self.same(number) {
                return Ok(kept);
            }
        }
        Err(Error::Busy)
    }

    fn put_back(&self, kept: &Whole) -> Result<i64, Error> {
        self.turn.clipboard.put_back(kept)
    }

    fn take(&self, target: &Target) -> Result<Taken, Error> {
        let is_marked = Cell::new(false);
        let want = |source: &Source| {
            is_marked.set(source.private);
            if source.private {
                // It can be about what the same program has copied right before, which the history has.
                let marked = Job::MarkedPrivate(Box::new(source.clone()), self.began, None);
                let _ = self.turn.jobs.send(marked);
            }
            self.recording.rules().before_reading(source)
        };
        let with = Fields {
            private: false,
            ..self.recording.fields()
        };
        let taken = self.turn.clipboard.take(target, &want, with)?;
        self.taken.set(Some(taken.number));
        let content = match taken.content {
            keep::Content::Copied(copied) => match self.recording.judge(*copied) {
                Judged::Save(clip, mut remarks, uncleaned) => {
                    remarks.extend(uncleaned);
                    self.remarks.replace(remarks);
                    Content::Formats(clip.formats)
                }
                Judged::LeftOut(Some(_)) => Content::LeftOut,
                Judged::LeftOut(None) => Content::Nothing,
            },
            keep::Content::Private if is_marked.get() => Content::Private,
            keep::Content::Private => Content::LeftOut,
            keep::Content::Nothing => Content::Nothing,
            keep::Content::TooLarge => Content::TooLarge,
        };
        Ok(Taken {
            content,
            program: taken.program,
            number: taken.number,
        })
    }

    fn program(&self, target: &Target) -> Option<String> {
        let app = self.turn.clipboard.app_of(target)?;
        // As `take` names it.
        if cfg!(target_os = "macos") {
            app.path
        } else {
            app.program
        }
    }

    fn copy(&self, target: &Target) -> Result<Copied, Error> {
        self.turn.clipboard.copy_from(target, &self.keys)
    }

    fn pause(&self, time: Duration) {
        thread::sleep(time);
    }
}

impl<F: Fn(Done)> Slots for &Glue<'_, F> {
    fn set_buffer(&mut self, slot: u8, formats: &[Format]) -> Result<(), Refused> {
        let (to, filled) = mpsc::channel();
        // Goes to whoever is first: the history when it begins, or we when it took too long. What we have
        // called not saved must not be saved after all.
        let settled = Arc::new(AtomicBool::new(false));
        let (begun, shared, history) = (settled.clone(), self.turn.shared.clone(), self.history);
        let is_wanted = move || {
            !begun.swap(true, Ordering::SeqCst)
                && shared.histories.load(Ordering::SeqCst) == history
        };
        let job = Job::SetBuffer(slot, formats.to_vec(), to, Box::new(is_wanted));
        let _ = self.turn.jobs.send(job);
        let filled = self.wait_for(&filled).or_else(|_| {
            if settled.swap(true, Ordering::SeqCst) {
                filled.recv().map_err(drop)
            } else {
                Err(())
            }
        });
        filled.unwrap_or(Err(Refused::Failed))
    }

    fn buffer(&self, slot: u8) -> Result<Vec<Format>, Refused> {
        let (to, held) = mpsc::channel();
        let _ = self.turn.jobs.send(Job::Buffer(slot, to));
        self.wait_for(&held).unwrap_or(Err(Refused::Failed))
    }
}
