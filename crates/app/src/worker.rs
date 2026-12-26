use crate::clipboard::Aim;
use crate::log;
use crate::preview::Preview;
use crate::recording::{Judged, Recording};
use crate::settings::Settings;
use crate::tidy::{self, Chore, Tidy};
use hoardling_core::{
    Added, Capture, CleanUp, ClipId, Error, Format, Found, Limits, Query, Row, Source, Store,
};
use hoardling_sys::{Copied, may_be_same_program};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, UNIX_EPOCH};
use std::{io, mem, thread};

/// The worker tidies up after this long without a job.
const IDLE: Duration = Duration::from_secs(30);
// The most that one step of the store gives back.
const PAGES_AT_ONCE: u32 = 256;
/// A copy is kept this long while another program locks the history.
const KEEP_TRYING: Duration = Duration::from_secs(60);
const TRY_AGAIN: Duration = Duration::from_millis(250);
/// What may be kept meanwhile, which is as much as the largest copy that Windows hands over.
const MOST_UNSAVED: usize = 128 << 20;

/// How long after its copy a program can copy it once more and mark it as private then.
const MARK_WAIT: Duration = Duration::from_millis(500);

pub enum Job {
    /// With the rules that it was read with, and when that was.
    Capture(Box<Copied>, Arc<Recording>, Instant),
    /// A program has marked what is on the clipboard now as private. With that program, and when we
    /// saw it. New clips from right before that can be the same copy, so they are removed. With a
    /// number it is only the clip of the copy with that number, however old it is.
    MarkedPrivate(Box<Source>, Instant, Option<i64>),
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
        aim: Aim,
    },
    Delete(Vec<ClipId>),
    /// Applies the limits now instead of at the next idle moment.
    Expire,
    /// The person has changed them.
    Settings(Box<Settings>),
    /// Whatever was sent before this is still done.
    Stop,
}

pub enum Reply {
    Rows {
        ticket: u64,
        rows: Vec<Row>,
        /// The search did not get to the end of every clip.
        cut_short: bool,
    },
    /// The list with this ticket could not be made.
    NoRows {
        ticket: u64,
        why: String,
    },
    Preview(ClipId, Preview),
    /// The clip to paste.
    Ready(Vec<Format>, Aim),
    /// Comes in place of `Ready`, with the time when the clip was chosen.
    NotPasted(String, Instant),
    /// The history is not what the last rows showed.
    Changed,
    /// Something else to say, mostly that it went wrong. One plain sentence without anything out of
    /// a clip, like the other two. It can name a rule, so it never goes into the log.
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
    spawn_with(store, settings, Pace::default(), reply)
}

/// How long the worker waits for what. Only tests change it.
struct Pace {
    idle: Duration,
    keep_trying: Duration,
    undo: Duration,
}

impl Default for Pace {
    fn default() -> Pace {
        Pace {
            idle: IDLE,
            keep_trying: KEEP_TRYING,
            undo: tidy::UNDO,
        }
    }
}

