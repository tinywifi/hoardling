//! Copy to and paste from three buffers beside the system clipboard. The
//! contents are kept by the store, on disk.

use hoardling_core::Format;
use hoardling_sys::keystroke::Copied;
use hoardling_sys::{Blocked, Error, Pasted};
use std::time::{Duration, Instant};

/// How long after the copy keys a late answer still counts as theirs.
pub const LATE: Duration = Duration::from_secs(3);
const TRIES: u32 = 10;
const RETRY_AFTER: Duration = Duration::from_millis(50);

const NO_BUFFER: &str = "There is no such buffer. Use buffer 1, 2 or 3.";
const NO_TARGET: &str = "There is no window to work in. Click into one and press the keys again.";
const NEEDS_PERMISSION: &str = "Hoardling may not send keys yet. Allow it in the system settings.";
const ELEVATED: &str =
    "That window runs as administrator, so Hoardling cannot send keys to it. Nothing was changed.";
const NOT_IN_FRONT: &str = "That window is not in front any more, so nothing was done. Try again.";
const BUSY: &str = "Another program is using the clipboard, so nothing was done. Try again.";
const CANNOT_KEEP: &str = "What is on the clipboard now could not be put back afterwards, so nothing was copied. Copy something else first.";
const NOTHING: &str = "Nothing was copied. Select something and try again.";
const UNREADABLE: &str = "The selection could not be read, so the buffer was not changed.";
const INTERRUPTED: &str = "Another program copied at the same time, so the buffer was not changed and the clipboard holds that newer copy.";
const TOO_BIG: &str =
    "The selection is larger than a buffer may be, so the buffer was not changed.";
const PRIVATE: &str = "This copy is private or your rules leave it out. Buffers are saved to disk, so it was not put into one.";
const NOT_SAVED: &str = "The buffer could not be saved, so it was not changed.";
const NOT_LOADED: &str = "The buffer could not be read, so nothing was pasted.";
const NOT_PUT_BACK: &str = "Your clipboard could not be put back yet. Hoardling still has it: close what is using the clipboard and press a buffer key again.";
const LATE_ANSWER: &str =
    "The app answered late. The selection is in the buffer and the clipboard is as it was.";
const NOT_PASTED: &str = "The buffer is on the clipboard but was not pasted. Paste it yourself.";

pub struct Taken {
    /// `None` if the history would not take it either: marked private, or left
    /// out by a rule.
    pub formats: Option<Vec<Format>>,
    /// The program that made this copy, if the system could tell.
    pub program: Option<String>,
}

/// Where the contents are: `set_buffer` and `buffer` of the store.
pub trait Slots {
    /// Slots are 1 to 3. No formats at all empties one.
    fn set_buffer(&mut self, slot: u8, formats: &[Format]) -> Result<(), Refused>;
    fn buffer(&self, slot: u8) -> Result<Vec<Format>, Refused>;
}

/// Why the store did not do it.
pub enum Refused {
    TooLarge,
    Failed,
}

/// What the buffers need from the system. All calls come from one thread.
pub trait System {
    /// Everything that is on the clipboard, marks included.
    type Kept;
    type Target: PartialEq;

    /// The system's count of clipboard changes, or 0 if it cannot be asked.
    fn number(&self) -> i64;
    /// `None` if not all of it can be put back exactly.
    fn keep(&self) -> Result<Option<Self::Kept>, Error>;
    fn put_back(&self, kept: &Self::Kept) -> Result<(), Error>;
    /// The new copy. Who made it is told even when it is private.
    fn take(&self) -> Result<Taken, Error>;
    fn write(&self, formats: &[Format]) -> Result<(), Error>;
    /// The window the person was in when they pressed the keys.
    fn target(&self) -> Option<Self::Target>;
    fn program(&self, target: &Self::Target) -> Option<String>;
    fn copy(&self, target: &Self::Target) -> Result<Copied, Error>;
    fn bring_forward(&self, target: &Self::Target) -> Result<(), Blocked>;
    fn paste(&self, target: &Self::Target) -> Result<Pasted, Error>;
    fn pause(&self, time: Duration);
}

