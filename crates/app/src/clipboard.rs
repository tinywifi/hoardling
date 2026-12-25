use crate::worker::Job;
use hoardling_core::Format;
use hoardling_sys::{Blocked, Clipboard, Error, Pasted, Target};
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
}

enum Request {
    /// With the number of pauses there had been by then.
    Read(u64),
    Paste(Vec<Format>, Aim),
    Stop,
}

pub enum Done {
    Pasted(Pasted),
    /// The clip is on the clipboard, but it took too long or another app is meant by now.
    TooLate,
    NotPasted(Error),
    NotRead(Error),
}

/// The thread that reads and writes the system clipboard. It is apart from the history, so that
/// a copy made during a long import is not lost, and a program that is slow to hand over its
/// copy does not hold up a search.
pub struct Requests {
    queue: Sender<Request>,
    reads: Arc<Reads>,
}

#[derive(Default)]
struct Reads {
    waits: AtomicBool,
    pauses: AtomicU64,
}

impl Requests {
    /// One read is enough for several changes, since it sees what is there by then.
    pub fn read(&self) {
        if !self.reads.waits.swap(true, Ordering::SeqCst) {
            let pauses = self.reads.pauses.load(Ordering::SeqCst);
            let _ = self.queue.send(Request::Read(pauses));
        }
    }

    /// Comes when the recording stops. What has not been read to its end by now is dropped, since
    /// the clipboard can already hold something that was copied during the pause.
    pub fn pause(&self) {
        self.reads.pauses.fetch_add(1, Ordering::SeqCst);
        // The one that waits is worthless, so the next copy asks again.
        self.reads.waits.store(false, Ordering::SeqCst);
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
        reads: Arc::default(),
    };
    let reads = requests.reads.clone();
    thread::Builder::new()
        .name("clipboard".into())
        .spawn(move || run(&*clipboard, &queue, &reads, &jobs, done))?;
    Ok(requests)
}

fn run(
    clipboard: &dyn Clipboard,
    queue: &Receiver<Request>,
    reads: &Reads,
    jobs: &Sender<Job>,
    done: impl Fn(Done),
) {
    for request in queue {
        match request {
            Request::Read(pauses) => {
                thread::sleep(SETTLE);
                reads.waits.store(false, Ordering::SeqCst);
                let paused_since = || reads.pauses.load(Ordering::SeqCst) != pauses;
                if paused_since() {
                    continue;
                }
                let read = clipboard.read();
                if paused_since() {
                    continue;
                }
                match read {
                    Ok(Some(clip)) => {
                        let _ = jobs.send(Job::Capture(clip));
                    }
                    Ok(None) => {}
                    Err(e) => done(Done::NotRead(e)),
                }
            }
            Request::Paste(formats, aim) => {
                done(paste(clipboard, &formats, &aim).unwrap_or_else(Done::NotPasted));
            }
            Request::Stop => break,
        }
    }
    let _ = jobs.send(Job::Stop);
}

fn paste(clipboard: &dyn Clipboard, formats: &[Format], aim: &Aim) -> Result<Done, Error> {
    write(clipboard, formats)?;
    if aim.at.elapsed() > LATEST || clipboard.target() != aim.target {
        return Ok(Done::TooLate);
    }
    let pasted = match &aim.target {
        Some(target) => clipboard.paste(target)?,
        None => Pasted::OnlyCopied(Blocked::NoTarget),
    };
    Ok(Done::Pasted(pasted))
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
    use hoardling_sys::Platform;
    use hoardling_sys::fake::Fake;

    #[test]
    fn a_late_paste_is_only_copied() {
        let fake = Fake::default();
        fake.remember_target();
        let clip = [Format {
            name: "text/plain".into(),
            data: b"hi".to_vec(),
        }];
        let paste_after = |secs| {
            let aim = Aim {
                target: Platform::target(&fake),
                at: Instant::now() - Duration::from_secs(secs),
            };
            paste(&fake, &clip, &aim).unwrap()
        };
        assert!(matches!(paste_after(1), Done::Pasted(Pasted::Sent)));
        assert!(matches!(paste_after(3), Done::TooLate));
        assert_eq!(fake.calls(), ["remember_target", "write", "paste", "write"]);
    }
}