fn spawn_with(
    mut store: Store,
    settings: &Settings,
    pace: Pace,
    reply: impl Fn(Reply) + Send + 'static,
) -> io::Result<Sender<Job>> {
    store.set_max_clip_bytes(u64::from(settings.max_clip_mb) << 20);
    let worker = Worker {
        store,
        reply,
        tidy: Tidy::new(
            pace.idle,
            pace.undo,
            settings.max_age_days.is_some(),
            Instant::now(),
        ),
        told_of_damage: false,
        unsaved: VecDeque::new(),
        fresh: Vec::new(),
        unwanted: Vec::new(),
        returned: Vec::new(),
        try_at: None,
        keep_trying: pace.keep_trying,
        settings: settings.clone(),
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
    tidy: Tidy,
    told_of_damage: bool,
    /// The copies that are not in the history yet.
    unsaved: VecDeque<Unsaved>,
    /// The new clips that can still be marked as private.
    fresh: Vec<Fresh>,
    /// Those that were, until they are removed.
    unwanted: Vec<ClipId>,
    /// Those that were, but that the person had deleted before the copy brought them back. They are
    /// deleted again, so an undo still finds them.
    returned: Vec<ClipId>,
    try_at: Option<Instant>,
    keep_trying: Duration,
    settings: Settings,
}

struct Fresh {
    id: ClipId,
    was_deleted: bool,
    made: Made,
}

/// The programs that can have made a copy, and when we read it.
struct Made {
    by: Vec<Source>,
    at: Instant,
    /// As in `Copied`.
    number: i64,
    /// Clips with the same one are the same clip.
    hash: [u8; 32],
}

impl Made {
    fn is_right_before(&self, marked: &Source, at: Instant) -> bool {
        at.saturating_duration_since(self.at) <= MARK_WAIT
            && self
                .by
                .iter()
                .any(|source| may_be_same_program(source, marked))
    }
}

struct Unsaved {
    clip: Capture,
    made: Made,
    /// What to say once it is saved.
    remarks: Vec<String>,
    try_until: Instant,
}

impl<F: Fn(Reply)> Worker<F> {
    fn run(mut self, queue: &Receiver<Job>) {
        let mut waiting = VecDeque::new();
        // What earlier runs deleted is not brought back. If this fails, so does the purge that
        // comes next, and that one tells.
        let _ = self.store.end_undo();
        loop {
            waiting.extend(queue.try_iter());
            let Some(job) = waiting.pop_front() else {
                self.look_for_own_times();
                let tidy_at = self.tidy.due().map(|(_, at)| at);
                match next(queue, self.try_at.into_iter().chain(tidy_at).min()) {
                    Ok(job) => waiting.push_back(job),
                    Err(RecvTimeoutError::Timeout) => match self.try_at {
                        Some(at) if at <= Instant::now() => self.save(),
                        _ => self.tidy_up(),
                    },
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                continue;
            };
            if is_outdated(&job, &waiting) {
                continue;
            }
            let now = Instant::now();
            match job {
                Job::Stop => break,
                Job::Delete(_) => self.tidy.clips_deleted(now),
                Job::Expire => self.tidy.apply_limits(now),
                _ => self.tidy.disturbed(now),
            }
            if let Job::Preview { id, room } = job {
                let waits = || {
                    waiting.extend(queue.try_iter());
                    !waiting.is_empty()
                };
                let made = self.preview(id, room, waits);
                if !made && !waiting.iter().any(is_preview) {
                    waiting.push_back(Job::Preview { id, room });
                }
                continue;
            }
            if let Err(e) = self.work(job) {
                (self.reply)(Reply::Problem(e.to_string()));
            }
        }
        self.save_the_rest();
        drop(self.store);
        (self.reply)(Reply::Stopped);
    }

    fn work(&mut self, job: Job) -> Result<(), Error> {
        match job {
            Job::Capture(copied, recording, at) => {
                let by = copied.sources().cloned().collect();
                let number = copied.number;
                match recording.judge(*copied) {
                    Judged::Save(clip, remarks) => {
                        let made = Made {
                            by,
                            at,
                            number,
                            hash: clip.hash(),
                        };
                        self.capture(clip, remarks, made);
                    }
                    Judged::LeftOut(why) => self.say(why),
                }
                Ok(())
            }
            Job::MarkedPrivate(source, at, number) => {
                let is_it = |made: &Made| match number {
                    Some(number) => made.number == number,
                    None => made.is_right_before(&source, at),
                };
                self.unsaved.retain(|one| !is_it(&one.made));
                for one in self.fresh.extract_if(.., |one| is_it(&one.made)) {
                    if one.was_deleted {
                        self.returned.push(one.id);
                    } else {
                        self.unwanted.push(one.id);
                    }
                }
                self.save();
                Ok(())
            }
            Job::List {
                input,
                limit,
                ticket,
            } => {
                (self.reply)(match self.search(&input, limit) {
                    Ok(found) => Reply::Rows {
                        ticket,
                        rows: found.rows,
                        cut_short: found.cut_short,
                    },
                    Err(e) => Reply::NoRows {
                        ticket,
                        why: e.to_string(),
                    },
                });
                Ok(())
            }
            Job::Paste { id, plain, aim } => self.paste(id, plain, aim),
            Job::Delete(ids) => {
                let deleted = self.store.delete(&ids);
                // Also when it failed: the window has already taken the rows away.
                (self.reply)(Reply::Changed);
                deleted.map(drop)
            }
            Job::Settings(settings) => {
                self.store
                    .set_max_clip_bytes(u64::from(settings.max_clip_mb) << 20);
                self.tidy
                    .limits_changed(settings.max_age_days.is_some(), Instant::now());
                self.settings = *settings;
                Ok(())
            }
            // `run` has dealt with these.
            Job::Preview { .. } | Job::Expire | Job::Stop => Ok(()),
        }
    }

    /// `false` when it was left for something that `waits`. It has to be made after that.
    fn preview(&self, id: ClipId, room: (u32, u32), waits: impl FnMut() -> bool) -> bool {
        let preview = match self.store.formats(id) {
            Ok(formats) => Preview::of(formats, room, waits),
            Err(e) => {
                (self.reply)(Reply::Problem(e.to_string()));
                return true;
            }
        };
        let made = preview.is_some();
        if let Some(preview) = preview {
            (self.reply)(Reply::Preview(id, preview));
        }
        made
    }

    fn say(&self, sentences: impl IntoIterator<Item = String>) {
        for sentence in sentences {
            (self.reply)(Reply::Problem(sentence));
        }
    }

    fn capture(&mut self, clip: Capture, remarks: Vec<String>, made: Made) {
        // A program can take several steps for one copy, and it marks what the last one left.
        let saved = self.fresh.iter_mut().map(|one| &mut one.made);
        let waiting = self.unsaved.iter_mut().map(|one| &mut one.made);
        for earlier in saved.chain(waiting).filter(|one| one.hash == made.hash) {
            let is_step = |source| earlier.is_right_before(source, made.at);
            if made.by.iter().any(is_step) {
                earlier.at = made.at;
                earlier.number = made.number;
            }
        }
        let size = |clip: &Capture| clip.formats.iter().map(|f| f.data.len()).sum::<usize>();
        let unsaved: usize = self.unsaved.iter().map(|one| size(&one.clip)).sum();
        if unsaved > 0 && unsaved + size(&clip) > MOST_UNSAVED {
            let problem = "The last copy was not saved: another program locks the history, and too much is waiting for it";
            return (self.reply)(Reply::Problem(problem.into()));
        }
        self.unsaved.push_back(Unsaved {
            clip,
            made,
            remarks,
            try_until: Instant::now() + self.keep_trying,
        });
        self.save();
    }

    // Goes in order, so that the last copy ends up on top.
    fn save(&mut self) {
        self.try_at = None;
        self.remove_unwanted();
        while let Some(next) = self.unsaved.pop_front() {
            let added = self.store.try_add(&next.clip, &next.made.hash);
            if added.as_ref().is_err_and(Error::may_pass) && Instant::now() < next.try_until {
                self.try_at = Some(Instant::now() + TRY_AGAIN);
                return self.unsaved.push_front(next);
            }
            self.tidy.clip_added(Instant::now());
            if let Ok(Added::New(id) | Added::Restored(id)) = added {
                let now = next.made.at;
                self.fresh
                    .retain(|one| now.saturating_duration_since(one.made.at) <= MARK_WAIT);
                self.fresh.push(Fresh {
                    id,
                    was_deleted: matches!(added, Ok(Added::Restored(_))),
                    made: next.made,
                });
            }
            (self.reply)(match added {
                Ok(Added::New(_) | Added::Moved(_) | Added::Restored(_)) => {
                    self.say(next.remarks);
                    Reply::Changed
                }
                Ok(Added::TooLarge) => Reply::Problem(format!(
                    "The last copy was larger than {} MB, so it was not saved.",
                    self.settings.max_clip_mb
                )),
                Err(e) => Reply::Problem(format!("The last copy was not saved: {e}")),
            });
        }
    }

    // They can be passwords, so it goes on for as long as another program locks the history.
    fn remove_unwanted(&mut self) {
        if self.unwanted.is_empty() && self.returned.is_empty() {
            return;
        }
        let removed = self.store.try_delete_now(&self.unwanted);
        let removed = removed.and_then(|_| self.store.try_delete(&self.returned));
        if removed.as_ref().is_err_and(Error::may_pass) {
            self.try_at = Some(Instant::now() + TRY_AGAIN);
            return;
        }
        if !mem::take(&mut self.unwanted).is_empty() {
            self.tidy.clips_removed(Instant::now());
        }
        if !mem::take(&mut self.returned).is_empty() {
            self.tidy.clips_deleted(Instant::now());
        }
        (self.reply)(match removed {
            Ok(_) => Reply::Changed,
            Err(e) => Reply::Problem(format!(
                "A copy that was marked as private could not be removed, so it is still in the history: {e}"
            )),
        });
    }

    // Nobody can be told any more.
    fn save_the_rest(&mut self) {
        // The next start brings nothing back.
        self.unwanted.append(&mut self.returned);
        let mut removed = self.store.delete_now(&self.unwanted);
        // For a password it is worth to wait longer than for a copy.
        if removed.as_ref().is_err_and(Error::may_pass) {
            removed = self.store.delete_now(&self.unwanted);
        }
        if let Err(e) = removed {
            let left = "a private copy was not removed before the end";
            log::note("history", &format!("{left}: {e}"));
        }
        for next in &self.unsaved {
            if let Err(e) = self.store.add(&next.clip) {
                let left = "the last copies were not saved before the end";
                return log::note("history", &format!("{left}: {e}"));
            }
        }
    }

    fn search(&self, input: &str, limit: u32) -> Result<Found, Error> {
        let now = now_ms();
        let query = Query::parse(input, now, hoardling_sys::utc_offset_minutes(now))?;
        self.store.search_report(&query, limit)
    }

    fn paste(&mut self, id: ClipId, plain: bool, aim: Aim) -> Result<(), Error> {
        let mut formats = match self.store.formats(id) {
            Ok(formats) if !formats.is_empty() => formats,
            missing => {
                let why = missing.map_or_else(
                    |e| format!("Not pasted: {e}"),
                    |_| "That clip is no longer there.".into(),
                );
                (self.reply)(Reply::NotPasted(why, aim.at));
                return Ok(());
            }
        };
        let is_text = |f: &Format| f.name == "text/plain";
        if plain && formats.iter().any(is_text) {
            formats.retain(is_text);
        }
        (self.reply)(Reply::Ready(formats, aim));
        if self.settings.paste_moves_up {
            self.store.touch(id, now_ms())?;
            (self.reply)(Reply::Changed);
        }
        Ok(())
    }

    // Asked anew before every wait, since any job can have given a clip a time, or taken it away.
    fn look_for_own_times(&mut self) {
        let next = self.store.next_expiry().unwrap_or_default().map(|at| {
            let left = at.saturating_sub(now_ms()).max(0);
            Instant::now() + Duration::from_millis(left as u64)
        });
        self.tidy.expires_next(next);
    }

    // One short step. The jobs that came in the meantime go before the next one.
    fn tidy_up(&mut self) {
        let Some(chore) = self.tidy.start_step(Instant::now()) else {
            return;
        };
        let more = |left| if left { CleanUp::More } else { CleanUp::Done };
        let step = match chore {
            Chore::Purge => self.store.purge_deleted(now_ms()).map(more),
            Chore::Expire => {
                let limits = Limits {
                    max_clips: self.settings.max_clips,
                    max_age_days: self.settings.max_age_days,
                    ..Limits::default()
                };
                self.store.expire(&limits, now_ms()).map(more)
            }
            Chore::Compact => self.store.compact(PAGES_AT_ONCE),
        };
        match step {
            Ok(step) => {
                self.tidy.step_done(step, Instant::now());
                // It does not say whether it removed any.
                if chore == Chore::Expire && step == CleanUp::Done {
                    (self.reply)(Reply::Changed);
                }
                if step == CleanUp::Damaged && !self.told_of_damage {
                    self.told_of_damage = true;
                    let problem = "The file of the history is damaged, so deleted text can stay in it and searches can miss clips.";
                    (self.reply)(Reply::Problem(problem.into()));
                }
            }
            Err(e) if e.may_pass() => self.tidy.try_later(Instant::now()),
            Err(e) => {
                self.tidy.give_up();
                let problem = format!("The history could not be cleaned up: {e}");
                (self.reply)(Reply::Problem(problem));
            }
        }
    }
}

fn next(queue: &Receiver<Job>, due: Option<Instant>) -> Result<Job, RecvTimeoutError> {
    match due {
        Some(due) => queue.recv_timeout(due.saturating_duration_since(Instant::now())),
        None => queue.recv().map_err(|_| RecvTimeoutError::Disconnected),
    }
}

fn is_preview(job: &Job) -> bool {
    matches!(job, Job::Preview { .. })
}

fn is_outdated(job: &Job, later: &VecDeque<Job>) -> bool {
    let is_list = |job: &Job| matches!(job, Job::List { .. });
    is_list(job) && later.iter().any(is_list) || is_preview(job) && later.iter().any(is_preview)
}

pub(crate) fn now_ms() -> i64 {
    let since = UNIX_EPOCH.elapsed().unwrap_or_default();
    i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::Lang;
    use hoardling_core::{Origin, Source};
    use hoardling_sys::TooLarge;
    use std::path::Path;

    fn copy(text: &str) -> Job {
        let loaded = Settings::load(Path::new("no such folder"));
        let recording = Recording::new(&loaded, Arc::new(Lang::new("en", &[])));
        let copied = Copied {
            capture: Capture {
                formats: vec![Format {
                    name: "text/plain".into(),
                    data: text.into(),
                }],
                source_app: None,
                at: now_ms(),
                origin: Origin::default(),
            },
            source: Source::default(),
            others: Vec::new(),
            number: 0,
            too_large: Vec::new(),
            missing: Vec::new(),
        };
        Job::Capture(Box::new(copied), Arc::new(recording), Instant::now())
    }

    fn after(idle: Duration) -> Pace {
        Pace {
            idle,
            ..Pace::default()
        }
    }

    #[test]
    fn a_copy_that_cannot_be_saved_in_time_is_told() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let store = Store::open(&path).unwrap().store;
        let other = rusqlite::Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let (send, replies) = mpsc::channel();
        let reply = move |reply| {
            let _ = send.send(reply);
        };
        let keep_trying = 2 * TRY_AGAIN;
        let pace = Pace {
            keep_trying,
            ..Pace::default()
        };
        let jobs = spawn_with(store, &Settings::default(), pace, reply).unwrap();
        let start = Instant::now();
        jobs.send(copy("one")).unwrap();
        match replies.recv_timeout(Duration::from_secs(20)) {
            Ok(Reply::Problem(why)) => {
                assert!(why.starts_with("The last copy was not saved: "), "{why}");
            }
            _ => panic!("nothing was said"),
        }
        assert!(start.elapsed() >= keep_trying);
    }

    #[test]
    fn a_copy_that_is_saved_later_is_told_of_like_any_other() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let store = Store::open(&path).unwrap().store;
        let other = rusqlite::Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let (send, replies) = mpsc::channel();
        let reply = move |reply| {
            let _ = send.send(reply);
        };
        let jobs = spawn(store, &Settings::default(), reply).unwrap();
        let Job::Capture(mut copied, recording, at) = copy("one") else {
            panic!("no copy");
        };
        copied.too_large = vec![TooLarge {
            format: "text/html".into(),
            bytes: None,
        }];
        jobs.send(Job::Capture(copied, recording, at)).unwrap();
        thread::sleep(2 * TRY_AGAIN);
        other.execute_batch("COMMIT").unwrap();
        let next = || replies.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(matches!(next(), Reply::Problem(why) if why.contains("without its formatting")));
        assert!(matches!(next(), Reply::Changed));

        // An error that stays is told at once, and not after a minute.
        let damage = "ALTER TABLE clips RENAME TO gone";
        other.execute_batch(damage).unwrap();
        jobs.send(copy("two")).unwrap();
        let is_told = |reply| matches!(reply, Reply::Problem(why) if why.contains("was not saved"));
        // The clean-up of the start can still be at work on a busy machine, and fails too.
        while !is_told(next()) {}
    }

    #[test]
    fn only_one_large_copy_is_kept_for_a_locked_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let store = Store::open(&path).unwrap().store;
        let other = rusqlite::Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let (send, replies) = mpsc::channel();
        let reply = move |reply| {
            let _ = send.send(reply);
        };
        let jobs = spawn(store, &Settings::default(), reply).unwrap();
        // Most of it stays below the limit for a single clip.
        for letter in ["a", "b", "c"] {
            jobs.send(copy(&letter.repeat(MOST_UNSAVED / 5 * 2)))
                .unwrap();
        }
        let next = || replies.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(matches!(next(), Reply::Problem(why) if why.contains("too much is waiting")));
        other.execute_batch("COMMIT").unwrap();
        for _ in 0..2 {
            assert!(matches!(next(), Reply::Changed));
        }
    }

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
        let idle = Duration::from_millis(50);
        let jobs = spawn_with(store, &settings, after(idle), reply).unwrap();
        for text in ["one", "two"] {
            jobs.send(copy(text)).unwrap();
        }
        for _ in 0..3 {
            let reply = replies.recv_timeout(Duration::from_secs(20));
            assert!(matches!(reply, Ok(Reply::Changed)));
        }
    }

    #[test]
    fn changed_limits_are_applied_without_another_copy() {
        let (send, replies) = mpsc::channel();
        let reply = move |reply| {
            let _ = send.send(reply);
        };
        let store = Store::in_memory().unwrap();
        let idle = Duration::from_millis(300);
        let jobs = spawn_with(store, &Settings::default(), after(idle), reply).unwrap();
        for text in ["one", "two"] {
            jobs.send(copy(text)).unwrap();
        }
        let next = || replies.recv_timeout(Duration::from_secs(20));
        for _ in 0..2 {
            assert!(matches!(next(), Ok(Reply::Changed)));
        }
        let limit = |max_clips| {
            jobs.send(Job::Settings(Box::new(Settings {
                max_clips,
                ..Settings::default()
            })))
            .unwrap();
        };
        // Mistyped, and corrected at once.
        limit(Some(0));
        limit(Some(1));
        assert!(matches!(next(), Ok(Reply::Changed)));
        jobs.send(Job::List {
            input: String::new(),
            limit: 10,
            ticket: 1,
        })
        .unwrap();
        let Ok(Reply::Rows { rows, .. }) = next() else {
            panic!("no list");
        };
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn a_locked_history_does_not_end_the_clean_up() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let store = Store::open(&path).unwrap().store;
        let (send, replies) = mpsc::channel();
        let reply = move |reply| {
            let _ = send.send(reply);
        };
        let settings = Settings {
            max_clips: Some(1),
            ..Settings::default()
        };
        let idle = Duration::from_millis(300);
        let jobs = spawn_with(store, &settings, after(idle), reply).unwrap();
        for text in ["one", "two", "three"] {
            jobs.send(copy(text)).unwrap();
        }
        let next = || replies.recv_timeout(Duration::from_secs(20));
        for _ in 0..3 {
            assert!(matches!(next(), Ok(Reply::Changed)));
        }
        let other = rusqlite::Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        thread::sleep(idle + Duration::from_secs(1));
        assert!(replies.try_recv().is_err(), "it was told");
        other.execute_batch("COMMIT").unwrap();
        // Said once it is done, and not for every step.
        assert!(matches!(next(), Ok(Reply::Changed)));
        let count = "SELECT count(*) FROM clips";
        let left: u32 = other.query_row(count, [], |row| row.get(0)).unwrap();
        assert_eq!(left, 1);
    }
    #[test]
    fn a_deleted_clip_leaves_the_file_when_no_undo_can_bring_it_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let store = Store::open(&path).unwrap().store;
        let (send, replies) = mpsc::channel();
        let reply = move |reply| {
            let _ = send.send(reply);
        };
        let undo = Duration::from_secs(1);
        let pace = Pace {
            undo,
            ..Pace::default()
        };
        let jobs = spawn_with(store, &Settings::default(), pace, reply).unwrap();
        jobs.send(copy("one")).unwrap();
        let next = || replies.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(matches!(next(), Reply::Changed));
        jobs.send(Job::Delete(vec![ClipId(1)])).unwrap();
        assert!(matches!(next(), Reply::Changed));

        let other = rusqlite::Connection::open(&path).unwrap();
        let count = |what: &str| -> u32 {
            let sql = format!("SELECT count(*) FROM {what}");
            other.query_row(&sql, [], |row| row.get(0)).unwrap()
        };
        assert_eq!(count("clips WHERE deleted_at IS NOT NULL"), 1);
        // As if it was deleted that long ago.
        let long_ago = "UPDATE clips SET deleted_at = 1";
        other.execute(long_ago, []).unwrap();
        let start = Instant::now();
        while count("clips") > 0 || count("meta WHERE key = 'scrub'") > 0 {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "it is still there"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_clip_goes_at_its_own_time_and_not_only_when_idle() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let mut store = Store::open(&path).unwrap().store;
        let (send, replies) = mpsc::channel();
        let reply = move |reply| {
            let _ = send.send(reply);
        };
        let Job::Capture(copied, ..) = copy("secret") else {
            panic!("no copy");
        };
        store.add(&copied.capture).unwrap();
        store
            .set_expires_at(&[ClipId(1)], Some(now_ms() + 500))
            .unwrap();
        let _jobs = spawn(store, &Settings::default(), reply).unwrap();
        let gone = replies.recv_timeout(IDLE / 2).unwrap();
        assert!(matches!(gone, Reply::Changed));
        let other = rusqlite::Connection::open(&path).unwrap();
        let count = "SELECT count(*) FROM clips";
        let left: u32 = other.query_row(count, [], |row| row.get(0)).unwrap();
        assert_eq!(left, 0);
    }
}
