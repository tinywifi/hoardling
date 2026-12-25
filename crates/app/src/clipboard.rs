use crate::worker::Job;
use hoardling_core::{Format, Wanted};
use hoardling_sys::{Blocked, Clipboard, Error, Fields, Pasted, Target};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use std::{io, thread};

const TRIES: u32 = 5;
const PAUSE: Duration = Duration::from_millis(10);
// Many programs put one copy on the clipboard twice, and the copy fails for them if somebody reads
// it in between. Of 40 copies made one right after the other on Windows, 28 failed without a wait,
// 23 with 20 ms and none with 50.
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

enum Request {
    /// With `Shared::pauses` at that time.
    Read(u64),
    Paste(Vec<Format>, Aim),
    Stop,
}

pub enum Done {
    /// With the time when the clip was chosen, like `NotPasted`.
    Pasted(Pasted, Instant),
    /// It took too long or another app is meant by now, and the clipboard was left as it is.
    TooLate,
    /// The same, but the clip was on the clipboard already.
    TooLateToPaste,
    NotPasted(Error, Instant),
    NotRead(Error),
}

/// The thread that reads and writes the system clipboard. It is apart from the history, so that
/// a copy made during a long import is not lost, and a program that is slow to hand over its
/// copy does not hold up a search.
pub struct Requests {
    queue: Sender<Request>,
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    read_waits: AtomicBool,
    /// How often a pause has begun or ended, so an odd number means that recording is paused.
    pauses: AtomicU64,
    openings: AtomicU64,
}

impl Requests {
    /// One read is enough for several changes, since it sees what is there by then. During a pause
    /// it does nothing.
    pub fn read(&self) {
        let pauses = self.shared.pauses.load(Ordering::SeqCst);
        if pauses.is_multiple_of(2) && !self.shared.read_waits.swap(true, Ordering::SeqCst) {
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

    /// Comes when the recording goes on.
    pub fn resume(&self) {
        // Only the UI thread changes it.
        let pauses = self.shared.pauses.load(Ordering::SeqCst);
        if pauses % 2 == 1 {
            self.shared.pauses.store(pauses + 1, Ordering::SeqCst);
        }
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

    /// Ends this thread and then the worker, once both have done what they were given before.
    pub fn stop(&self) {
        let _ = self.queue.send(Request::Stop);
    }
}

/// Copies go to the worker as jobs. `done` is called on the new thread.
pub fn spawn(
    clipboard: Box<dyn Clipboard>,
    jobs: Sender<Job>,
    done: impl Fn(Done) + Send + 'static,
) -> io::Result<Requests> {
    let (send, queue) = mpsc::channel();
    let requests = Requests {
        queue: send,
        shared: Arc::default(),
    };
    let shared = requests.shared.clone();
    thread::Builder::new()
        .name("clipboard".into())
        .spawn(move || run(&*clipboard, &queue, &shared, &jobs, done))?;
    Ok(requests)
}

fn run(
    clipboard: &dyn Clipboard,
    queue: &Receiver<Request>,
    shared: &Shared,
    jobs: &Sender<Job>,
    done: impl Fn(Done),
) {
    for request in queue {
        match request {
            Request::Read(pauses) => {
                thread::sleep(SETTLE);
                shared.read_waits.store(false, Ordering::SeqCst);
                let paused_since = || shared.pauses.load(Ordering::SeqCst) != pauses;
                if paused_since() {
                    continue;
                }
                let read = clipboard.read(&|_| Wanted::All, Fields::default());
                if paused_since() {
                    continue;
                }
                match read {
                    Ok(Some(copied)) => {
                        let _ = jobs.send(Job::Capture(copied.capture));
                    }
                    Ok(None) => {}
                    Err(e) => done(Done::NotRead(e)),
                }
            }
            Request::Paste(formats, aim) => {
                let pasted = paste(clipboard, &formats, &aim, shared);
                done(pasted.unwrap_or_else(|e| Done::NotPasted(e, aim.at)));
            }
            Request::Stop => break,
        }
    }
    let _ = jobs.send(Job::Stop);
}

fn paste(
    clipboard: &dyn Clipboard,
    formats: &[Format],
    aim: &Aim,
    shared: &Shared,
) -> Result<Done, Error> {
    let too_late = || {
        is_late(aim.at)
            || clipboard.target() != aim.target
            || shared.openings.load(Ordering::SeqCst) != aim.opening
    };
    // The person may have copied something else since.
    if too_late() {
        return Ok(Done::TooLate);
    }
    write(clipboard, formats)?;
    if too_late() {
        return Ok(Done::TooLateToPaste);
    }
    let pasted = match &aim.target {
        Some(target) => clipboard.paste(target)?,
        None => Pasted::OnlyCopied(Blocked::NoTarget),
    };
    Ok(Done::Pasted(pasted, aim.at))
}

pub(crate) fn is_late(chosen: Instant) -> bool {
    chosen.elapsed() > LATEST
}

fn write(clipboard: &dyn Clipboard, formats: &[Format]) -> Result<(), Error> {
    for _ in 0..TRIES {
        let started = Instant::now();
        match clipboard.write(formats) {
            Err(Error::Busy) if started.elapsed() < LONG => thread::sleep(PAUSE),
            result => return result,
        }
    }
    clipboard.write(formats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hoardling_core::{Capture, Source};
    use hoardling_sys::fake::Fake;
    use hoardling_sys::{Copied, Platform};

    fn clip() -> [Format; 1] {
        [Format {
            name: "text/plain".into(),
            data: b"hi".to_vec(),
        }]
    }

    #[test]
    fn nothing_is_read_during_a_pause() {
        let fake = Fake::default();
        let capture = Capture {
            formats: clip().to_vec(),
            source_app: None,
            at: 0,
        };
        fake.copy(capture, vec![Source::default()]);
        let (send, jobs) = mpsc::channel();
        let requests = spawn(fake.clipboard(), send, |_| {}).unwrap();
        let read = || {
            requests.read();
            jobs.recv_timeout(Duration::from_millis(300)).is_ok()
        };
        assert!(read());
        for _ in 0..2 {
            requests.pause();
            assert!(!read());
        }
        requests.resume();
        requests.resume();
        assert!(read());
    }

    #[test]
    fn a_late_paste_leaves_the_clipboard_alone() {
        let fake = Fake::default();
        fake.remember_target();
        let paste_after = |secs| {
            let aim = Aim {
                target: Platform::target(&fake),
                at: Instant::now() - Duration::from_secs(secs),
                opening: 0,
            };
            paste(&fake, &clip(), &aim, &Shared::default()).unwrap()
        };
        assert!(matches!(paste_after(1), Done::Pasted(Pasted::Sent, _)));
        assert!(matches!(paste_after(3), Done::TooLate));
        assert_eq!(fake.calls(), ["remember_target", "write", "paste"]);
    }

    /// The person goes to another app during each write.
    struct Restless(Fake);

    impl Clipboard for Restless {
        fn read(
            &self,
            want: &dyn Fn(&Source) -> Wanted,
            with: Fields,
        ) -> Result<Option<Copied>, Error> {
            self.0.read(want, with)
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
        fake.remember_target();
        let aim = Aim {
            target: Platform::target(&fake),
            at: Instant::now(),
            opening: 0,
        };
        let done = paste(&Restless(fake.clone()), &clip(), &aim, &Shared::default());
        assert!(matches!(done, Ok(Done::TooLateToPaste)));
        assert_eq!(fake.written(), clip());
        assert!(!fake.calls().contains(&"paste"));
    }
}