/// What the recording does with a clipboard change.
#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    Record,
    Skip,
    /// Skip it, and show the sentence.
    Late(&'static str),
}

struct Waiting<K> {
    slot: u8,
    kept: K,
    program: String,
    number: i64,
    until: Instant,
}

pub struct Buffers<K> {
    /// The clipboard number that a buffer copy or paste left behind.
    ours: Option<i64>,
    /// What could not be put back, and the number at which it still may be.
    owed: Option<(i64, K)>,
    // shortcut: a late answer that never comes keeps the old content until the
    // next clipboard change or buffer key; add a timer if that memory matters.
    waiting: Option<Waiting<K>>,
}

impl<K> Default for Buffers<K> {
    fn default() -> Self {
        Buffers {
            ours: None,
            owed: None,
            waiting: None,
        }
    }
}

impl<K> Buffers<K> {
    /// Copies the selection into buffer 1, 2 or 3 and puts the clipboard back.
    /// The error is the sentence for the person.
    pub fn copy<S: System<Kept = K>>(
        &mut self,
        system: &S,
        slots: &mut impl Slots,
        slot: u8,
        now: Instant,
    ) -> Result<(), &'static str> {
        need_slot(slot)?;
        self.waiting = None;
        self.repay(system)?;
        let target = system.target().ok_or(NO_TARGET)?;
        let kept = match system.keep() {
            Ok(Some(kept)) => kept,
            Ok(None) => return Err(CANNOT_KEEP),
            Err(_) => return Err(BUSY),
        };
        let before = system.number();
        let program = system.program(&target);
        match system.copy(&target) {
            Ok(Copied::NotSent(why)) => return Err(blocked(why)),
            Ok(Copied::Nothing) if system.number() == before => {
                if let Some(program) = program {
                    self.waiting = Some(Waiting {
                        slot,
                        kept,
                        program,
                        number: before,
                        until: now + LATE,
                    });
                }
                return Err(NOTHING);
            }
            Err(_) if system.number() == before => return Err(NOTHING),
            // The clipboard changed, even if the system calls that nothing:
            // a private copy is one it cannot read.
            _ => {}
        }
        self.collect(system, slots, slot, program.as_deref(), kept)
    }

    /// Pastes what buffer 1, 2 or 3 holds. Afterwards the clipboard holds it too.
    pub fn paste<S: System<Kept = K>>(
        &mut self,
        system: &S,
        slots: &impl Slots,
        slot: u8,
    ) -> Result<(), &'static str> {
        need_slot(slot)?;
        let formats = slots.buffer(slot).map_err(|_| NOT_LOADED)?;
        if formats.is_empty() {
            return Err([
                "Buffer 1 is empty. Use Copy to buffer 1 first.",
                "Buffer 2 is empty. Use Copy to buffer 2 first.",
                "Buffer 3 is empty. Use Copy to buffer 3 first.",
            ][usize::from(slot - 1)]);
        }
        self.waiting = None;
        self.repay(system)?;
        let target = system.target().ok_or(NO_TARGET)?;
        system.bring_forward(&target).map_err(blocked)?;
        if system.target().as_ref() != Some(&target) {
            return Err(NOT_IN_FRONT);
        }
        system.write(&formats).map_err(|_| BUSY)?;
        self.ours = Some(system.number());
        match system.paste(&target) {
            Ok(Pasted::Sent) => Ok(()),
            _ => Err(NOT_PASTED),
        }
    }

    /// Ask this for every clipboard change before the recording reads it.
    pub fn changed<S: System<Kept = K>>(
        &mut self,
        system: &S,
        slots: &mut impl Slots,
        now: Instant,
    ) -> Change {
        let number = system.number();
        if number != 0 && self.ours == Some(number) {
            return Change::Skip;
        }
        if self.owed.as_ref().is_some_and(|(at, _)| *at != number) {
            self.owed = None;
        }
        let Some(waiting) = self.waiting.take_if(|w| w.number != number) else {
            return Change::Record;
        };
        if now > waiting.until {
            return Change::Record;
        }
        let Ok(taken) = system.take() else {
            return Change::Record;
        };
        if taken.program.as_deref() != Some(&waiting.program) {
            return Change::Record;
        }
        let seen = system.number();
        let stored = store(slots, waiting.slot, taken.formats);
        match self.put_back(system, waiting.kept, seen).and(stored) {
            Ok(()) => Change::Late(LATE_ANSWER),
            Err(sentence) => Change::Late(sentence),
        }
    }

    fn collect<S: System<Kept = K>>(
        &mut self,
        system: &S,
        slots: &mut impl Slots,
        slot: u8,
        expected: Option<&str>,
        kept: K,
    ) -> Result<(), &'static str> {
        let taken = system.take();
        // After the read: on Windows, promised data can raise it on delivery.
        let seen = system.number();
        let stored = match taken {
            Ok(taken) => {
                let other = matches!((expected, &taken.program), (Some(a), Some(b)) if a != b);
                if other {
                    // It is the newest thing the person has: leave it there.
                    return Err(INTERRUPTED);
                }
                store(slots, slot, taken.formats)
            }
            _ => Err(UNREADABLE),
        };
        self.put_back(system, kept, seen)?;
        stored
    }

    /// Puts `kept` back, unless the clipboard has changed since `seen`.
    fn put_back<S: System<Kept = K>>(
        &mut self,
        system: &S,
        kept: K,
        mut seen: i64,
    ) -> Result<(), &'static str> {
        for _ in 0..TRIES {
            if system.number() != seen {
                return Err(INTERRUPTED);
            }
            match system.put_back(&kept) {
                Ok(()) => {
                    self.ours = Some(system.number());
                    return Ok(());
                }
                Err(Error::Busy) => {}
                // A write that failed half way has changed the clipboard itself.
                Err(_) => seen = system.number(),
            }
            system.pause(RETRY_AFTER);
        }
        // The selection is still there, and it is not to be recorded either.
        self.ours = Some(seen);
        self.owed = Some((seen, kept));
        Err(NOT_PUT_BACK)
    }

    /// Tries again to put back what is owed. Nothing else may replace the
    /// clipboard before that has worked.
    fn repay<S: System<Kept = K>>(&mut self, system: &S) -> Result<(), &'static str> {
        match self.owed.take() {
            Some((seen, kept)) if system.number() == seen => self.put_back(system, kept, seen),
            _ => Ok(()),
        }
    }
}

