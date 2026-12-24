use crate::preview::Preview;
use crate::settings::Settings;
use hoardling_core::{Added, Capture, ClipId, Error, Expiry, Format, Query, Row, Store};
use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, UNIX_EPOCH};
use std::{io, thread};

/// The worker tidies up after this long without a job.
const IDLE: Duration = Duration::from_secs(30);
/// How often it looks for clips that got too old while nothing else happens.
const AGE_CHECK: Duration = Duration::from_secs(3600);
// 4 MB at a time, so that a job never waits long for the clean-up.
const PAGES_AT_ONCE: u32 = 1024;

pub enum Job {
    Capture(Capture),
    /// Only the newest list that is waiting is made. The answer carries its ticket.
    List {
        input: String,
        limit: u32,
        ticket: u64,
    },
    Preview {
        id: ClipId,
        /// What an image can fill, in pixels.
        room: (u32, u32),
    },
    Paste {
        id: ClipId,
        plain: bool,
    },
    Delete(Vec<ClipId>),
    /// Applies the limits now instead of at the next idle moment.
    Expire,
    /// Whatever was sent before this is still done.
    Stop,
}

pub enum Reply {
    Rows {
        ticket: u64,
        rows: Vec<Row>,
    },
    Preview(ClipId, Preview),
    /// The clip to paste.
    Ready(Vec<Format>),
    /// The history is not what the last rows showed.
    Changed,
    /// One plain sentence without anything out of a clip.
    Problem(String),
    /// The database is closed and nothing follows.
    Stopped,
}

/// Starts the thread that owns the database. `reply` is called on that thread.
pub fn spawn(
    store: Store,
    settings: &Settings,
    reply: impl Fn(Reply) + Send + 'static,
) -> io::Result<Sender<Job>> {
    spawn_with(store, settings, IDLE, reply)
}

fn spawn_with(
    mut store: Store,
    settings: &Settings,
    idle: Duration,
    reply: impl Fn(Reply) + Send + 'static,
) -> io::Result<Sender<Job>> {
    store.set_max_clip_bytes(u64::from(settings.max_clip_mb) << 20);
    let worker = Worker {
        store,
        reply,
        idle,
        max_clip_mb: settings.max_clip_mb,
        paste_moves_up: settings.paste_moves_up,
        limits: Expiry {
            max_clips: settings.max_clips,
            max_age_days: settings.max_age_days,
        },
    };
    let (jobs, queue) = mpsc::channel();
    thread::Builder::new()
        .name("history".into())
        .spawn(move || worker.run(&queue))?;
    Ok(jobs)
}

struct Worker<F> {
    store: Store,
    reply: F,
    idle: Duration,
    max_clip_mb: u32,
    paste_moves_up: bool,
    limits: Expiry,
}

