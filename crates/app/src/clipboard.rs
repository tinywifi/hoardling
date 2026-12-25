use crate::worker::Job;
use hoardling_core::Format;
use hoardling_sys::{Clipboard, Error, Pasted};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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

enum Request {
    Read,
    Paste(Vec<Format>),
    Stop,
}

pub enum Done {
    Pasted(Pasted),
    NotPasted(Error),
    NotRead(Error),
}

/// The thread that reads and writes the system clipboard. It is apart from the history, so that
/// a copy made during a long import is not lost, and a program that is slow to hand over its
/// copy does not hold up a search.
pub struct Requests {
    queue: Sender<Request>,
    read_waits: Arc<AtomicBool>,
}

impl Requests {
    /// One read is enough for several changes, since it sees what is there by then.
    pub fn read(&self) {
        if !self.read_waits.swap(true, Ordering::SeqCst) {
            let _ = self.queue.send(Request::Read);
        }
    }

    pub fn paste(&self, formats: Vec<Format>) {
        let _ = self.queue.send(Request::Paste(formats));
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
        read_waits: Arc::default(),
    };
    let read_waits = requests.read_waits.clone();
    thread::Builder::new()
        .name("clipboard".into())
        .spawn(move || run(&*clipboard, &queue, &read_waits, &jobs, done))?;
    Ok(requests)
}

fn run(
    clipboard: &dyn Clipboard,
    queue: &Receiver<Request>,
    read_waits: &AtomicBool,
    jobs: &Sender<Job>,
    done: impl Fn(Done),
) {
    for request in queue {
        match request {
            Request::Read => {
                thread::sleep(SETTLE);
                read_waits.store(false, Ordering::SeqCst);
                match clipboard.read() {
                    Ok(Some(clip)) => {
                        let _ = jobs.send(Job::Capture(clip));
                    }
                    Ok(None) => {}
                    Err(e) => done(Done::NotRead(e)),
                }
            }
            Request::Paste(formats) => {
                let pasted = write(clipboard, &formats).and_then(|()| clipboard.paste());
                done(pasted.map_or_else(Done::NotPasted, Done::Pasted));
            }
            Request::Stop => break,
        }
    }
    let _ = jobs.send(Job::Stop);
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