fn need_slot(slot: u8) -> Result<(), &'static str> {
    (1..=3).contains(&slot).then_some(()).ok_or(NO_BUFFER)
}

fn store(
    slots: &mut impl Slots,
    slot: u8,
    formats: Option<Vec<Format>>,
) -> Result<(), &'static str> {
    let formats = formats.ok_or(PRIVATE)?;
    if formats.is_empty() {
        // Setting it would empty the buffer.
        return Err(UNREADABLE);
    }
    slots.set_buffer(slot, &formats).map_err(|e| match e {
        Refused::TooLarge => TOO_BIG,
        Refused::Failed => NOT_SAVED,
    })
}

fn blocked(why: Blocked) -> &'static str {
    match why {
        Blocked::NeedsPermission => NEEDS_PERMISSION,
        Blocked::ElevatedTarget => ELEVATED,
        Blocked::NoTarget => NO_TARGET,
        Blocked::NotInFront => NOT_IN_FRONT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;

    #[derive(Clone, PartialEq, Debug)]
    struct Clipboard {
        formats: Vec<Format>,
        program: Option<String>,
    }

    fn clip(text: &str, program: &str) -> Clipboard {
        Clipboard {
            formats: vec![Format {
                name: "text/plain".into(),
                data: text.as_bytes().to_vec(),
            }],
            program: Some(program.into()),
        }
    }

    /// What the app does when it gets the copy keys.
    enum Answer {
        Copies(Clipboard),
        /// Copies, but `copy_with` cannot read it and says nothing came.
        Unreadable(Clipboard),
        /// The same for a copy that is marked private.
        Private(Clipboard),
        NotSent(Blocked),
    }

    struct Fake {
        clipboard: RefCell<Clipboard>,
        number: Cell<i64>,
        answers: RefCell<VecDeque<Answer>>,
        /// How many of the next put backs find the clipboard busy.
        busy: Cell<u32>,
        keep_fails: Cell<bool>,
        unkeepable: Cell<bool>,
        /// Another program's copy that arrives while we wait to put back.
        interrupt: RefCell<Option<Clipboard>>,
        target: Cell<Option<u32>>,
        front: Cell<Result<(), Blocked>>,
        keys: Cell<u32>,
        pasted: RefCell<Vec<Vec<Format>>>,
        writes: Cell<u32>,
        private: Cell<bool>,
    }

    /// The store, with its limit on one clip.
    #[derive(Default)]
    struct Disk {
        buffers: [Vec<Format>; 3],
        broken: bool,
    }

    const MAX: usize = 1000;

    impl Slots for Disk {
        fn set_buffer(&mut self, slot: u8, formats: &[Format]) -> Result<(), Refused> {
            if self.broken {
                return Err(Refused::Failed);
            }
            if formats.iter().map(|f| f.data.len()).sum::<usize>() > MAX {
                return Err(Refused::TooLarge);
            }
            self.buffers[usize::from(slot - 1)] = formats.to_vec();
            Ok(())
        }

        fn buffer(&self, slot: u8) -> Result<Vec<Format>, Refused> {
            Ok(self.buffers[usize::from(slot - 1)].clone())
        }
    }

    impl Fake {
        fn new(on_clipboard: &str) -> Fake {
            Fake {
                clipboard: RefCell::new(clip(on_clipboard, "editor")),
                number: Cell::new(1),
                answers: RefCell::default(),
                busy: Cell::new(0),
                keep_fails: Cell::new(false),
                unkeepable: Cell::new(false),
                interrupt: RefCell::new(None),
                target: Cell::new(Some(7)),
                front: Cell::new(Ok(())),
                keys: Cell::new(0),
                pasted: RefCell::default(),
                writes: Cell::new(0),
                private: Cell::new(false),
            }
        }

        fn selects(self, text: &str) -> Fake {
            self.answer(Answer::Copies(clip(text, "word")));
            self
        }

        fn answer(&self, answer: Answer) {
            self.answers.borrow_mut().push_back(answer);
        }

        fn replace(&self, with: Clipboard) {
            *self.clipboard.borrow_mut() = with;
            self.number.set(self.number.get() + 1);
        }

        fn text(&self) -> String {
            let data = self.clipboard.borrow().formats[0].data.clone();
            String::from_utf8(data).unwrap()
        }
    }

    impl System for Fake {
        type Kept = Clipboard;
        type Target = u32;

        fn number(&self) -> i64 {
            self.number.get()
        }

        fn keep(&self) -> Result<Option<Clipboard>, Error> {
            if self.keep_fails.get() {
                return Err(Error::Busy);
            }
            Ok((!self.unkeepable.get()).then(|| self.clipboard.borrow().clone()))
        }

        fn put_back(&self, kept: &Clipboard) -> Result<(), Error> {
            if self.busy.get() > 0 {
                self.busy.set(self.busy.get() - 1);
                return Err(Error::Busy);
            }
            self.writes.set(self.writes.get() + 1);
            self.replace(kept.clone());
            Ok(())
        }

        fn take(&self) -> Result<Taken, Error> {
            let clipboard = self.clipboard.borrow().clone();
            Ok(Taken {
                formats: (!self.private.get()).then_some(clipboard.formats),
                program: clipboard.program,
            })
        }

        fn write(&self, formats: &[Format]) -> Result<(), Error> {
            self.writes.set(self.writes.get() + 1);
            self.replace(Clipboard {
                formats: formats.to_vec(),
                program: None,
            });
            Ok(())
        }

        fn target(&self) -> Option<u32> {
            self.target.get()
        }

        fn program(&self, _: &u32) -> Option<String> {
            Some("word".into())
        }

        fn copy(&self, _: &u32) -> Result<Copied, Error> {
            self.keys.set(self.keys.get() + 1);
            let answer = self.answers.borrow_mut().pop_front();
            Ok(match answer {
                Some(Answer::Copies(new)) => {
                    self.replace(new);
                    if let Some(other) = self.interrupt.borrow_mut().take() {
                        self.replace(other);
                    }
                    Copied::Changed
                }
                Some(Answer::NotSent(why)) => Copied::NotSent(why),
                Some(Answer::Private(new)) => {
                    self.private.set(true);
                    self.replace(new);
                    Copied::Nothing
                }
                Some(Answer::Unreadable(new)) => {
                    self.replace(new);
                    Copied::Nothing
                }
                None => Copied::Nothing,
            })
        }

        fn bring_forward(&self, _: &u32) -> Result<(), Blocked> {
            self.front.get()
        }

        fn paste(&self, _: &u32) -> Result<Pasted, Error> {
            let formats = self.clipboard.borrow().formats.clone();
            self.pasted.borrow_mut().push(formats);
            Ok(Pasted::Sent)
        }

        fn pause(&self, _: Duration) {}
    }

    fn pasted_text(fake: &Fake) -> String {
        String::from_utf8(fake.pasted.borrow().last().unwrap()[0].data.clone()).unwrap()
    }

    #[test]
    fn copy_fills_the_buffer_and_puts_the_clipboard_back() {
        let mut disk = Disk::default();
        let fake = Fake::new("old").selects("picked");
        let mut buffers = Buffers::default();
        buffers.copy(&fake, &mut disk, 2, Instant::now()).unwrap();
        assert_eq!(fake.text(), "old");
        buffers.paste(&fake, &disk, 2).unwrap();
        assert_eq!(pasted_text(&fake), "picked");
        assert_eq!(fake.text(), "picked");
    }

    #[test]
    fn buffer_copy_leaves_no_clip() {
        let mut disk = Disk::default();
        let fake = Fake::new("old").selects("picked");
        let mut buffers = Buffers::default();
        let now = Instant::now();
        buffers.copy(&fake, &mut disk, 1, now).unwrap();
        // The events of both writes are looked at after the copy.
        assert_eq!(buffers.changed(&fake, &mut disk, now), Change::Skip);
        assert_eq!(buffers.changed(&fake, &mut disk, now), Change::Skip);
        fake.replace(clip("typed later", "word"));
        assert_eq!(buffers.changed(&fake, &mut disk, now), Change::Record);
    }

    #[test]
    fn empty_buffer_says_so() {
        let disk = Disk::default();
        let fake = Fake::new("old");
        let mut buffers = Buffers::default();
        let said = buffers.paste(&fake, &disk, 3).unwrap_err();
        assert_eq!(said, "Buffer 3 is empty. Use Copy to buffer 3 first.");
        assert_eq!((fake.writes.get(), fake.pasted.borrow().len()), (0, 0));
        assert_eq!(buffers.paste(&fake, &disk, 0), Err(NO_BUFFER));
        assert_eq!(buffers.paste(&fake, &disk, 4), Err(NO_BUFFER));
    }

    #[test]
    fn nothing_selected_leaves_the_clipboard_alone() {
        let mut disk = Disk::default();
        let fake = Fake::new("old");
        let mut buffers = Buffers::default();
        assert_eq!(
            buffers.copy(&fake, &mut disk, 1, Instant::now()),
            Err(NOTHING)
        );
        assert_eq!((fake.text(), fake.writes.get()), ("old".into(), 0));
        assert!(buffers.paste(&fake, &disk, 1).is_err());
    }

    #[test]
    fn copy_that_only_the_buffers_can_read_still_gives_the_clipboard_back() {
        let fake = Fake::new("old");
        fake.answer(Answer::Unreadable(clip("secret", "word")));
        let mut buffers = Buffers::default();
        let mut disk = Disk::default();
        buffers.copy(&fake, &mut disk, 1, Instant::now()).unwrap();
        assert_eq!(fake.text(), "old");
        buffers.paste(&fake, &disk, 1).unwrap();
        assert_eq!(pasted_text(&fake), "secret");
    }

    #[test]
    fn keys_that_cannot_be_sent_change_nothing() {
        let mut disk = Disk::default();
        let fake = Fake::new("old");
        fake.answer(Answer::NotSent(Blocked::ElevatedTarget));
        let mut buffers = Buffers::default();
        assert_eq!(
            buffers.copy(&fake, &mut disk, 1, Instant::now()),
            Err(ELEVATED)
        );
        assert_eq!(fake.writes.get(), 0);
        fake.target.set(None);
        assert_eq!(
            buffers.copy(&fake, &mut disk, 1, Instant::now()),
            Err(NO_TARGET)
        );
        assert_eq!(fake.keys.get(), 1);
    }

    #[test]
    fn late_answer_goes_to_the_buffer_and_the_old_content_returns() {
        let mut disk = Disk::default();
        let fake = Fake::new("old");
        let mut buffers = Buffers::default();
        let start = Instant::now();
        assert!(buffers.copy(&fake, &mut disk, 1, start).is_err());
        fake.replace(clip("slow", "word"));
        assert_eq!(
            buffers.changed(&fake, &mut disk, start + LATE),
            Change::Late(LATE_ANSWER)
        );
        assert_eq!(fake.text(), "old");
        assert_eq!(
            buffers.changed(&fake, &mut disk, start + LATE),
            Change::Skip
        );
        buffers.paste(&fake, &disk, 1).unwrap();
        assert_eq!(pasted_text(&fake), "slow");
    }

    #[test]
    fn copy_after_the_wait_or_from_elsewhere_is_an_ordinary_copy() {
        let mut disk = Disk::default();
        let start = Instant::now();
        for (program, at) in [("word", start + LATE * 2), ("browser", start)] {
            let fake = Fake::new("old");
            let mut buffers = Buffers::default();
            assert!(buffers.copy(&fake, &mut disk, 1, start).is_err());
            fake.replace(clip("mine", program));
            assert_eq!(buffers.changed(&fake, &mut disk, at), Change::Record);
            assert_eq!(fake.text(), "mine");
        }
    }

    #[test]
    fn another_program_copying_in_the_middle_keeps_its_copy() {
        let mut disk = Disk::default();
        let fake = Fake::new("old").selects("picked");
        *fake.interrupt.borrow_mut() = Some(clip("theirs", "browser"));
        let mut buffers = Buffers::default();
        let now = Instant::now();
        assert_eq!(buffers.copy(&fake, &mut disk, 1, now), Err(INTERRUPTED));
        assert_eq!(fake.text(), "theirs");
        assert_eq!(buffers.changed(&fake, &mut disk, now), Change::Record);
        assert!(buffers.paste(&fake, &disk, 1).is_err());
    }

    #[test]
    fn busy_clipboard_is_tried_again() {
        let mut disk = Disk::default();
        let fake = Fake::new("old").selects("picked");
        fake.busy.set(TRIES - 1);
        Buffers::default()
            .copy(&fake, &mut disk, 1, Instant::now())
            .unwrap();
        assert_eq!(fake.text(), "old");
    }

    #[test]
    fn what_cannot_be_put_back_is_told_and_put_back_before_anything_else() {
        let mut disk = Disk::default();
        let fake = Fake::new("old").selects("picked");
        fake.busy.set(TRIES * 2);
        let mut buffers = Buffers::default();
        let now = Instant::now();
        assert_eq!(buffers.copy(&fake, &mut disk, 1, now), Err(NOT_PUT_BACK));
        assert_eq!(buffers.changed(&fake, &mut disk, now), Change::Skip);
        // Still busy: nothing else replaces the clipboard.
        assert_eq!(buffers.paste(&fake, &disk, 1), Err(NOT_PUT_BACK));
        assert_eq!((fake.writes.get(), fake.text()), (0, "picked".into()));
        buffers.paste(&fake, &disk, 1).unwrap();
        assert_eq!(fake.writes.get(), 2);
        assert_eq!(pasted_text(&fake), "picked");
    }

    #[test]
    fn a_new_copy_ends_the_debt() {
        let mut disk = Disk::default();
        let fake = Fake::new("old").selects("picked");
        fake.busy.set(TRIES);
        let mut buffers = Buffers::default();
        let now = Instant::now();
        assert!(buffers.copy(&fake, &mut disk, 1, now).is_err());
        fake.replace(clip("newer", "browser"));
        assert_eq!(buffers.changed(&fake, &mut disk, now), Change::Record);
        assert_eq!(buffers.copy(&fake, &mut disk, 2, now), Err(NOTHING));
        assert_eq!(fake.text(), "newer");
    }

    #[test]
    fn clipboard_that_cannot_be_kept_is_not_touched() {
        let mut disk = Disk::default();
        let fake = Fake::new("old").selects("picked");
        let mut buffers = Buffers::default();
        fake.unkeepable.set(true);
        assert_eq!(
            buffers.copy(&fake, &mut disk, 1, Instant::now()),
            Err(CANNOT_KEEP)
        );
        fake.unkeepable.set(false);
        fake.keep_fails.set(true);
        assert_eq!(buffers.copy(&fake, &mut disk, 1, Instant::now()), Err(BUSY));
        assert_eq!((fake.keys.get(), fake.writes.get()), (0, 0));
    }

    #[test]
    fn big_picture_comes_back_whole() {
        let mut disk = Disk::default();
        let fake = Fake::new("old").selects("picked");
        let picture = Clipboard {
            formats: vec![Format {
                name: "image/png".into(),
                data: vec![9; 64 << 20],
            }],
            program: None,
        };
        fake.replace(picture.clone());
        Buffers::default()
            .copy(&fake, &mut disk, 1, Instant::now())
            .unwrap();
        assert!(*fake.clipboard.borrow() == picture);
    }

    #[test]
    fn refused_by_the_store_keeps_the_buffer_and_the_clipboard() {
        let fake = Fake::new("old").selects("first");
        let mut buffers = Buffers::default();
        let mut disk = Disk::default();
        buffers.copy(&fake, &mut disk, 1, Instant::now()).unwrap();
        fake.answer(Answer::Copies(clip(&"x".repeat(MAX + 1), "word")));
        let said = buffers.copy(&fake, &mut disk, 1, Instant::now());
        assert_eq!((said, fake.text()), (Err(TOO_BIG), "old".into()));
        disk.broken = true;
        fake.answer(Answer::Copies(clip("second", "word")));
        let said = buffers.copy(&fake, &mut disk, 1, Instant::now());
        assert_eq!((said, fake.text()), (Err(NOT_SAVED), "old".into()));
        buffers.paste(&fake, &disk, 1).unwrap();
        assert_eq!(pasted_text(&fake), "first");
    }

    #[test]
    fn private_copy_is_not_saved_and_the_clipboard_returns() {
        let fake = Fake::new("old");
        fake.answer(Answer::Private(clip("secret", "word")));
        let mut buffers = Buffers::default();
        let mut disk = Disk::default();
        let said = buffers.copy(&fake, &mut disk, 1, Instant::now());
        assert_eq!((said, fake.text()), (Err(PRIVATE), "old".into()));
        assert!(disk.buffers.iter().all(Vec::is_empty));
    }

    #[test]
    fn two_keys_in_a_row_fill_two_buffers() {
        let mut disk = Disk::default();
        let fake = Fake::new("old").selects("first").selects("second");
        let mut buffers = Buffers::default();
        let now = Instant::now();
        buffers.copy(&fake, &mut disk, 1, now).unwrap();
        buffers.copy(&fake, &mut disk, 2, now).unwrap();
        assert_eq!(fake.text(), "old");
        assert_eq!(buffers.changed(&fake, &mut disk, now), Change::Skip);
        buffers.paste(&fake, &disk, 1).unwrap();
        assert_eq!(pasted_text(&fake), "first");
        buffers.paste(&fake, &disk, 2).unwrap();
        assert_eq!(pasted_text(&fake), "second");
    }

    #[test]
    fn paste_into_a_window_that_is_not_in_front_does_nothing() {
        let mut disk = Disk::default();
        let fake = Fake::new("old").selects("picked");
        let mut buffers = Buffers::default();
        buffers.copy(&fake, &mut disk, 1, Instant::now()).unwrap();
        fake.front.set(Err(Blocked::NotInFront));
        assert_eq!(buffers.paste(&fake, &disk, 1), Err(NOT_IN_FRONT));
        assert_eq!((fake.text(), fake.pasted.borrow().len()), ("old".into(), 0));
    }
}