impl<F: Fn(Reply)> Worker<F> {
    fn run(mut self, queue: &Receiver<Job>) {
        let mut waiting = VecDeque::new();
        let mut patience = Some(self.idle);
        loop {
            if waiting.is_empty() {
                match next(queue, patience) {
                    Ok(job) => waiting.push_back(job),
                    Err(RecvTimeoutError::Timeout) => waiting.push_back(Job::Expire),
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            waiting.extend(queue.try_iter());
            let Some(job) = waiting.pop_front() else {
                continue;
            };
            if is_outdated(&job, &waiting) {
                continue;
            }
            patience = match job {
                Job::Stop => break,
                // Without a limit on the age nothing is left to do until the next job.
                Job::Expire => self.limits.max_age_days.map(|_| AGE_CHECK),
                _ => Some(self.idle),
            };
            if let Err(e) = self.work(job, queue, &mut waiting) {
                (self.reply)(Reply::Problem(e.to_string()));
            }
        }
        drop(self.store);
        (self.reply)(Reply::Stopped);
    }

    fn work(
        &mut self,
        job: Job,
        queue: &Receiver<Job>,
        waiting: &mut VecDeque<Job>,
    ) -> Result<(), Error> {
        match job {
            Job::Capture(clip) => self.capture(&clip),
            Job::List {
                input,
                limit,
                ticket,
            } => {
                let now = now_ms();
                let query = Query::parse(&input, now, hoardling_sys::utc_offset_minutes(now))?;
                let rows = self.store.search(&query, limit)?;
                (self.reply)(Reply::Rows { ticket, rows });
                Ok(())
            }
            Job::Preview { id, room } => {
                let preview = Preview::of(self.store.formats(id)?, room);
                (self.reply)(Reply::Preview(id, preview));
                Ok(())
            }
            Job::Paste { id, plain } => self.paste(id, plain),
            Job::Delete(ids) => {
                let deleted = self.store.delete(&ids);
                // Also when it failed: the window has already taken the rows away.
                (self.reply)(Reply::Changed);
                deleted.map(drop)
            }
            Job::Expire => self.tidy(queue, waiting),
            Job::Stop => Ok(()),
        }
    }

    fn capture(&mut self, clip: &Capture) -> Result<(), Error> {
        let reply = match self.store.add(clip)? {
            Added::New(_) | Added::Moved(_) => Reply::Changed,
            Added::TooLarge => Reply::Problem(format!(
                "The last copy was larger than {} MB, so it was not saved.",
                self.max_clip_mb
            )),
        };
        (self.reply)(reply);
        Ok(())
    }

    fn paste(&mut self, id: ClipId, plain: bool) -> Result<(), Error> {
        let mut formats = self.store.formats(id)?;
        if formats.is_empty() {
            (self.reply)(Reply::Problem("That clip is no longer there.".into()));
            return Ok(());
        }
        let is_text = |f: &Format| f.name == "text/plain";
        if plain && formats.iter().any(is_text) {
            formats.retain(is_text);
        }
        (self.reply)(Reply::Ready(formats));
        if self.paste_moves_up {
            self.store.touch(id, now_ms())?;
            (self.reply)(Reply::Changed);
        }
        Ok(())
    }

    fn tidy(&mut self, queue: &Receiver<Job>, waiting: &mut VecDeque<Job>) -> Result<(), Error> {
        if self.store.expire(&self.limits, now_ms())? > 0 {
            (self.reply)(Reply::Changed);
        }
        let mut free = u32::MAX;
        while waiting.is_empty() {
            let left = self.store.compact(PAGES_AT_ONCE)?;
            // A file made without support for this never gets any smaller.
            if left == 0 || left >= free {
                break;
            }
            free = left;
            waiting.extend(queue.try_iter());
        }
        Ok(())
    }
}

fn next(queue: &Receiver<Job>, patience: Option<Duration>) -> Result<Job, RecvTimeoutError> {
    match patience {
        Some(time) => queue.recv_timeout(time),
        None => queue.recv().map_err(|_| RecvTimeoutError::Disconnected),
    }
}

fn is_outdated(job: &Job, later: &VecDeque<Job>) -> bool {
    let is_list = |job: &Job| matches!(job, Job::List { .. });
    let is_preview = |job: &Job| matches!(job, Job::Preview { .. });
    is_list(job) && later.iter().any(is_list) || is_preview(job) && later.iter().any(is_preview)
}

pub(crate) fn now_ms() -> i64 {
    let since = UNIX_EPOCH.elapsed().unwrap_or_default();
    i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_are_applied_when_idle() {
        let (send, replies) = mpsc::channel();
        let reply = move |reply| {
            let _ = send.send(reply);
        };
        let settings = Settings {
            max_clips: Some(1),
            ..Settings::default()
        };
        let store = Store::in_memory().unwrap();
        let jobs = spawn_with(store, &settings, Duration::from_millis(50), reply).unwrap();
        for text in ["one", "two"] {
            let formats = vec![Format {
                name: "text/plain".into(),
                data: text.into(),
            }];
            jobs.send(Job::Capture(Capture {
                formats,
                source_app: None,
                at: now_ms(),
            }))
            .unwrap();
        }
        for _ in 0..3 {
            let reply = replies.recv_timeout(Duration::from_secs(20));
            assert!(matches!(reply, Ok(Reply::Changed)));
        }
    }
}
