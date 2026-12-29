use crate::buffers::Refused;
use crate::clipboard::Stored;
use crate::groups_view::Groups;
use crate::health::NotSaved;
use crate::listing::{Head, Listing, Rest, Sought, Wanted, list};
use crate::log;
use crate::notice_queue::Cause;
use crate::picture_files::PictureFiles;
use crate::preview::{Ends, Picture, Preview, hidden_line};
use crate::recording::{Judged, Recording, Treated};
use crate::script_thread::{Asked, ScriptThread, told};
use crate::scripts::{Ran, Report, Said, Use};
use crate::settings::{Settings, replace_private};
use crate::sync_run::{self, Arrived};
use crate::tidy::{self, Chore, Tidy};
use crate::vault::{Vault, VaultWork};
use crate::view::Call;
use hoardling_core::script::{Outcome, ScriptClip};
use hoardling_core::{
    Added, Capture, CleanUp, ClipId, Error, Format, GroupId, Kind, Limits, Origin, Seen, Source,
    Store,
};
use hoardling_sys::{Copied, may_be_same_program};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SendError, Sender};
use std::sync::{Arc, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{io, mem};

/// The worker tidies up after this long without a job.
const IDLE: Duration = Duration::from_secs(30);
// The most that one step of the store gives back.
const PAGES_AT_ONCE: u32 = 256;
/// A copy is kept this long while another program locks the history.
const KEEP_TRYING: Duration = Duration::from_secs(60);
const TRY_AGAIN: Duration = Duration::from_millis(250);
/// What may be kept meanwhile, which is as much as the largest copy that Windows hands over.
/// Less in tests, where a build without optimisation needs many seconds to hash so much.
pub(crate) const MOST_UNSAVED: usize = if cfg!(test) { 2 << 20 } else { 128 << 20 };
/// How often the worker looks whether the work on the closed history is done.
const LOOK_AGAIN: Duration = Duration::from_millis(20);
/// The end of the session leaves 4 seconds for everything.
const CLEAR_WITHIN: Duration = Duration::from_secs(2);
/// So much of it is for the scripts of the copies that are not saved yet.
const SCRIPTS_WITHIN: Duration = Duration::from_secs(1);
/// So long a command for the last clip waits for a copy that is not saved yet.
const LAST_WITHIN: Duration = Duration::from_secs(2);
/// So long a question about the history waits for other work that has it and was told to stop.
const BACK_WITHIN: Duration = Duration::from_secs(10);
const STEP_PAUSE: Duration = Duration::from_millis(5);
const NOT_OPEN: &str = "the history is not open";
const LOCKED: &str = "This was not done, because another program locks the history. Try it again.";
pub(crate) const GONE: &str = "That clip is no longer there.";
const TOO_MUCH: &str = "another program locks the history, and too much is waiting for it";
/// For the log, since nobody can be told any more.
pub const ENDED_EARLY: &str = "Hoardling ended while work on the history was still going on. The last copies and changes may be lost.";

/// The work of `Job::Group`. It also says whether it has changed the history.
pub type GroupWork = Box<dyn FnOnce(&mut Store, &mut Option<GroupId>) -> (Call, bool) + Send>;

/// It gets `None` while the history is not open.
pub type Look = Box<dyn FnOnce(Option<&Store>) -> Call + Send>;

/// How long after its copy a program can copy it once more and mark it as private then.
pub(crate) const MARK_WAIT: Duration = Duration::from_millis(500);
/// The mark itself can come later than that, since the clipboard may have to be read once more for it.
const SETTLED: Duration = Duration::from_millis(1500);
/// How long after a copy its cleaned text goes on the system clipboard. Nobody would see that text as
/// private, so it waits until its program cannot mark the copy any more. On Windows a mark raises the
/// number of the clipboard, so one that is only processed later is not missed.
const REPLACE_AFTER: Duration = MARKED_WITHIN;
/// How long after a copy a mark that its program adds to it is still heard. On macOS nobody is told of
/// one, so the listener looks for it now and then.
pub(crate) const MARKED_WITHIN: Duration = if cfg!(target_os = "macos") {
    SETTLED
} else {
    MARK_WAIT
};
/// Two programs that answer each other would go on forever, so only so many copies in a row are
/// replaced.
const MOST_IN_A_ROW: u32 = 10;
/// One that comes later than this after the last replacement does not belong to that row.
const IN_A_ROW: Duration = Duration::from_secs(5);

/// What a clip held when it was read for a paste after which it goes for good.
pub struct Wipe {
    pub(crate) id: ClipId,
    pub(crate) hash: [u8; 32],
}

pub enum Job {
    /// With the rules that it was read with, and when that was.
    Capture(Box<Copied>, Arc<Recording>, Instant),
    /// A program has marked what is on the clipboard now as private. With that program, and when we
    /// saw it. New clips from right before that can be the same copy, so they are removed. With a
    /// number it is only the clip of the copy with that number, however old it is.
    MarkedPrivate(Box<Source>, Instant, Option<i64>),
    /// Nobody can say whether the copy with this number was marked in time, so sync does not send it
    /// by itself.
    MarkNotKnown(i64),
    /// From another computer.
    Received(Box<Arrived>),
    /// Only the newest list that is waiting is made. The answer carries its ticket.
    List {
        wanted: Wanted,
        ticket: u64,
    },
    Preview {
        id: ClipId,
        /// What an image can fill, in pixels.
        room: (u32, u32),
        sought: Option<Arc<Sought>>,
    },
    /// For a row of the list. Every other job goes before it, and it is left out once nobody holds
    /// `wanted` any more.
    Picture {
        id: ClipId,
        scale: f32,
        wanted: Weak<()>,
    },
    /// For the thread of the clipboard, which waits for the clip.
    Fetch {
        id: ClipId,
        to: Sender<Result<Stored, String>>,
    },
    /// The same thread waits for a file with this PNG, whose path it pastes.
    PictureFile {
        png: Vec<u8>,
        /// It is for a drag, which `NotTaken` can follow.
        dragged: bool,
        to: Sender<io::Result<PathBuf>>,
    },
    /// The drag that these files were for came to nothing.
    NotTaken(Vec<PathBuf>),
    /// Where those files go. Sent once, before the first of them.
    PictureFolder(PathBuf),
    /// What this copy buffer holds, for the same thread.
    Buffer(u8, Sender<Result<Vec<Format>, Refused>>),
    /// Fills it, or empties it without any formats. Nothing is done if the last one, which is asked right
    /// before, says no.
    SetBuffer(
        u8,
        Vec<Format>,
        Sender<Result<(), Refused>>,
        Box<dyn FnOnce() -> bool + Send>,
    ),
    /// These were pasted or typed, in this order.
    Used(Vec<ClipId>),
    /// A clip that goes after one paste was pasted.
    Pasted(Wipe),
    Delete(Vec<ClipId>),
    /// New clips of texts that a tool made from the clip `from`, the first one on top.
    Make {
        from: ClipId,
        texts: Vec<String>,
        recording: Arc<Recording>,
    },
    /// Applies the limits now instead of at the next idle moment.
    Expire,
    /// Gets what no undo can bring back out of the file now. Follows work that called
    /// `Store::delete_now` or `Store::end_undo`, or the text stays in the file for a while.
    Purge,
    /// Gets what is deleted for good out of the file now and gives its space back to the disk. What it
    /// looks up afterwards is only done if the file could be cleaned up. Otherwise the reason is told.
    Compact(Look),
    /// Work that one part of the app brings along. What it gives back is called on the UI thread. It
    /// holds up every other job, copies too, and nothing limits what waits behind it. So work of more than
    /// a second belongs into `Reopen` or into steps that send the next one. A panic in it ends the released
    /// Hoardling at once.
    With(Box<dyn FnOnce(&mut Store) -> Call + Send>),
    /// `With` for the groups. It can also read and change the group that new copies go into.
    Group(GroupWork),
    /// Work that only looks, for a page that wants to know something. Unlike `With` it does not count as a
    /// change: a page that asks again after each `Changed` would never come to rest.
    Read(Look),
    /// `Read` for a clip that is about to leave this computer. It gets `None` too if the clip was
    /// marked as private and is only still stored, or while a later step of its copy is not saved yet.
    Leave(ClipId, Look),
    /// `Read` for whoever wants the last clip. A copy that waits, mostly for the scripts, is saved before.
    /// If that takes too long, or if there is another copy meanwhile, this is called on the UI thread instead.
    Last(Look, Call),
    /// `Read` as soon as no work has the history. It gets `None` if that takes too long, or if the history
    /// is closed after it. Nothing is told then.
    Back(Look),
    /// The job in it, for a page that waits until it is done. If the job was refused, mostly because the
    /// history is not open, the reason is told and then this is called on the UI thread.
    OrElse(Box<Job>, Call),
    /// Closes the history, does the work on a thread of its own and goes on with the history that
    /// comes out of it. Copies wait for that one. A panic in the work ends the released Hoardling at once,
    /// and so can the computer: at every moment it has to leave a history that opens at the next start.
    Reopen(VaultWork),
    /// The job in it, once no copy waits to be saved or removed and the last new one is too old to be
    /// marked as private. For work that writes the clips into another file, where nobody would find such
    /// a copy again. Other jobs go first meanwhile. After a minute it is refused, a `Read` with `None`.
    /// It goes around `OrElse`, not into it.
    Settled(Box<Job>),
    /// Work on the lock of the history, such as locking it, trying a password or encrypting it. It runs on
    /// a thread of its own like `Reopen`, gets the history as it is, open or not, and is never refused: it
    /// waits until other work is done, and a private copy that cannot be removed now goes once the history
    /// is open again. If the history is gone after it, the copies that waited are lost, which is told.
    Vault(VaultWork),
    /// The person has changed them.
    Settings(Box<Settings>),
    /// From now on these are asked about each copy.
    Scripts(Arc<ScriptThread>),
    /// Puts a small file with this text in the data folder. If that fails it only goes into the log.
    Write(PathBuf, String),
    /// The person quits or the session ends. Without it before `Stop` another copy of Hoardling goes on
    /// with this history, so nothing in it is cleared.
    Quitting,
    /// Whatever was sent before this is still done.
    Stop,
}

pub enum Reply {
    Rows {
        ticket: u64,
        listing: Listing,
    },
    /// Of the rows from this one on, for a list that came without them.
    Heads {
        ticket: u64,
        from: usize,
        heads: Vec<Option<Head>>,
    },
    /// The list with this ticket could not be made.
    NoRows {
        ticket: u64,
        why: String,
    },
    Preview(ClipId, Preview),
    /// `None` when the clip is no image after all.
    Picture(ClipId, Option<Picture>),
    /// The history is not what the last rows showed.
    Changed,
    /// The same, because a copy was saved.
    Saved,
    /// What `Store::is_damaged` says of the history now. Only news: it is not damaged until then.
    Damaged(bool),
    /// The history is closed for work on it, or open again.
    Open(bool),
    /// What `With`, `Reopen` and `Vault` came to.
    Then(Call),
    /// Something else to say, mostly that it went wrong. One plain sentence without anything out of
    /// a clip, like the other one. It can name a rule, so it never goes into the log.
    Problem(Cause, String),
    /// Every private copy that could not be removed is gone after all.
    PrivateRemoved,
    /// The same, for copies that are lost.
    NotSaved(NotSaved, String),
    /// A copy is lost, because the history is closed and nothing is at work on it.
    NoHistory,
    /// The database is closed and nothing follows.
    Stopped,
}

/// Starts the thread that owns the database. `reply` is called on that thread.
pub fn spawn(
    vault: impl Into<Vault>,
    settings: &Settings,
    reply: impl Fn(Reply) + Send + 'static,
) -> io::Result<Sender<Job>> {
    spawn_with(vault, settings, Pace::default(), reply)
}

/// How long the worker waits for what. Only tests change it.
struct Pace {
    idle: Duration,
    keep_trying: Duration,
    back: Duration,
    undo: Duration,
}

impl Default for Pace {
    fn default() -> Pace {
        Pace {
            idle: IDLE,
            keep_trying: KEEP_TRYING,
            back: BACK_WITHIN,
            undo: tidy::UNDO,
        }
    }
}

fn spawn_with(
    vault: impl Into<Vault>,
    settings: &Settings,
    pace: Pace,
    reply: impl Fn(Reply) + Send + 'static,
) -> io::Result<Sender<Job>> {
    let mut worker = worker(vault.into(), settings, pace, reply);
    let (jobs, queue) = mpsc::channel();
    thread::Builder::new()
        .name("history".into())
        .spawn(move || {
            if let Some(store) = worker.vault.store.take() {
                worker.go_on_with(store);
            }
            worker.run(&queue);
        })?;
    Ok(jobs)
}

/// It has not begun, so its store is still in the vault.
fn worker<F: Fn(Reply)>(vault: Vault, settings: &Settings, pace: Pace, reply: F) -> Worker<F> {
    Worker {
        store: None,
        vault,
        at_work: None,
        held: VecDeque::new(),
        reply,
        tidy: new_tidy(&pace, settings),
        compacted: None,
        told_of_damage: false,
        damaged: false,
        undo_ended: None,
        expired_until: i64::MIN,
        unsaved: VecDeque::new(),
        last: Vec::new(),
        back: Vec::new(),
        not_kept: 0,
        fresh: Vec::new(),
        older: Vec::new(),
        added_to: Vec::new(),
        unwanted: Vec::new(),
        returned: Vec::new(),
        overwritten: Vec::new(),
        stuck: Vec::new(),
        pasted: Vec::new(),
        at_closing: Vec::new(),
        replaces: None,
        replaced: None,
        try_at: None,
        rest: None,
        pictures: Vec::new(),
        pace,
        settings: settings.clone(),
        synced: settings.sync,
        received: (0, 0),
        scripts: None,
        collects: None,
        picture_files: None,
        quits: false,
    }
}

fn new_tidy(pace: &Pace, settings: &Settings) -> Tidy {
    Tidy::new(
        pace.idle,
        pace.undo,
        has_age_limit(settings),
        Instant::now(),
    )
}

struct Work {
    done: JoinHandle<(Vault, Call)>,
    /// The history was open before it. If it was locked, nothing is recorded, and a password that
    /// was copied to open it must not be the first clip in it.
    keeps_copies: bool,
    /// It can leave the history locked. What waits then must not go into the next one, which can be
    /// readable for everybody.
    locks: bool,
}

struct Worker<F> {
    /// `None` while there is work on it, and while it is locked or cannot be opened.
    store: Option<Store>,
    /// What work on the lock needs besides, so the store in it is never here.
    vault: Vault,
    at_work: Option<Work>,
    /// Jobs that wait until no copy can be marked as private any more, and since when.
    held: VecDeque<(Job, Instant)>,
    reply: F,
    tidy: Tidy,
    /// What somebody wants to know once the file is cleaned up.
    compacted: Option<Look>,
    told_of_damage: bool,
    /// What the last `Reply::Damaged` said.
    damaged: bool,
    /// What the history before had given up for good. `None` for the first one of a run.
    undo_ended: Option<i64>,
    /// The time of the last expiry by the clock.
    expired_until: i64,
    /// The copies that are not in the history yet.
    unsaved: VecDeque<Unsaved>,
    /// `Job::Last`, until when each waits for them.
    last: Vec<(Look, Call, Instant)>,
    /// Those of `Job::Back`, and until when they wait.
    back: Vec<(Look, Instant)>,
    /// How many there was no room for while the history was closed.
    not_kept: usize,
    /// The new clips that can still be marked as private.
    fresh: Vec<Fresh>,
    /// Those that were here before such a copy, or in the history before this one. They stay, and only
    /// sync has to hear of a mark.
    older: Vec<(ClipId, Made)>,
    /// Those of them that got something from the copy besides its text, which goes on a mark, and
    /// whether its text was cleaned.
    added_to: Vec<(ClipId, Made, bool)>,
    /// Those that were, until they are removed.
    unwanted: Vec<ClipId>,
    /// Those that were, but that the person had deleted before the copy brought them back. They are
    /// deleted again, so an undo still finds them.
    returned: Vec<ClipId>,
    /// Clips that stay, but still have something of a private copy with the same text, and whether
    /// that was cleaned.
    overwritten: Vec<(ClipId, bool)>,
    /// Private copies that could not be removed and are still stored.
    stuck: Vec<ClipId>,
    /// Those that go because they were pasted, until they are removed.
    pasted: Vec<Wipe>,
    /// When the new clips were last used, as the history was closed. In another history the same
    /// numbers stand for other clips.
    at_closing: Vec<(ClipId, i64)>,
    /// The cleaned text of the last copy, until it goes on the system clipboard.
    replaces: Option<Replaces>,
    /// The last one that went there.
    replaced: Option<Replaced>,
    try_at: Option<Instant>,
    /// What the newest list came without.
    rest: Option<Rest>,
    pictures: Vec<WaitingPicture>,
    pace: Pace,
    settings: Settings,
    /// Whether sync was on at any time of this run.
    synced: bool,
    /// How many clips have come from other computers since the limits were applied, and their bytes.
    received: (u32, u64),
    scripts: Option<Arc<ScriptThread>>,
    /// New copies go into this group. It is kept by id, because two groups can have one path.
    collects: Option<GroupId>,
    picture_files: Option<PictureFiles>,
    /// See `Job::Quitting`.
    quits: bool,
}

struct WaitingPicture {
    id: ClipId,
    scale: f32,
    wanted: Weak<()>,
}

struct Fresh {
    id: ClipId,
    was_deleted: bool,
    made: Made,
}

/// The programs that can have made a copy, and when we read it.
#[derive(Clone)]
struct Made {
    by: Vec<Source>,
    at: Instant,
    /// When the first step of this copy was read. `at` is that of the last one.
    since: Instant,
    /// As in `Copied`.
    number: i64,
    /// Clips with the same one are the same clip.
    hash: [u8; 32],
    /// The same for the text that the rules make of it.
    cleaned: [u8; 32],
}

impl Made {
    fn is_right_before(&self, marked: &Source, at: Instant) -> bool {
        at.saturating_duration_since(self.at) <= MARK_WAIT
            && self
                .by
                .iter()
                .any(|source| may_be_same_program(source, marked))
    }

    /// A program can take several steps for one copy, and it marks what the last one left. The earlier
    /// ones do not leave this computer before this one is saved, so it speaks for all of them.
    fn follows<'a>(&mut self, earlier: impl Iterator<Item = &'a mut Made>) {
        let mut by = self.by.clone();
        for one in earlier {
            if self.by.iter().any(|by| one.is_right_before(by, self.at)) {
                one.at = self.at;
                one.number = self.number;
                let new = one.by.iter().filter(|one| !by.contains(one));
                by.extend(new.cloned().collect::<Vec<_>>());
            }
        }
        self.by = by;
    }
}

struct Replaces {
    id: ClipId,
    made: Made,
    formats: Vec<Format>,
}

struct Replaced {
    /// The `Made::hash` of a copy of it.
    hash: [u8; 32],
    at: Instant,
    in_a_row: u32,
}

struct Unsaved {
    what: Waiting,
    /// What to say once it is saved.
    remarks: Vec<String>,
    try_until: Instant,
}

enum Waiting {
    Copy(Box<NewCopy>),
    Arrived(Box<Arrived>),
}

struct NewCopy {
    clip: Capture,
    made: Made,
    /// Of `clip`, without what the rules make of it. A script can have changed it since it was made.
    hash: [u8; 32],
    /// What the rules make of `clip`.
    treated: Treated,
    /// For the text that a script puts in its place.
    recording: Arc<Recording>,
    /// It has only the text that we had put on the clipboard, so a clip with that loses nothing to it.
    is_ours: bool,
    /// What the scripts are asked about it, until they have answered.
    asked: Option<Asked>,
    /// From a script.
    title: Option<String>,
    group: Option<String>,
    /// What was said of the scripts that failed on it, which can be nothing. `None` if none did.
    failed: Option<Report>,
    /// The group for new copies when it was made.
    collects: Option<GroupId>,
}

impl Waiting {
    fn copy(&self) -> Option<&NewCopy> {
        match self {
            Waiting::Copy(copy) => Some(copy),
            Waiting::Arrived(_) => None,
        }
    }

    fn copy_mut(&mut self) -> Option<&mut NewCopy> {
        match self {
            Waiting::Copy(copy) => Some(copy),
            Waiting::Arrived(_) => None,
        }
    }

    fn lost(self, kind: NotSaved, why: &str) -> Reply {
        match self {
            Waiting::Copy(..) => {
                Reply::NotSaved(kind, format!("The last copy was not saved: {why}"))
            }
            Waiting::Arrived(arrived) => Reply::Then(arrived.lost(why)),
        }
    }
}

impl NewCopy {
    fn size(&self) -> usize {
        let copied: usize = self.clip.formats.iter().map(|f| f.data.len()).sum();
        copied + self.treated.cleaned.as_ref().map_or(0, String::len)
    }

    /// Goes by what the scripts said. `false` when it is not to be saved.
    fn hear(&mut self, ran: Ran) -> (bool, Option<Report>) {
        let asked = self.asked.take();
        if ran.failed || ran.unread {
            self.failed = Some(ran.error.clone().unwrap_or_default());
        }
        let clip = match ran.outcome {
            Outcome::Skip => return (false, ran.error),
            Outcome::Keep(_) if ran.failed => return (true, ran.error),
            Outcome::Keep(clip) => clip,
        };
        let text = clip.text.unwrap_or_default();
        let before = self.clip.text().unwrap_or_default();
        // A picture or files are not given up for a text that was not there.
        if !before.is_empty() && text != before {
            if text.is_empty() {
                let emptied = Report(vec![Said::Emptied]);
                if let Some(asked) = asked {
                    asked.keep(&emptied);
                }
                let mut said = ran.error.unwrap_or_else(|| Report(Vec::new()));
                said.0.extend(emptied.0);
                return (false, Some(said));
            }
            self.clip = self.clip.cleaned(&text);
            self.hash = self.clip.hash();
            self.is_ours = false;
            if let Some(source) = self.made.by.first() {
                self.treated = self.recording.treat(&self.clip, source);
            }
        }
        (self.title, self.group) = (clip.title, clip.group);
        // It would not count, and nothing has to wait for it.
        self.group.take_if(|_| self.treated.group.is_some());
        (true, ran.error)
    }

    fn add(&self, store: &mut Store) -> Result<Added, Error> {
        match &self.treated.cleaned {
            Some(cleaned) => store.add_cleaned(&self.clip, cleaned),
            None if self.is_ours => store.add_made(&self.clip),
            None => store.add(&self.clip),
        }
    }

    /// Fails at once while another program writes.
    fn try_add(&self, store: &mut Store) -> Result<Added, Error> {
        match &self.treated.cleaned {
            None if !self.is_ours => store.try_add(&self.clip, &self.hash),
            _ => store.at_once(|store| self.add(store)),
        }
    }

    /// Whether this is only our own text, which its clip had already.
    fn is_echo(&self, added: Added) -> bool {
        self.is_ours && matches!(added, Added::Moved(_))
    }

    /// Whether the clip got more from it than the text, which another clip can have already.
    fn has_more(&self, added: Added) -> bool {
        !self.is_echo(added)
            && (self.treated.cleaned.is_some()
                || self.clip.formats.len() > 1
                || self.clip.origin != Origin::default())
    }
}

impl<F: Fn(Reply)> Worker<F> {
    fn run(mut self, queue: &Receiver<Job>) {
        let mut waiting = VecDeque::new();
        loop {
            self.look_for_stuck();
            self.look_for_last();
            waiting.extend(queue.try_iter());
            if self.at_work.as_ref().is_some_and(|w| w.done.is_finished()) {
                self.end_work();
            }
            self.look_for_back();
            let next_job = waiting.pop_front();
            let Some(job) = next_job.or_else(|| self.settled()) else {
                let waits = || {
                    waiting.extend(queue.try_iter());
                    !waiting.iter().all(is_picture)
                };
                if self.catch_up(waits) {
                    continue;
                }
                let look = (!self.held.is_empty()).then(|| Instant::now() + LOOK_AGAIN);
                let other = self.tidy_picture_files().into_iter().chain(look).min();
                match next(queue, self.due().into_iter().chain(other).min()) {
                    Ok(job) => waiting.push_back(job),
                    Err(RecvTimeoutError::Timeout) if self.replace_copy() => {}
                    Err(RecvTimeoutError::Timeout) if self.store.is_none() => {}
                    // It only looked after a job that is held or after the files of pictures.
                    Err(RecvTimeoutError::Timeout)
                        if other.is_some() && self.due().is_none_or(|at| at > Instant::now()) => {}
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
            if let Job::Settled(job) = job {
                self.held.push_back((*job, Instant::now()));
                continue;
            }
            let (job, or_else) = match job {
                Job::OrElse(job, call) => (*job, Some(call)),
                job => (job, None),
            };
            let now = Instant::now();
            match job {
                Job::Stop => break,
                Job::Delete(_) => self.tidy.clips_deleted(now),
                Job::Expire => self.tidy.expire_now(now),
                Job::Purge => self.tidy.purge_now(now),
                _ => self.tidy.disturbed(now),
            }
            if let Job::Preview { id, room, sought } = job {
                let waits = || {
                    waiting.extend(queue.try_iter());
                    !waiting.iter().all(is_picture)
                };
                let made = self.preview(id, room, sought.as_deref(), waits);
                if !made && !waiting.iter().any(is_preview) {
                    waiting.push_back(Job::Preview { id, room, sought });
                }
                continue;
            }
            if let Err(why) = self.work(job) {
                (self.reply)(Reply::Problem(Cause::HistoryTrouble, why));
                if let Some(call) = or_else {
                    (self.reply)(Reply::Then(call));
                }
            }
        }
        self.end_work();
        self.save_the_rest();
        if self.quits && self.settings.clear_on_quit {
            self.clear_the_history();
        }
        if let Some(files) = &mut self.picture_files {
            // No undo brings anything back after this run.
            if let Some(store) = &mut self.store {
                let _ = store.end_undo();
            }
            files.end(|mark| self.store.as_ref()?.holds_hash(mark).ok());
        }
        self.remove_open_pictures();
        drop(self.store);
        // Such as the next step of longer work, which did not know of the end.
        waiting.extend(queue.try_iter());
        if waiting
            .iter()
            .chain(self.held.iter().map(|(job, _)| job))
            .any(is_missed)
        {
            log::note("history", ENDED_EARLY);
        }
        (self.reply)(Reply::Stopped);
    }

    /// The first job that is held, if it can be done now.
    fn settled(&mut self) -> Option<Job> {
        let since = self.held.front()?.1;
        let is_old = |made: &Made| made.at.elapsed() >= SETTLED;
        let is_at_rest = self.store.is_none()
            || self.unsaved.is_empty()
                && self.unwanted.is_empty()
                && self.returned.is_empty()
                && self.overwritten.is_empty()
                && self.pasted.is_empty()
                && self.fresh.iter().map(|one| &one.made).all(is_old)
                && self.added_to.iter().map(|(_, made, _)| made).all(is_old);
        if self.at_work.is_none() && is_at_rest {
            return self.held.pop_front().map(|(job, _)| job);
        }
        if since.elapsed() >= self.pace.keep_trying
            && let Some((job, _)) = self.held.pop_front()
        {
            self.refuse(job, LOCKED.into());
        }
        None
    }

    fn refuse(&self, job: Job, why: String) {
        (self.reply)(match job {
            Job::OrElse(job, call) => {
                self.refuse(*job, why);
                Reply::Then(call)
            }
            Job::Read(look) => Reply::Then(look(None)),
            _ => Reply::Problem(Cause::HistoryTrouble, why),
        });
    }

    /// When it has to look after something without a job.
    fn due(&mut self) -> Option<Instant> {
        if self.at_work.is_some() {
            return Some(Instant::now() + LOOK_AGAIN);
        }
        self.look_for_own_times();
        self.store.as_ref()?;
        let tidy_at = self.tidy.due().map(|(_, at)| at);
        let replace_at = self
            .replaces
            .as_ref()
            .map(|one| one.made.at + REPLACE_AFTER);
        [self.try_at, tidy_at, replace_at]
            .into_iter()
            .flatten()
            .min()
    }

    /// Gives when to look again.
    fn tidy_picture_files(&mut self) -> Option<Instant> {
        let holds = |mark: &[u8]| self.store.as_ref()?.holds_hash(mark).ok();
        let files = self.picture_files.as_mut()?;
        Some(Instant::now() + files.tidy(SystemTime::now(), holds)?)
    }

    /// The files of pictures from an encrypted history, which any program can read.
    fn remove_open_pictures(&mut self) {
        if self.vault.was_encrypted.is_so()
            && let Some(files) = &mut self.picture_files
        {
            files.remove_all();
        }
    }

    fn go_on_with(&mut self, mut store: Store) {
        store.set_max_clip_bytes(max_clip_bytes(&self.settings));
        store.set_max_total_bytes(self.settings.max_history_mb.map(bytes));
        // The copies that wait are newer than a clearing before this.
        store.take_cleared();
        match self.undo_ended {
            Some(ended) => store.end_undo_until(ended),
            // What earlier runs deleted is not brought back. If this fails, the purge that comes next
            // leaves the newest of it, and another one follows.
            None => drop(store.end_undo()),
        }
        let known = mem::take(&mut self.at_closing);
        let is_same =
            |id| matches!(store.row(id), Ok(Some(row)) if known.contains(&(id, row.used_at)));
        // Those of another history are out of reach here, but sync may have sent them.
        let gone = self.fresh.extract_if(.., |one| !is_same(one.id));
        self.older.extend(gone.map(|one| (one.id, one.made)));
        self.added_to.retain(|(id, ..)| is_same(*id));
        self.overwritten.retain(|(id, _)| is_same(*id));
        self.replaces.take_if(|one| !is_same(one.id));
        self.unwanted.retain(|id| is_same(*id));
        self.returned.retain(|id| is_same(*id));
        // In another history it stays said: the file that has the copy was not looked at.
        self.stuck.retain(|id| is_same(*id));
        self.pasted.retain(|wipe| is_same(wipe.id));
        self.store = Some(store);
        self.find_collects();
        // There the number of a group can be the one of another.
        for copy in self
            .unsaved
            .iter_mut()
            .filter_map(|one| one.what.copy_mut())
        {
            copy.collects = self.collects;
        }
        self.told_of_damage = false;
        // What stopped the clean-up of the one before does not have to stop this one.
        self.tidy = new_tidy(&self.pace, &self.settings);
        self.look_for_damage();
    }

    fn look_for_damage(&mut self) {
        // An error is no answer.
        let damaged = self.store.as_ref().map(Store::is_damaged);
        if let Some(Ok(damaged)) = damaged
            && mem::replace(&mut self.damaged, damaged) != damaged
        {
            (self.reply)(Reply::Damaged(damaged));
        }
    }

    // The one that is held stays, if the setting still names it.
    fn find_collects(&mut self) {
        let Some(store) = &self.store else { return };
        let path = &self.settings.active_group;
        if path.is_empty() {
            self.collects = None;
        } else if let Ok(groups) = store.groups() {
            let groups = Groups::new(groups, "");
            if self.collects.is_none_or(|id| groups.path(id) != *path) {
                self.collects = groups.find(path);
            }
        }
    }

    fn begin_work(&mut self, work: VaultWork) -> Result<(), String> {
        if self.at_work.is_some() || self.vault.shut.is_some() {
            return Err(not_done());
        }
        let overwritten = self.forget_overwritten().map(|e| (still_there(&e), e));
        let unwanted = self.remove_unwanted().map(|e| (still_there(&e), e));
        let pasted = self.remove_pasted().map(|e| (not_wiped(&e), e));
        for (problem, e) in overwritten.into_iter().chain(unwanted).chain(pasted) {
            // The work would find the private copy, and a backup would keep it for good.
            if e.is_locked() {
                // The window has already taken the clips away.
                (self.reply)(Reply::Changed);
                return Err("This was not done, because another program locks the history and a private copy is still in it. Try it again.".into());
            }
            // This can last until the next start, and no backup at all would be worse.
            (self.reply)(problem);
        }
        self.hand_over(work, false)
    }

    fn begin_vault_work(&mut self, work: VaultWork) -> Result<(), String> {
        self.end_work();
        // The last chance for what waits, if the work locks the history.
        let until = Instant::now() + SCRIPTS_WITHIN;
        self.save();
        while self.store.is_some() && !self.unsaved.is_empty() && Instant::now() < until {
            thread::sleep(LOOK_AGAIN);
            self.save();
        }
        self.save_by(NewCopy::add, false);
        // No text of a clip goes to the clipboard any more.
        (self.replaces, self.replaced) = (None, None);
        self.hand_over(work, true)
    }

    fn hand_over(&mut self, work: VaultWork, locks: bool) -> Result<(), String> {
        let (give, get) = mpsc::channel();
        let thread = thread::Builder::new().name("history-work".into());
        // The history follows only once the thread is there: its key can be the last one.
        let done = match thread.spawn(move || work(get.recv().unwrap_or_default())) {
            Ok(done) => done,
            Err(e) => {
                // The window has already taken the clips away.
                (self.reply)(Reply::Changed);
                return Err(format!("This was not done: {e}"));
            }
        };
        if let Some(store) = &self.store {
            let added_to = self.added_to.iter().map(|(id, ..)| *id);
            let new = self.fresh.iter().map(|one| one.id).chain(added_to);
            let marked = self
                .unwanted
                .iter()
                .chain(&self.returned)
                .chain(self.overwritten.iter().map(|(id, _)| id))
                .chain(&self.stuck)
                .chain(self.pasted.iter().map(|wipe| &wipe.id));
            let marked = marked.copied();
            let used_at = |id| Some((id, store.row(id).ok()??.used_at));
            self.at_closing = new.chain(marked).filter_map(used_at).collect();
            self.undo_ended = Some(store.undo_ended());
        }
        if self.settings.sync {
            (self.reply)(Reply::Then(sync_run::history_closed()));
        }
        (self.reply)(Reply::Open(false));
        // The numbers in it may belong to other clips afterwards.
        self.rest = None;
        let keeps_copies = self.store.is_some();
        let _ = give.send(Vault {
            store: self.store.take(),
            ..mem::take(&mut self.vault)
        });
        self.at_work = Some(Work {
            done,
            keeps_copies,
            locks,
        });
        Ok(())
    }

    /// Waits for the work on the history, if there is any.
    fn end_work(&mut self) {
        let Some(work) = self.at_work.take() else {
            return;
        };
        match work.done.join() {
            Ok((vault, call)) => {
                self.vault = vault;
                if let Some(store) = self.vault.store.take() {
                    self.go_on_with(store);
                    self.look_for_deleted();
                    (self.reply)(Reply::Open(true));
                } else {
                    self.remove_open_pictures();
                    if work.locks && self.vault.shut.is_none() {
                        self.lose_the_rest();
                    }
                }
                (self.reply)(Reply::Then(call));
            }
            // Only without `panic = "abort"`, as in the tests.
            Err(_) => {
                let why = "The work on the history broke off, so the history is closed until Hoardling starts again";
                (self.reply)(Reply::Problem(Cause::HistoryClosed, why.into()));
            }
        }
        (self.reply)(Reply::Changed);
        let until = Instant::now() + self.pace.keep_trying;
        for one in &mut self.unsaved {
            one.try_until = until;
        }
        match (&self.store, self.unsaved.len()) {
            (Some(_), _) => self.save(),
            (None, 0) => {}
            (None, n) => (self.reply)(Reply::Problem(
                Cause::HistoryClosed,
                format!("The history is not open. Copies that wait for it: {n}"),
            )),
        }
        let not_kept = mem::take(&mut self.not_kept);
        if not_kept > 0 {
            let lost = format!(
                "While the history was closed, not every copy could be kept. Copies that are lost: {not_kept}"
            );
            // At the end nobody hears the reply.
            log::note("history", &lost);
            (self.reply)(Reply::NotSaved(NotSaved::Other, lost));
        }
    }

    /// What waits must not go into the next history, see `Work::locks`.
    fn lose_the_rest(&mut self) {
        // Such as a restore, which would open the history again.
        for (job, _) in mem::take(&mut self.held) {
            self.refuse(job, not_done());
        }
        for one in mem::take(&mut self.unsaved) {
            match one.what {
                Waiting::Copy(_) => self.not_kept += 1,
                Waiting::Arrived(arrived) => (self.reply)(Reply::Then(arrived.lost(NOT_OPEN))),
            }
        }
        // A copy can still be marked as private, but that needs only its number and its program.
        let fresh = self.fresh.iter_mut().map(|one| &mut one.made);
        let there = self.older.iter_mut().map(|(_, made)| made);
        let there = there.chain(self.added_to.iter_mut().map(|(_, made, _)| made));
        for made in fresh.chain(there) {
            (made.hash, made.cleaned) = ([0; 32], [0; 32]);
            for by in &mut made.by {
                (by.window_title, by.page_address) = (Seen::Missing, Seen::Missing);
            }
        }
    }

    fn work(&mut self, job: Job) -> Result<(), String> {
        match job {
            Job::Capture(copied, recording, at) => {
                let by = copied.sources().cloned().collect();
                let number = copied.number;
                let name = copied.source.program.clone();
                match recording.judge(*copied) {
                    Judged::Save(clip, remarks, treated) => {
                        let app = clip.source_app.clone();
                        let hash = clip.hash();
                        let cleaned = treated.cleaned.as_ref();
                        let made = Made {
                            by,
                            at,
                            since: at,
                            number,
                            hash,
                            cleaned: cleaned.map_or(hash, |text| clip.cleaned(text).hash()),
                        };
                        self.capture(clip, remarks, treated, made, recording);
                        self.name(app, name);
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
                self.replaces.take_if(|one| is_it(&one.made));
                self.unsaved
                    .retain(|one| !one.what.copy().is_some_and(|copy| is_it(&copy.made)));
                let mut marked = Vec::new();
                for one in self.fresh.extract_if(.., |one| is_it(&one.made)) {
                    marked.push((one.id, one.made.since));
                    if one.was_deleted {
                        self.returned.push(one.id);
                    } else {
                        self.unwanted.push(one.id);
                    }
                }
                let older = self.older.extract_if(.., |(_, made)| is_it(made));
                marked.extend(older.map(|(id, made)| (id, made.since)));
                let stays = |(id, _): &(ClipId, bool)| !self.unwanted.contains(id);
                let added_to = self.added_to.extract_if(.., |(_, made, _)| is_it(made));
                let added_to = added_to.map(|(id, _, was_cleaned)| (id, was_cleaned));
                self.overwritten.extend(added_to.filter(stays));
                if self.synced && !marked.is_empty() {
                    // Before they are removed, which another program can hold up.
                    (self.reply)(Reply::Then(sync_run::taken_back(marked)));
                }
                self.save();
                Ok(())
            }
            Job::MarkNotKnown(number) => {
                let is_it = |made: &Made| made.number == number;
                let unsaved = self.unsaved.iter_mut();
                for copy in unsaved.filter_map(|one| one.what.copy_mut()) {
                    if is_it(&copy.made) {
                        // Its program can say the same.
                        copy.made.by.iter_mut().for_each(|by| by.stays_here = true);
                    }
                }
                let fresh = self.fresh.iter().map(|one| (one.id, &one.made));
                let older = self.older.iter().map(|(id, made)| (*id, made));
                let clips = fresh.chain(older).filter(|(_, made)| is_it(made));
                let clips = clips.map(|(id, made)| (id, made.by.clone())).collect();
                if self.synced {
                    (self.reply)(Reply::Then(sync_run::mark_not_known(clips)));
                }
                Ok(())
            }
            Job::Received(arrived) => {
                self.receive(arrived);
                Ok(())
            }
            Job::List { wanted, ticket } => {
                let store = self.store.as_ref().ok_or("The history is not open");
                let listed = store
                    .map_err(String::from)
                    .and_then(|store| list(store, &wanted, ticket));
                self.rest = None;
                (self.reply)(match listed {
                    Ok((mut listing, rest)) => {
                        if self.settings.hide_text {
                            hide(&mut listing);
                        } else {
                            self.rest = rest;
                        }
                        Reply::Rows { ticket, listing }
                    }
                    Err(why) => Reply::NoRows { ticket, why },
                });
                Ok(())
            }
            Job::Picture { id, scale, wanted } => {
                self.pictures.push(WaitingPicture { id, scale, wanted });
                Ok(())
            }
            Job::Fetch { id, to } => {
                // Whoever has stopped waiting has said so already.
                let _ = to.send(self.read(id));
                Ok(())
            }
            Job::PictureFile { png, dragged, to } => {
                // A paste can have fetched its picture just before the history was locked.
                let is_locked = self.store.is_none() && self.vault.was_encrypted.is_so();
                let files = self.picture_files.as_mut().filter(|_| !is_locked);
                let make = if dragged {
                    PictureFiles::lend
                } else {
                    PictureFiles::write
                };
                let written = files.map(|files| make(files, png, SystemTime::now()));
                let written = written.unwrap_or_else(|| Err(io::ErrorKind::NotFound.into()));
                // Nobody waits for it any more, so no drag began that could give it back.
                if let Err(SendError(Ok(path))) = to.send(written)
                    && dragged
                    && let Some(files) = &mut self.picture_files
                {
                    files.not_taken(&[path]);
                }
                Ok(())
            }
            Job::NotTaken(paths) => {
                if let Some(files) = &mut self.picture_files {
                    files.not_taken(&paths);
                }
                Ok(())
            }
            Job::PictureFolder(folder) => {
                self.picture_files = Some(PictureFiles::new(folder));
                // Those of a run that was cut off.
                self.remove_open_pictures();
                Ok(())
            }
            Job::Buffer(slot, to) => {
                let held = self.store.as_ref().ok_or(Refused::Failed);
                let held = held.and_then(|store| store.buffer(slot).map_err(not_filled));
                let _ = to.send(held);
                Ok(())
            }
            Job::SetBuffer(slot, formats, to, is_wanted) => {
                let filled = match &mut self.store {
                    Some(store) if is_wanted() => {
                        store.set_buffer(slot, &formats).map_err(not_filled)
                    }
                    _ => Err(Refused::Failed),
                };
                if filled.is_ok() {
                    // What it held before is still in the file, and this is the only way to be rid of it.
                    self.tidy.clips_removed(Instant::now());
                }
                let _ = to.send(filled);
                Ok(())
            }
            Job::Used(ids) => self.move_up(&ids),
            Job::Pasted(wipe) => {
                if let Some(files) = &mut self.picture_files {
                    files.wiped(&wipe.hash);
                }
                self.pasted.push(wipe);
                self.save();
                Ok(())
            }
            Job::Delete(ids) => {
                let deleted = self.store.as_mut().map(|store| store.delete(&ids));
                // Also when it failed: the window has already taken the rows away.
                (self.reply)(Reply::Changed);
                deleted.ok_or_else(not_done)?.map(drop).map_err(text)
            }
            Job::Make {
                from,
                texts,
                recording,
            } => self.make(from, texts, &recording),
            Job::With(work) => {
                // It may be about the last copy. That waits for another program as long as the work does: a
                // clearing would throw it away, and no undo could bring it back.
                self.save_by(NewCopy::add, true);
                let store = self.store.as_mut().ok_or_else(not_done)?;
                let call = work(store);
                if store.take_cleared() {
                    let is_there = |id| matches!(store.row(id), Ok(Some(_)));
                    self.replaces.take_if(|one| !is_there(one.id));
                    for one in self.unsaved.drain(..) {
                        if let Waiting::Arrived(arrived) = one.what {
                            arrived.delete_files();
                        }
                    }
                    if let Some(files) = &mut self.picture_files {
                        files.remove_all();
                    }
                }
                // It does not say what it did.
                self.look_for_deleted();
                self.tidy.clip_added(Instant::now());
                (self.reply)(Reply::Then(call));
                Ok(())
            }
            Job::Group(work) => {
                // A copy from before belongs to the group that was chosen then.
                self.save();
                let store = self.store.as_mut().ok_or_else(not_done)?;
                let (call, changed) = work(store, &mut self.collects);
                // A look must not plan a clean-up, which would report a change and cause the
                // next look.
                if changed {
                    self.look_for_deleted();
                    self.tidy.clip_added(Instant::now());
                }
                (self.reply)(Reply::Then(call));
                Ok(())
            }
            Job::Read(work) => {
                if self.store.is_none() {
                    (self.reply)(Reply::Problem(Cause::HistoryTrouble, not_done()));
                }
                (self.reply)(Reply::Then(work(self.store.as_ref())));
                Ok(())
            }
            Job::Leave(id, look) => {
                let mut marked = self
                    .unwanted
                    .iter()
                    .chain(&self.returned)
                    .chain(self.overwritten.iter().map(|(id, _)| id))
                    .chain(&self.stuck);
                let stays = marked.any(|one| *one == id) || self.has_a_step_waiting(id);
                let store = self.store.as_ref().filter(|_| !stays);
                (self.reply)(Reply::Then(look(store)));
                Ok(())
            }
            Job::Last(look, too_late) => {
                let until = Instant::now() + LAST_WITHIN;
                self.last.push((look, too_late, until));
                Ok(())
            }
            Job::Back(look) => {
                self.back.push((look, Instant::now() + self.pace.back));
                Ok(())
            }
            Job::Compact(then) => {
                if self.store.is_none() {
                    return Err(not_done());
                }
                // Begins with this work, also after an earlier clean-up that failed.
                self.tidy = new_tidy(&self.pace, &self.settings);
                self.look_for_deleted();
                self.told_of_damage = false;
                self.compacted = Some(then);
                Ok(())
            }
            Job::Reopen(work) => self.begin_work(work),
            Job::Vault(work) => self.begin_vault_work(work),
            Job::Quitting => {
                self.quits = true;
                Ok(())
            }
            Job::Settings(settings) => {
                if let Some(store) = &mut self.store {
                    store.set_max_clip_bytes(max_clip_bytes(&settings));
                    store.set_max_total_bytes(settings.max_history_mb.map(bytes));
                }
                self.tidy
                    .limits_changed(has_age_limit(&settings), Instant::now());
                let collects_other = self.settings.active_group != settings.active_group;
                self.settings = *settings;
                self.synced |= self.settings.sync;
                if collects_other {
                    self.find_collects();
                }
                Ok(())
            }
            Job::Scripts(scripts) => {
                self.scripts = Some(scripts);
                Ok(())
            }
            Job::Write(path, text) => {
                if let Err(e) = replace_private(&path, text.as_bytes()) {
                    log::note("window", &format!("not written: {e}"));
                }
                Ok(())
            }
            // `run` has dealt with these.
            Job::Preview { .. }
            | Job::Expire
            | Job::Purge
            | Job::OrElse(..)
            | Job::Settled(_)
            | Job::Stop => Ok(()),
        }
    }

    /// `false` when it was left for something that `waits`. It has to be made after that.
    fn preview(
        &self,
        id: ClipId,
        room: (u32, u32),
        sought: Option<&Sought>,
        waits: impl FnMut() -> bool,
    ) -> bool {
        let Some(store) = &self.store else {
            return true;
        };
        let preview = match store.formats(id) {
            Ok(formats) => Preview::of(formats, room, waits),
            Err(e) => {
                (self.reply)(Reply::Problem(Cause::HistoryTrouble, e.to_string()));
                return true;
            }
        };
        let made = preview.is_some();
        if let Some(mut preview) = preview {
            if self.settings.hide_text {
                let row = store.row(id).ok().flatten();
                preview = row.map_or_else(Preview::default, |row| preview.hidden(&row));
            } else if let Some(sought) = sought {
                sought.mark(&mut preview);
            }
            preview.ends = Ends::of(store, id);
            (self.reply)(Reply::Preview(id, preview));
        }
        made
    }

    /// Does one piece of what the list can wait for, until a job `waits`. `false` when nothing is left.
    fn catch_up(&mut self, mut waits: impl FnMut() -> bool) -> bool {
        let Some(store) = &self.store else {
            return false;
        };
        if let Some(rest) = &mut self.rest {
            let from = rest.from;
            let heads = rest.read(store, waits);
            let ticket = rest.ticket;
            if rest.is_done() {
                self.rest = None;
            }
            (self.reply)(Reply::Heads {
                ticket,
                from,
                heads,
            });
            return true;
        }
        // The newest first, since the rows of the others may have left the screen.
        let Some(next) = self.pictures.pop() else {
            return false;
        };
        let mut waited = false;
        let stop = || {
            waited = waits();
            waited || next.wanted.strong_count() == 0
        };
        let png = store.head(next.id, Kind::Image, usize::MAX);
        let png = png
            .ok()
            .flatten()
            .filter(|_| next.wanted.strong_count() > 0);
        let picture = png.and_then(|png| Picture::of(&png, next.scale, stop));
        if waited {
            self.pictures.push(next);
        } else {
            (self.reply)(Reply::Picture(next.id, picture));
        }
        true
    }

    fn say(&self, sentences: impl IntoIterator<Item = String>) {
        for sentence in sentences {
            (self.reply)(Reply::Problem(Cause::CopyLeftOut, sentence));
        }
    }

    /// Whether the copy that became this clip has a later step that is not saved yet. The scripts can
    /// still leave that one out, and what it says about sync is not known to sync before.
    fn has_a_step_waiting(&self, id: ClipId) -> bool {
        let new = self.fresh.iter().map(|one| (one.id, &one.made));
        let older = self.older.iter().map(|(id, made)| (*id, made));
        let mut steps = new.chain(older).filter(|(one, _)| *one == id);
        steps.any(|(_, step)| {
            let mut copies = self.unsaved.iter().filter_map(|one| one.what.copy());
            // `capture` gives all steps the time of the last one.
            copies.any(|copy| copy.made.at == step.at)
        })
    }

    /// A clip from another computer. It is not given to the scripts, and it does not wait behind the
    /// copies that are: the other computer can take it back, and waits for the answer.
    fn receive(&mut self, arrived: Box<Arrived>) {
        let keeps = self.at_work.as_ref().is_some_and(|w| w.keeps_copies);
        if self.store.is_none() && !keeps {
            return (self.reply)(Reply::Then(arrived.lost(NOT_OPEN)));
        }
        let before = self.unsaved.iter().map_while(|one| match &one.what {
            Waiting::Arrived(arrived) => Some(arrived.size()),
            Waiting::Copy(_) => None,
        });
        let (at, bytes) = before.fold((0, 0), |(n, sum), size| (n + 1, sum + size));
        if bytes > 0 && bytes + arrived.size() > MOST_UNSAVED {
            return (self.reply)(Reply::Then(arrived.lost(TOO_MUCH)));
        }
        let next = Unsaved {
            what: Waiting::Arrived(arrived),
            remarks: Vec::new(),
            try_until: Instant::now() + self.pace.keep_trying,
        };
        self.unsaved.insert(at, next);
        self.save();
    }

    fn capture(
        &mut self,
        clip: Capture,
        remarks: Vec<String>,
        mut treated: Treated,
        mut made: Made,
        recording: Arc<Recording>,
    ) {
        // The last clip is not the one any more that was meant.
        for (_, too_late, _) in self.last.drain(..) {
            (self.reply)(Reply::Then(too_late));
        }
        let saved = self.fresh.iter_mut().map(|one| &mut one.made);
        let there = self.older.iter_mut().map(|(_, made)| made);
        let there = there.chain(self.added_to.iter_mut().map(|(_, made, _)| made));
        let waiting = self.unsaved.iter_mut();
        let waiting = waiting.filter_map(|one| Some(&mut one.what.copy_mut()?.made));
        let earlier = saved.chain(there).chain(waiting);
        let (hash, cleaned) = (made.hash, made.cleaned);
        made.follows(earlier.filter(|one| one.hash == hash || one.cleaned == cleaned));
        let last = self.replaced.as_ref();
        let is_ours = last.is_some_and(|last| last.hash == made.hash);
        if is_ours {
            // Doing that again could go on forever.
            treated.cleaned = None;
        }
        let keeps = self.at_work.as_ref().is_some_and(|w| w.keeps_copies);
        if self.store.is_none() && !keeps {
            return (self.reply)(Reply::NoHistory);
        }
        let mut copy = NewCopy {
            is_ours: is_ours && clip.formats.len() == 1,
            hash: made.hash,
            clip,
            made,
            treated,
            recording,
            asked: None,
            title: None,
            group: None,
            failed: None,
            collects: self.collects,
        };
        let size = copy.size();
        let is_too_much = |waiting: &VecDeque<Unsaved>| {
            let copies = waiting.iter().filter_map(|one| one.what.copy());
            let bytes: usize = copies.map(NewCopy::size).sum();
            bytes > 0 && bytes + size > MOST_UNSAVED
        };
        if is_too_much(&self.unsaved) && keeps {
            self.not_kept += 1;
            return;
        }
        if is_too_much(&self.unsaved) {
            // Better that those before it are saved without the scripts than that this one is lost.
            self.save_by(NewCopy::try_add, false);
        }
        if is_too_much(&self.unsaved) {
            let problem = format!("The last copy was not saved: {TOO_MUCH}");
            return (self.reply)(Reply::NotSaved(NotSaved::Locked, problem));
        }
        let scripts = self.scripts.as_ref();
        let scripts = scripts.filter(|scripts| scripts.has_any(Use::Copy));
        // They have had our own text already. In doubt its clip is still there.
        let is_known = |store: &Store| store.has_hash(&copy.hash).unwrap_or(true);
        let is_echo = copy.is_ours && self.store.as_ref().is_none_or(is_known);
        copy.asked = scripts.filter(|_| !is_echo).map(|scripts| {
            let about = ScriptClip {
                text: copy.clip.text().map(String::from),
                app: copy.clip.source_app.clone(),
                ..ScriptClip::default()
            };
            scripts.on_copy(about, copy.made.at + SETTLED)
        });
        self.unsaved.push_back(Unsaved {
            what: Waiting::Copy(Box::new(copy)),
            remarks,
            try_until: Instant::now() + self.pace.keep_trying,
        });
        self.save();
    }

    fn look_for_last(&mut self) {
        // Without a history nobody knows when they are saved, and the look says so.
        let waits = self.store.is_some() && !self.unsaved.is_empty();
        let now = Instant::now();
        let ends = |one: &mut (Look, Call, Instant)| !waits || one.2 <= now;
        for (look, too_late, _) in self.last.extract_if(.., ends).collect::<Vec<_>>() {
            if waits {
                (self.reply)(Reply::Then(too_late));
            } else {
                // It is never refused.
                let _ = self.work(Job::Read(look));
            }
        }
    }

    fn look_for_back(&mut self) {
        let (is_away, now) = (self.at_work.is_some(), Instant::now());
        let ends = |one: &mut (Look, Instant)| !is_away || one.1 <= now;
        for (look, _) in self.back.extract_if(.., ends) {
            (self.reply)(Reply::Then(look(self.store.as_ref())));
        }
    }

    // Each text is checked here, since a thousand of them take a while.
    fn make(
        &mut self,
        from: ClipId,
        texts: Vec<String>,
        recording: &Recording,
    ) -> Result<(), String> {
        self.save_by(NewCopy::add, true);
        let store = self.store.as_mut().ok_or_else(not_done)?;
        // A mark may have taken the source out since its text was read.
        if self.unwanted.contains(&from)
            || self.returned.contains(&from)
            || store.formats(from).map_err(text)?.is_empty()
        {
            return Ok(());
        }
        // While a mark can still take the source out, it takes these with it.
        let source = self.fresh.iter().find(|one| one.id == from);
        let marked = source.map(|one| one.made.clone());
        let at = now_ms();
        let (mut why, mut failed) = (None, None);
        for (n, made) in texts.into_iter().rev().enumerate() {
            if let Err(reason) = recording.judge_text(&made) {
                why = why.or(reason);
                continue;
            }
            let added = store.add_made(&Capture {
                formats: vec![Format {
                    name: "text/plain".into(),
                    data: made.into_bytes(),
                }],
                source_app: None,
                // Apart, so that their order holds.
                at: at + n as i64,
                origin: Default::default(),
            });
            match added {
                Ok(added) => {
                    if let (Some(made), Added::New(id) | Added::Restored(id)) = (&marked, added) {
                        self.fresh.push(Fresh {
                            id,
                            was_deleted: matches!(added, Added::Restored(_)),
                            made: made.clone(),
                        });
                    }
                    self.tidy.clip_added(Instant::now());
                }
                Err(e) => failed = Some(recording.not_saved(&e.to_string())),
            }
        }
        self.say(why);
        self.say(failed);
        (self.reply)(Reply::Changed);
        Ok(())
    }

    // On a Mac the history knows an app by its identifier. If this fails, the next copy brings the
    // name again.
    fn name(&mut self, app: Option<String>, name: Option<String>) {
        if let (Some(store), Some(app), Some(name)) = (&mut self.store, app, name)
            && app != name
            // Nor would another program that locks the file let this in.
            && self
                .unsaved
                .iter()
                .all(|one| one.what.copy().is_some_and(|copy| copy.asked.is_some()))
        {
            let _ = store.set_app_name(&app, &name);
        }
    }

    fn save(&mut self) {
        self.save_by(NewCopy::try_add, true);
    }

    // Goes in order, so that the last copy ends up on top.
    fn save_by(
        &mut self,
        add: fn(&NewCopy, &mut Store) -> Result<Added, Error>,
        waits_for_scripts: bool,
    ) {
        self.try_at = None;
        self.forget_overwritten();
        self.remove_unwanted();
        self.remove_pasted();
        let Some(store) = &mut self.store else {
            return;
        };
        let mut failed = false;
        while let Some(mut next) = self.unsaved.pop_front() {
            if let Waiting::Copy(copy) = &mut next.what {
                if let Some(asked) = &copy.asked {
                    let now = Instant::now();
                    let ran = asked.answer(Duration::ZERO);
                    let is_over = !waits_for_scripts || now >= next.try_until;
                    let given_up = || is_over.then(|| asked.no_answer());
                    let Some(ran) = ran.or_else(given_up) else {
                        self.try_at = Some(now + LOOK_AGAIN);
                        self.unsaved.push_front(next);
                        break;
                    };
                    // It is the turn of the next ones only now.
                    next.try_until = now + self.pace.keep_trying;
                    for one in &mut self.unsaved {
                        one.try_until = next.try_until;
                    }
                    let (is_kept, said) = copy.hear(ran);
                    if let Some(report) = said {
                        (self.reply)(Reply::Then(told(report)));
                    }
                    if !is_kept {
                        continue;
                    }
                }
                // The program can still mark this copy as private. The clip would go then, but not its group.
                let settled = copy.made.at + SETTLED;
                if waits_for_scripts && copy.group.is_some() && Instant::now() < settled {
                    self.try_at = Some(settled);
                    self.unsaved.push_front(next);
                    break;
                }
            }
            let saved = match &mut next.what {
                Waiting::Copy(copy) => {
                    add(copy, store).map(|added| match added {
                        Added::New(id) | Added::Moved(id) | Added::Restored(id) => {
                            let is_new = matches!(added, Added::New(_));
                            if !is_new {
                                // This copy has not been pasted yet, and the clip still has its mark.
                                self.pasted.retain(|wipe| wipe.id != id);
                                // Steps that differ can have the same cleaned text, or be that text.
                                let fresh = self.fresh.iter_mut();
                                let fresh = fresh.map(|one| (one.id, &mut one.made));
                                let there = self.older.iter_mut().map(|(id, made)| (*id, made));
                                let added_to = self.added_to.iter_mut();
                                let added_to = added_to.map(|(id, made, _)| (*id, made));
                                let earlier = fresh.chain(there).chain(added_to);
                                let earlier = earlier.filter(|(of, _)| *of == id);
                                copy.made.follows(earlier.map(|(_, made)| made));
                            }
                            let is_as_copied =
                                copy.hash == copy.made.hash && copy.treated.cleaned.is_none();
                            if !is_as_copied && !is_new {
                                // It is about the text before the change. If that turns out to be private, only
                                // a clip that is new goes for good.
                                (copy.title, copy.group) = (None, None);
                            }
                            let made = &copy.made;
                            let can_be_marked = |other: &Made| {
                                made.at.saturating_duration_since(other.at) <= MARK_WAIT
                            };
                            if matches!(added, Added::Moved(_)) {
                                self.older.retain(|(_, other)| can_be_marked(other));
                                self.older.push((id, made.clone()));
                            } else {
                                self.fresh.retain(|one| can_be_marked(&one.made));
                                self.fresh.push(Fresh {
                                    id,
                                    was_deleted: matches!(added, Added::Restored(_)),
                                    made: made.clone(),
                                });
                            }
                            let was_cleaned = copy.treated.cleaned.is_some();
                            if !copy.is_echo(added) {
                                // It has replaced what one before it brought, and that can be all it has. A
                                // cleaned one replaces only the original, and any other leaves that there.
                                let is_gone = |of, cleaned| of == id && cleaned == was_cleaned;
                                self.added_to
                                    .retain(|(of, _, cleaned)| !is_gone(*of, *cleaned));
                                self.overwritten
                                    .retain(|(of, cleaned)| !is_gone(*of, *cleaned));
                            }
                            if !is_new && copy.has_more(added) {
                                self.added_to.retain(|(_, other, _)| can_be_marked(other));
                                self.added_to.push((id, made.clone(), was_cleaned));
                            }
                            if copy.treated.everywhere
                                && let Some(cleaned) = &copy.treated.cleaned
                            {
                                self.replaces = Some(Replaces {
                                    id,
                                    formats: copy.clip.cleaned(cleaned).formats,
                                    made: made.clone(),
                                });
                            }
                            if let Err(e) = place(store, id, copy, &mut self.collects) {
                                let why = format!(
                                    "The last copy was saved, but not put into its group: {e}"
                                );
                                (self.reply)(Reply::Problem(Cause::HistoryTrouble, why));
                            }
                            for remark in next.remarks.iter().chain(&copy.treated.uncleaned) {
                                let remark = remark.clone();
                                (self.reply)(Reply::Problem(Cause::CopyLeftOut, remark));
                            }
                            if self.settings.sync && !copy.is_echo(added) {
                                let (failed, uncleaned) =
                                    (copy.failed.take(), copy.treated.uncleaned.take());
                                let copied = sync_run::copied(id, &copy.made.by, failed, uncleaned);
                                (self.reply)(Reply::Then(copied));
                            }
                            Reply::Saved
                        }
                        Added::TooLarge => Reply::Problem(
                            Cause::CopyNotSaved,
                            format!(
                                "The last copy was larger than {} MB, so it was not saved.",
                                max_clip_mb(&self.settings)
                            ),
                        ),
                    })
                }
                // shortcut: unlike `try_add` this waits two seconds each time while another program
                // writes, and other work waits with it. Give the store a form that does not wait if
                // that is ever felt.
                Waiting::Arrived(arrived) => arrived.settle(store).map(Reply::Then),
            };
            if saved.as_ref().is_err_and(Error::may_pass) && Instant::now() < next.try_until {
                self.try_at = Some(Instant::now() + TRY_AGAIN);
                self.unsaved.push_front(next);
                break;
            }
            match &next.what {
                // What was taken back is not to stay in the file either.
                Waiting::Arrived(arrived) if arrived.takes_back() => {
                    self.tidy.purge_now(Instant::now());
                }
                // So many do not wait for a quiet moment, or they fill the drive before it comes.
                Waiting::Arrived(arrived) => {
                    self.received.0 += 1;
                    self.received.1 += arrived.size() as u64;
                    let (clips, bytes) = self.received;
                    if limits(&self.settings).is_too_much_received(clips, bytes) {
                        self.tidy.expire_now(Instant::now());
                    } else {
                        self.tidy.clip_added(Instant::now());
                    }
                }
                Waiting::Copy(..) => self.tidy.clip_added(Instant::now()),
            }
            (self.reply)(match saved {
                Ok(reply) => reply,
                Err(e) => {
                    failed = true;
                    next.what.lost(NotSaved::from(&e), &e.to_string())
                }
            });
        }
        if failed {
            self.look_for_damage();
        }
    }

    // They can be passwords, so it goes on for as long as another program locks the history. Gives
    // back why it has to try again.
    fn remove_unwanted(&mut self) -> Option<Error> {
        if self.unwanted.is_empty() && self.returned.is_empty() {
            return None;
        }
        let store = self.store.as_mut()?;
        let removed = store.try_delete_now(&self.unwanted);
        let removed = removed.and_then(|_| store.try_delete(&self.returned));
        if removed.as_ref().is_err_and(Error::may_pass) {
            self.try_at = Some(Instant::now() + TRY_AGAIN);
            return removed.err();
        }
        if removed.is_err() {
            let left: Vec<ClipId> = [&self.unwanted[..], &self.returned].concat();
            // For a history that gets the clips of this one after the next start.
            let _ = store.note_private(&left);
            self.stuck.extend(left);
        }
        if !mem::take(&mut self.unwanted).is_empty() {
            self.tidy.clips_removed(Instant::now());
        }
        if !mem::take(&mut self.returned).is_empty() {
            self.tidy.clips_deleted(Instant::now());
        }
        (self.reply)(match removed {
            Ok(_) => Reply::Changed,
            Err(e) => still_there(&e),
        });
        None
    }

    /// The same for what is left of private copies in clips that stay.
    fn forget_overwritten(&mut self) -> Option<Error> {
        let store = self
            .store
            .as_mut()
            .filter(|_| !self.overwritten.is_empty())?;
        let forgotten = store.at_once(|store| store.forget_copy(&self.overwritten));
        if forgotten.as_ref().is_err_and(Error::may_pass) {
            self.try_at = Some(Instant::now() + TRY_AGAIN);
            return forgotten.err();
        }
        let clips = mem::take(&mut self.overwritten);
        (self.reply)(match forgotten {
            Ok(()) => {
                self.tidy.clips_removed(Instant::now());
                Reply::Changed
            }
            Err(e) => {
                let left: Vec<ClipId> = clips.into_iter().map(|(id, _)| id).collect();
                // As in `remove_unwanted`.
                let _ = store.note_private(&left);
                self.stuck.extend(left);
                still_there(&e)
            }
        });
        None
    }

    /// The same for the clips that go after one paste.
    fn remove_pasted(&mut self) -> Option<Error> {
        let store = self.store.as_mut().filter(|_| !self.pasted.is_empty())?;
        let ids = still_as_pasted(store, &self.pasted);
        let removed = ids.and_then(|ids| store.try_delete_now(&ids));
        if removed.as_ref().is_err_and(Error::may_pass) {
            self.try_at = Some(Instant::now() + TRY_AGAIN);
            return removed.err();
        }
        self.pasted.clear();
        match removed {
            Ok(0) => {}
            Ok(_) => {
                self.tidy.clips_removed(Instant::now());
                (self.reply)(Reply::Changed);
            }
            Err(e) => (self.reply)(not_wiped(&e)),
        }
        None
    }

    /// Hands the cleaned text of the last copy over once it is time for it, and says whether it was.
    fn replace_copy(&mut self) -> bool {
        let is_due = |one: &mut Replaces| one.made.at.elapsed() >= REPLACE_AFTER;
        let Some(next) = self.replaces.take_if(is_due) else {
            return false;
        };
        let last = self.replaced.as_ref();
        let last = last.filter(|last| next.made.at.saturating_duration_since(last.at) <= IN_A_ROW);
        let in_a_row = last.map_or(1, |last| last.in_a_row + 1);
        // The person can have turned it off since.
        if self.settings.clean_clipboard && in_a_row <= MOST_IN_A_ROW {
            let mut formats = next.formats;
            self.replaced = Some(Replaced {
                hash: hash_of(&mut formats),
                at: Instant::now(),
                in_a_row,
            });
            let number = next.made.number;
            (self.reply)(Reply::Then(Box::new(move |view| {
                view.clipboard.replace(number, formats);
            })));
        }
        true
    }

    fn look_for_stuck(&mut self) {
        let Some(store) = &self.store else { return };
        if self.stuck.is_empty() {
            return;
        }
        self.stuck.retain(|id| store.holds(*id).unwrap_or(true));
        if self.stuck.is_empty() {
            (self.reply)(Reply::PrivateRemoved);
        }
    }

    // Nobody can be told any more.
    fn save_the_rest(&mut self) {
        // The next start brings nothing back.
        self.unwanted.append(&mut self.returned);
        let left = "a private copy was not removed before the end";
        if let Some(store) = &mut self.store {
            let mut remove = || {
                let mut ids = still_as_pasted(store, &self.pasted)?;
                ids.extend(&self.unwanted);
                store.delete_now(&ids)
            };
            let mut removed = remove();
            // For a password it is worth to wait longer than for a copy.
            if removed.as_ref().is_err_and(Error::may_pass) {
                removed = remove();
            }
            if let Err(e) = removed {
                let _ = store.note_private(&self.unwanted);
                log::note("history", &format!("{left}: {e}"));
            }
            if !self.overwritten.is_empty() {
                let mut forgotten = store.forget_copy(&self.overwritten);
                if forgotten.as_ref().is_err_and(Error::may_pass) {
                    forgotten = store.forget_copy(&self.overwritten);
                }
                if let Err(e) = forgotten {
                    let ids: Vec<ClipId> = self.overwritten.iter().map(|(id, _)| *id).collect();
                    let _ = store.note_private(&ids);
                    log::note("history", &format!("{left}: {e}"));
                }
            }
        } else if !(self.unwanted.is_empty()
            && self.overwritten.is_empty()
            && self.pasted.is_empty())
        {
            log::note("history", &format!("{left}: {NOT_OPEN}"));
        }
        let until = Instant::now() + SCRIPTS_WITHIN;
        for mut next in mem::take(&mut self.unsaved) {
            if let Waiting::Copy(copy) = &mut next.what {
                let left = until.saturating_duration_since(Instant::now());
                let ran = copy.asked.as_ref().map(|asked| asked.answer(left));
                if let Some(None) = ran {
                    let early = "Hoardling ended before the scripts had answered, so a copy was saved as it was";
                    log::note("scripts", early);
                }
                if let Some(ran) = ran.flatten()
                    && !copy.hear(ran).0
                {
                    continue;
                }
            }
            let saved = match &mut self.store {
                Some(store) => match next.what {
                    Waiting::Copy(copy) => copy
                        .add(store)
                        .and_then(|added| match added {
                            Added::New(id) | Added::Moved(id) | Added::Restored(id) => {
                                place(store, id, &copy, &mut self.collects)
                            }
                            Added::TooLarge => Ok(()),
                        })
                        .map_err(text),
                    Waiting::Arrived(arrived) => arrived.settle(store).map(drop).map_err(text),
                },
                None => Err(NOT_OPEN.into()),
            };
            if let Err(e) = saved {
                let left = "the last copies were not saved before the end";
                return log::note("history", &format!("{left}: {e}"));
            }
        }
    }

    /// The clips are out of the history after the first step. Whatever text of them there is no time
    /// for goes from the file after the next start.
    fn clear_the_history(&mut self) {
        let Some(store) = &mut self.store else { return };
        let until = Instant::now() + CLEAR_WITHIN;
        if let Some(files) = &mut self.picture_files {
            files.remove_all();
        }
        match store.clear_for_good() {
            Ok(_) => {}
            Err(e @ Error::Io(_)) => {
                let left =
                    "the history was cleared at the end, but not its copy from before an update";
                log::note("history", &format!("{left}: {e}"));
            }
            Err(e) => {
                let left = "the history was not cleared at the end";
                return log::note("history", &format!("{left}: {e}"));
            }
        }
        let mut is_purged = false;
        while Instant::now() < until {
            let has_more = if is_purged {
                let step = store.compact(PAGES_AT_ONCE);
                step.map(|step| matches!(step, CleanUp::More | CleanUp::Locked))
            } else {
                store.purge_deleted(now_ms())
            };
            match has_more {
                Ok(true) => thread::sleep(STEP_PAUSE),
                Ok(false) if !is_purged => is_purged = true,
                Ok(false) | Err(_) => break,
            }
        }
    }

    fn read(&self, id: ClipId) -> Result<Stored, String> {
        let store = self.store.as_ref().ok_or(NOT_OPEN)?;
        let details = store.details(id).map_err(text)?;
        let mut formats = store.formats(id).map_err(text)?;
        let goes = details.as_ref().is_some_and(|clip| clip.wipe_after_paste);
        Ok(Stored {
            wipe: goes.then(|| Wipe {
                id,
                hash: hash_of(&mut formats),
            }),
            formats,
            template: details.is_some_and(|details| details.template),
            about: self.about(store, id).map_err(text)?,
        })
    }

    /// For the scripts, without the text.
    fn about(&self, store: &Store, id: ClipId) -> Result<ScriptClip, Error> {
        if !self.settings.scripts {
            return Ok(ScriptClip::default());
        }
        let Some(row) = store.row(id)? else {
            return Ok(ScriptClip::default());
        };
        let group = match row.group {
            Some(id) => store.groups()?.into_iter().find(|group| group.id == id),
            None => None,
        };
        Ok(ScriptClip {
            text: None,
            app: row.source_app,
            title: row.title,
            group: group.map(|group| group.name),
        })
    }

    fn move_up(&mut self, ids: &[ClipId]) -> Result<(), String> {
        let Some(store) = self.store.as_mut().filter(|_| self.settings.paste_moves_up) else {
            return Ok(());
        };
        for id in ids {
            store.touch(*id, now_ms()).map_err(text)?;
        }
        (self.reply)(Reply::Changed);
        Ok(())
    }

    // Asked anew before every wait, since any job can have given a clip a time, or taken it away.
    fn look_for_own_times(&mut self) {
        let Some(store) = &self.store else { return };
        let at = store.next_expiry().unwrap_or_default();
        let tried = at.is_some_and(|at| at <= self.expired_until);
        let next = at.map(|at| {
            let left = at.saturating_sub(now_ms()).max(0);
            Instant::now() + Duration::from_millis(left as u64)
        });
        self.tidy.expires_next(next, tried);
    }

    fn look_for_deleted(&mut self) {
        let waiting = self.store.as_ref().map(Store::deleted_waiting);
        if waiting.is_some_and(|clips| clips.is_ok_and(|n| n > 0)) {
            self.tidy.clips_deleted(Instant::now());
        }
    }

    // One short step. The jobs that came in the meantime go before the next one.
    fn tidy_up(&mut self) {
        let Some(store) = &mut self.store else {
            return;
        };
        let Some(chore) = self.tidy.start_step(Instant::now()) else {
            return;
        };
        let more = |left| if left { CleanUp::More } else { CleanUp::Done };
        let step = match chore {
            Chore::Purge => store.purge_deleted(now_ms()).map(more),
            Chore::Expire => {
                self.received = (0, 0);
                self.expired_until = now_ms();
                store
                    .expire(&limits(&self.settings), self.expired_until)
                    .map(more)
            }
            Chore::Compact => store.compact(PAGES_AT_ONCE),
        };
        match step {
            Ok(step) => {
                self.tidy.step_done(step, Instant::now());
                if chore == Chore::Purge
                    && step == CleanUp::Done
                    && store.deleted_waiting().is_ok_and(|left| left > 0)
                {
                    self.tidy.purge_again(Instant::now());
                }
                // It does not say whether it removed any.
                if chore == Chore::Expire && step == CleanUp::Done {
                    (self.reply)(Reply::Changed);
                }
                if step == CleanUp::Damaged {
                    self.compacted = None;
                }
                if chore == Chore::Compact
                    && step == CleanUp::Done
                    && let Some(look) = self.compacted.take()
                {
                    (self.reply)(Reply::Then(look(Some(store))));
                }
                if step == CleanUp::Damaged && !self.told_of_damage {
                    self.told_of_damage = true;
                    let problem = "The file of the history is damaged, so deleted text can stay in it and searches can miss clips.";
                    (self.reply)(Reply::Problem(Cause::HistoryDamaged, problem.into()));
                    self.look_for_damage();
                }
            }
            Err(e) if e.may_pass() => self.tidy.try_later(Instant::now()),
            Err(e) => {
                self.tidy.give_up();
                self.compacted = None;
                let problem = format!("The history could not be cleaned up: {e}");
                (self.reply)(Reply::Problem(Cause::HistoryTrouble, problem));
            }
        }
    }
}

/// With the title that a script gave it, and into the group that a rule or a script names, which is made
/// if it is missing. The rule counts first. A clip that has a title or a group already keeps it, since a
/// person can have chosen it. Without such a group it goes the way of all new clips.
fn place(
    store: &mut Store,
    id: ClipId,
    copy: &NewCopy,
    collects: &mut Option<GroupId>,
) -> Result<(), Error> {
    let of_script = copy.group.as_slice();
    let group = copy.treated.group.as_deref().unwrap_or(of_script);
    if copy.title.is_none() && group.is_empty() {
        return collect(store, id, copy.collects, collects);
    }
    let Some(row) = store.row(id)? else {
        return Ok(());
    };
    if row.title.is_none() && copy.title.is_some() {
        store.set_title(id, copy.title.as_deref())?;
    }
    if group.is_empty() {
        return collect(store, id, copy.collects, collects);
    }
    if row.group.is_some() {
        return Ok(());
    }
    let group = store.group_at(group)?;
    store.set_group(&[id], group)
}

// Into the group for new clips, also a clip that was there and came to the top again. A group
// that another process removed stops the collecting, and the view tells of it.
fn collect(
    store: &mut Store,
    id: ClipId,
    into: Option<GroupId>,
    collects: &mut Option<GroupId>,
) -> Result<(), Error> {
    let Some(into) = into else { return Ok(()) };
    match store.set_group(&[id], Some(into)) {
        Err(Error::Missing) => {
            collects.take_if(|group| *group == into);
            Ok(())
        }
        other => other,
    }
}

/// What the clean-up goes by, and so what a count of the clips that would go has to go by.
pub(crate) fn limits(settings: &Settings) -> Limits {
    let kinds = &settings.kind_limits;
    let ages = [
        (Kind::Image, kinds.image),
        (Kind::Files, kinds.files),
        (Kind::Other, kinds.other),
    ];
    Limits {
        max_clips: settings.max_clips,
        max_age_days: settings.max_age_days,
        max_total_bytes: settings.max_history_mb.map(bytes),
        kind_age_days: ages
            .into_iter()
            .filter_map(|(kind, days)| Some((kind, days?)))
            .collect(),
    }
}

fn has_age_limit(settings: &Settings) -> bool {
    let limits = limits(settings);
    limits.max_age_days.is_some() || !limits.kind_age_days.is_empty()
}

/// The next clean-up would delete one that is larger than the whole history may be.
fn max_clip_mb(settings: &Settings) -> u32 {
    let history = settings.max_history_mb.unwrap_or(u32::MAX);
    settings.max_clip_mb.min(history)
}

pub(crate) fn max_clip_bytes(settings: &Settings) -> u64 {
    bytes(max_clip_mb(settings))
}

fn bytes(mb: u32) -> u64 {
    u64::from(mb) << 20
}

fn text(e: Error) -> String {
    e.to_string()
}

fn not_filled(e: Error) -> Refused {
    match e {
        Error::TooLarge => Refused::TooLarge,
        e => {
            log::note("history", &format!("a copy buffer: {e}"));
            Refused::Failed
        }
    }
}

fn still_there(e: &Error) -> Reply {
    let why = format!(
        "A copy that was marked as private could not be removed, so it is still in the history: {e}"
    );
    Reply::Problem(Cause::PrivateNotRemoved, why)
}

fn not_wiped(e: &Error) -> Reply {
    let why = e.to_string();
    Reply::Then(Box::new(move |view| {
        let said = view.lang().say("privacy.not-wiped", &[("why", &why)]);
        view.tell(Cause::HistoryTrouble, &said);
    }))
}

/// Where the search found something would tell of the text too.
fn hide(listing: &mut Listing) {
    for row in &mut listing.rows {
        row.preview = hidden_line(row);
    }
    listing.heads.clear();
    listing.sought = None;
}

/// Without those that the person has changed, deleted or taken the mark from since.
fn still_as_pasted(store: &Store, pasted: &[Wipe]) -> Result<Vec<ClipId>, Error> {
    let mut ids = Vec::new();
    for Wipe { id, hash } in pasted {
        let goes = store
            .details(*id)?
            .is_some_and(|clip| clip.wipe_after_paste);
        if goes && hash_of(&mut store.formats(*id)?) == *hash {
            ids.push(*id);
        }
    }
    Ok(ids)
}

/// The hash that a copy of them has. They are the same afterwards.
fn hash_of(formats: &mut Vec<Format>) -> [u8; 32] {
    let clip = Capture {
        formats: mem::take(formats),
        source_app: None,
        at: 0,
        origin: Origin::default(),
    };
    let hash = clip.hash();
    *formats = clip.formats;
    hash
}

pub(crate) fn not_done() -> String {
    format!("This was not done, because {NOT_OPEN}")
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

fn is_picture(job: &Job) -> bool {
    matches!(job, Job::Picture { .. })
}

/// Whether something is lost if the job is never done.
fn is_missed(job: &Job) -> bool {
    match job {
        Job::OrElse(job, _) | Job::Settled(job) => is_missed(job),
        job => matches!(
            job,
            Job::Capture(..)
                | Job::Received(_)
                | Job::Used(_)
                | Job::Pasted(_)
                | Job::Delete(_)
                | Job::Make { .. }
                | Job::With(_)
                | Job::Group(_)
                | Job::Reopen(_)
                | Job::Vault(_)
        ),
    }
}

/// Whether another history can follow.
pub(crate) fn reopens(job: &Job) -> bool {
    match job {
        Job::OrElse(job, _) | Job::Settled(job) => reopens(job),
        job => matches!(job, Job::Reopen(_) | Job::Vault(_)),
    }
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
    use crate::desk::alone;
    use crate::lang::Lang;
    use crate::script_thread::tests::with_scripts;
    use crate::settings::PatternRule;
    use crate::view::View;
    use hoardling_core::{Origin, Source};
    use hoardling_sys::TooLarge;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;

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

    #[test]
    fn a_lock_leaves_of_the_last_copies_only_what_a_mark_needs() {
        let mut loaded = Settings::load(Path::new("no such folder"));
        loaded.settings.clean_line_ends = true;
        loaded.settings.clean_clipboard = true;
        let recording = Arc::new(Recording::new(&loaded, Arc::new(Lang::new("en", &[]))));
        let store = Store::in_memory().unwrap();
        let mut worker = worker(store.into(), &loaded.settings, Pace::default(), |_| {});
        let store = worker.vault.store.take().unwrap();
        worker.go_on_with(store);
        // The second one adds what it was to the clip of the first.
        for text in ["a ", "a  "] {
            let Job::Capture(mut copied, ..) = copy(text) else {
                unreachable!()
            };
            copied.source.program = Some("Mail".into());
            copied.source.window_title = Seen::Text("a letter".into());
            copied.source.page_address = Seen::Text("https://example.com".into());
            let at = Instant::now() - REPLACE_AFTER;
            worker.replace_copy();
            worker
                .work(Job::Capture(copied, recording.clone(), at))
                .unwrap();
        }
        assert!(worker.replaces.is_some() && worker.replaced.is_some());

        let lock = |_| (Vault::default(), Box::new(|_: &Rc<View>| {}) as Call);
        worker.begin_vault_work(Box::new(lock)).unwrap();
        worker.end_work();
        assert!(worker.replaces.is_none() && worker.replaced.is_none());
        let fresh = worker.fresh.iter().map(|one| &one.made);
        let there = worker.older.iter().map(|(_, made)| made);
        let there = there.chain(worker.added_to.iter().map(|(_, made, _)| made));
        let made: Vec<_> = fresh.chain(there).collect();
        assert_eq!(made.len(), 3);
        let mail = Source {
            program: Some("Mail".into()),
            ..Source::default()
        };
        assert!(made.iter().all(|made| made.by == [mail.clone()]));
        let hashes = made.iter().flat_map(|made| [made.hash, made.cleaned]);
        assert!(hashes.eq([[0; 32]; 6]));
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
            Ok(Reply::NotSaved(kind, why)) => {
                assert_eq!(kind, NotSaved::Locked);
                assert!(why.starts_with("The last copy was not saved: "), "{why}");
            }
            _ => panic!("nothing was said"),
        }
        assert!(start.elapsed() >= keep_trying);
    }

    /// A history with scripts, which are at work on something else until `free` is dropped.
    struct Scripted {
        dir: tempfile::TempDir,
        scripts: Arc<ScriptThread>,
        free: Option<Sender<()>>,
        jobs: Sender<Job>,
        replies: Receiver<Reply>,
    }

    impl Scripted {
        fn new(script: &str, pace: Pace) -> Scripted {
            let settings = Settings {
                scripts: true,
                ..Settings::default()
            };
            Scripted::with(script, pace, settings)
        }

        fn with(script: &str, pace: Pace, settings: Settings) -> Scripted {
            let dir = tempfile::tempdir().unwrap();
            let files = [("a.rhai", script)];
            let scripts = Arc::new(with_scripts(dir.path(), &files, &settings));
            let store = Store::open(&dir.path().join("clips.db")).unwrap().store;
            let (send, replies) = mpsc::channel();
            let reply = move |reply| {
                let _ = send.send(reply);
            };
            let jobs = spawn_with(store, &settings, pace, reply).unwrap();
            jobs.send(Job::Scripts(scripts.clone())).unwrap();
            let mut history = Scripted {
                dir,
                scripts,
                free: None,
                jobs,
                replies,
            };
            history.hold();
            history
        }

        fn hold(&mut self) {
            let (free, held) = mpsc::channel::<()>();
            let wait = move |_: &mut crate::scripts::Scripts| {
                let _ = held.recv();
            };
            self.scripts.give(wait).unwrap();
            self.free = Some(free);
        }

        /// Every job until now. A copy among them can still wait for the script.
        fn has_seen_all(&self) {
            let (to, reached) = mpsc::channel();
            let here = Job::Read(Box::new(move |_| {
                to.send(()).unwrap();
                Box::new(|_| {})
            }));
            self.jobs.send(here).unwrap();
            reached.recv_timeout(Duration::from_secs(20)).unwrap();
        }

        /// What the history has once everything before is settled, the newest first.
        fn rows(&self) -> Vec<hoardling_core::Row> {
            let (to, rows) = mpsc::channel();
            let look = Job::Read(Box::new(move |store| {
                to.send(store.unwrap().recent(100, None).unwrap()).unwrap();
                Box::new(|_| {})
            }));
            self.jobs.send(Job::Settled(Box::new(look))).unwrap();
            rows.recv_timeout(Duration::from_secs(20)).unwrap()
        }

        /// Another look at the same file.
        fn store(&self) -> Store {
            let path = self.dir.path().join("clips.db");
            Store::open(&path).unwrap().store
        }

        fn texts(&self) -> Vec<String> {
            self.rows().into_iter().map(|row| row.preview).collect()
        }

        fn messages(&self) -> Vec<String> {
            let said = self.scripts.messages().into_iter();
            said.map(|(_, report)| report.sentence(&Lang::new("en", &[])))
                .collect()
        }
    }

    #[test]
    fn copies_keep_their_order_while_a_program_runs() {
        let script = "// use: copy\nif clip.text == \"two\" { clip.text += \"!\"; }";
        let mut history = Scripted::new(script, Pace::default());
        for text in ["one", "two", "three"] {
            history.jobs.send(copy(text)).unwrap();
        }
        let nothing = history.replies.recv_timeout(10 * LOOK_AGAIN);
        assert!(nothing.is_err(), "a copy did not wait");
        history.free = None;
        assert_eq!(history.texts(), ["three", "two!", "one"]);
    }

    #[test]
    fn failed_script_leaves_the_clip_unchanged() {
        let script = "// use: copy\nclip.text = \"changed\";\nthrow clip.app;";
        let mut history = Scripted::new(script, Pace::default());
        history.free = None;
        let Job::Capture(mut copied, recording, at) = copy("hunter2") else {
            panic!("no copy");
        };
        let html = Format {
            name: "text/html".into(),
            data: "<b>hunter2</b>".into(),
        };
        copied.capture.formats.push(html);
        let formats = copied.capture.formats.clone();
        history
            .jobs
            .send(Job::Capture(copied, recording, at))
            .unwrap();
        let next = || history.replies.recv_timeout(Duration::from_secs(20));
        assert!(matches!(next(), Ok(Reply::Then(_))));
        assert!(matches!(next(), Ok(Reply::Saved)));
        let id = history.rows()[0].id;
        assert_eq!(history.store().formats(id).unwrap(), formats);
        let said = history.messages();
        assert!(said[0].contains("“a” failed at line 3"), "{said:?}");
        assert!(!said[0].contains("hunter2"), "{said:?}");
    }

    #[test]
    fn a_script_drops_changes_or_files_a_copy() {
        let script = "// use: copy\nif clip.text == \"file\" {
            clip.group = \"links\"; clip.title = \"a title\";
        }
        switch clip.text {
            \"drop\" => skip(),
            \"empty\" => clip.text = \"\",
            \"change\" => clip.text = \"changed\",
        }";
        let mut history = Scripted::new(script, Pace::default());
        history.free = None;
        for text in ["drop", "empty", "file", "change", "changed", "change"] {
            history.jobs.send(copy(text)).unwrap();
        }
        // What is the same after a change is one clip.
        let rows = history.rows();
        assert_eq!(rows.len(), 2);
        assert_eq!((&*rows[1].preview, &*rows[0].preview), ("file", "changed"));
        let said = history.messages();
        assert_eq!(said.len(), 1);
        assert!(said[0].contains("took all the text out"), "{said:?}");
        assert_eq!(rows[1].title.as_deref(), Some("a title"));
        let id = rows[1].id;
        let (to, group) = mpsc::channel();
        let work = Job::With(Box::new(move |store| {
            let groups = store.groups().unwrap();
            to.send(groups[0].name.clone()).unwrap();
            store.set_title(id, Some("mine")).unwrap();
            store.set_group(&[id], None).unwrap();
            Box::new(|_| {})
        }));
        history.jobs.send(work).unwrap();
        assert_eq!(group.recv().unwrap(), "links");
        // The title of the person stays when it is copied again.
        history.jobs.send(copy("file")).unwrap();
        let rows = history.rows();
        assert_eq!((rows[0].id, rows[0].title.as_deref()), (id, Some("mine")));
        assert!(rows[0].group.is_some());
        assert_eq!(history.messages(), said);
    }

    #[test]
    fn a_picture_stays_when_a_script_adds_to_the_text() {
        let script = "// use: copy\nclip.text += \"!\"; clip.title = \"seen\";";
        let mut history = Scripted::new(script, Pace::default());
        history.free = None;
        let Job::Capture(mut copied, recording, at) = copy("") else {
            panic!("no copy");
        };
        copied.capture.formats = vec![Format {
            name: "image/png".into(),
            data: b"a picture".to_vec(),
        }];
        let formats = copied.capture.formats.clone();
        let job = Job::Capture(copied, recording, at);
        history.jobs.send(job).unwrap();
        let row = history.rows().remove(0);
        assert_eq!(row.title.as_deref(), Some("seen"));
        assert_eq!(history.store().formats(row.id).unwrap(), formats);
    }

    #[test]
    fn a_copy_goes_into_the_group_that_was_chosen_when_it_was_made() {
        // A title does not keep it out of the group.
        let mut history = Scripted::new("// use: copy\nclip.title = \"a title\";", Pace::default());
        for name in ["first", "second"] {
            let choose = Job::Group(Box::new(move |store, collects| {
                *collects = store.group_at(&[name.to_string()]).unwrap();
                (Box::new(|_| {}), true)
            }));
            history.jobs.send(choose).unwrap();
            history.jobs.send(copy(&format!("the {name}"))).unwrap();
        }
        history.has_seen_all();
        history.free = None;
        let groups = history.store().groups().unwrap();
        for row in history.rows() {
            let group = groups.iter().find(|one| Some(one.id) == row.group).unwrap();
            assert_eq!(row.preview, format!("the {}", group.name));
            assert_eq!(row.title.as_deref(), Some("a title"));
        }
    }

    #[test]
    fn a_clip_that_was_there_shows_nothing_of_a_copy_that_a_script_made_into_it() {
        let script = "// use: copy\nif clip.text == \"hunter2\" {
            clip.title = clip.text; clip.group = clip.text; clip.text = \"***\";
        }";
        let mut history = Scripted::new(script, Pace::default());
        history.free = None;
        let Job::Capture(there, recording, at) = copy("***") else {
            panic!("no copy");
        };
        // Right before the other one it could be a step of the same copy.
        let long_ago = Job::Capture(there, recording, at - 2 * MARK_WAIT);
        history.jobs.send(long_ago).unwrap();
        let Job::Capture(mut copied, recording, at) = copy("hunter2") else {
            panic!("no copy");
        };
        copied.number = 5;
        let private = Job::Capture(copied, recording, at);
        history.jobs.send(private).unwrap();
        for _ in 0..2 {
            assert!(matches!(next_of(&history.replies), Reply::Saved));
        }
        let mark = Job::MarkedPrivate(Box::default(), Instant::now(), Some(5));
        history.jobs.send(mark).unwrap();
        let row = history.rows().remove(0);
        assert_eq!((row.title, row.group), (None, None));
    }

    #[test]
    fn nothing_of_a_copy_that_turns_out_to_be_private_stays_as_a_group() {
        let mut history = Scripted::new("// use: copy\nclip.group = clip.text;", Pace::default());
        history.free = None;
        let Job::Capture(mut copied, recording, at) = copy("hunter2") else {
            panic!("no copy");
        };
        copied.number = 5;
        let private = Job::Capture(copied, recording, at);
        history.jobs.send(private).unwrap();
        // The script has answered, and the program marks its copy half a second later.
        thread::sleep(MARK_WAIT);
        let mark = Job::MarkedPrivate(Box::default(), Instant::now(), Some(5));
        history.jobs.send(mark).unwrap();
        assert!(history.rows().is_empty());
        let groups = history.store().groups().unwrap();
        let names: Vec<_> = groups.iter().map(|group| &*group.name).collect();
        assert_eq!(names, [""; 0]);
    }

    #[test]
    fn the_last_clip_is_a_copy_that_a_script_still_has() {
        let script = "// use: copy\nif clip.text == \"drop\" { skip(); }";
        let mut history = Scripted::new(script, Pace::default());
        let (to, found) = mpsc::channel();
        let ask = |history: &Scripted| {
            let to = to.clone();
            let look = move |store: Option<&Store>| -> Call {
                let row = store.unwrap().recent(1, None).unwrap().pop();
                to.send(row.unwrap().preview).unwrap();
                Box::new(|_| {})
            };
            let last = Job::Last(Box::new(look), Box::new(|_| {}));
            history.jobs.send(last).unwrap();
        };
        let next = || found.recv_timeout(Duration::from_secs(20)).unwrap();
        let answered =
            |history: &Scripted| while !matches!(next_of(&history.replies), Reply::Then(_)) {};

        history.jobs.send(copy("one")).unwrap();
        ask(&history);
        assert!(found.recv_timeout(5 * LOOK_AGAIN).is_err());
        history.free = None;
        assert_eq!(next(), "one");
        answered(&history);

        // The command is not done after two seconds, and not for something that was copied later.
        for (text, later) in [("two", None), ("three", Some("four"))] {
            history.hold();
            let start = Instant::now();
            history.jobs.send(copy(text)).unwrap();
            ask(&history);
            if let Some(later) = later {
                history.jobs.send(copy(later)).unwrap();
            }
            answered(&history);
            assert_eq!(start.elapsed() >= LAST_WITHIN, later.is_none());
            history.free = None;
        }
        assert_eq!(history.texts(), ["four", "three", "two", "one"]);
        assert!(found.try_recv().is_err());

        // One that a script drops is no clip.
        history.jobs.send(copy("drop")).unwrap();
        ask(&history);
        assert_eq!(next(), "four");
    }

    #[test]
    fn a_paste_script_can_know_the_title_the_group_and_the_app_of_a_clip() {
        let mut history = Scripted::new("// use: paste\n", Pace::default());
        history.free = None;
        let Job::Capture(mut copied, recording, at) = copy("one") else {
            panic!("no copy");
        };
        copied.capture.source_app = Some("mail.exe".into());
        let job = Job::Capture(copied, recording, at);
        history.jobs.send(job).unwrap();
        let id = history.rows()[0].id;
        let name = Job::With(Box::new(move |store| {
            store.set_title(id, Some("a title")).unwrap();
            let group = store.group_at(&["work".into()]).unwrap();
            store.set_group(&[id], group).unwrap();
            Box::new(|_| {})
        }));
        history.jobs.send(name).unwrap();
        let about = |settings: Settings| {
            let settings = Job::Settings(Box::new(settings));
            history.jobs.send(settings).unwrap();
            let (to, stored) = mpsc::channel();
            history.jobs.send(Job::Fetch { id, to }).unwrap();
            let stored = stored.recv_timeout(Duration::from_secs(20)).unwrap();
            stored.unwrap().about
        };
        let on = Settings {
            scripts: true,
            ..Settings::default()
        };
        let known = ScriptClip {
            text: None,
            app: Some("mail.exe".into()),
            title: Some("a title".into()),
            group: Some("work".into()),
        };
        assert_eq!(about(on), known);
        assert_eq!(about(Settings::default()), ScriptClip::default());
    }

    #[test]
    fn a_copy_that_is_left_out_or_private_never_reaches_a_script() {
        let script = "// use: copy\nif clip.text != \"one\" { throw \"seen\"; }";
        let mut history = Scripted::new(script, Pace::default());
        let mut loaded = Settings::load(Path::new("no such folder"));
        loaded.settings.skip_patterns = vec![PatternRule {
            pattern: "secret".into(),
            app: None,
        }];
        let rules = Recording::new(&loaded, Arc::new(Lang::new("en", &[])));
        let Job::Capture(copied, _, at) = copy("a secret") else {
            panic!("no copy");
        };
        let left_out = Job::Capture(copied, Arc::new(rules), at);
        history.jobs.send(left_out).unwrap();
        // It waits for the scripts when its program marks it.
        history.jobs.send(copy("private")).unwrap();
        let mark = Job::MarkedPrivate(Box::default(), Instant::now(), Some(0));
        history.jobs.send(mark).unwrap();
        history.jobs.send(copy("one")).unwrap();
        history.has_seen_all();
        history.free = None;
        assert_eq!(history.texts(), ["one"]);
        assert!(history.messages().is_empty());
    }

    #[test]
    fn a_copy_is_saved_as_it_was_when_the_scripts_do_not_answer() {
        let script = "// use: copy\nclip.text = \"changed\";";
        let pace = Pace {
            keep_trying: Duration::from_millis(200),
            ..Pace::default()
        };
        let history = Scripted::new(script, pace);
        history.jobs.send(copy("one")).unwrap();
        let next = || history.replies.recv_timeout(Duration::from_secs(20));
        assert!(matches!(next(), Ok(Reply::Then(_))));
        assert!(matches!(next(), Ok(Reply::Saved)));
        let said = history.messages();
        assert!(said[0].contains("gave no answer"), "{said:?}");

        // Hoardling ends while they are at work.
        let history = Scripted::new(script, Pace::default());
        history.jobs.send(copy("one")).unwrap();
        history.jobs.send(copy("two")).unwrap();
        history.jobs.send(Job::Stop).unwrap();
        let start = Instant::now();
        while !matches!(next_of(&history.replies), Reply::Stopped) {}
        assert!(start.elapsed() < 2 * SCRIPTS_WITHIN);
        let rows = history.store().recent(100, None).unwrap();
        let texts: Vec<_> = rows.iter().map(|row| &*row.preview).collect();
        assert_eq!(texts, ["two", "one"]);
    }

    #[test]
    fn a_copy_behind_a_slow_one_has_its_own_time() {
        let pace = Pace {
            keep_trying: Duration::from_secs(1),
            ..Pace::default()
        };
        let mut history = Scripted::new("// use: copy\nclip.text += \"!\";", pace);
        for text in ["one", "two"] {
            history.jobs.send(copy(text)).unwrap();
        }
        while !matches!(next_of(&history.replies), Reply::Saved) {}
        history.free = None;
        while !matches!(next_of(&history.replies), Reply::Saved) {}
        let rows = history.store().recent(100, None).unwrap();
        let texts: Vec<_> = rows.iter().map(|row| &*row.preview).collect();
        assert_eq!(texts, ["two!", "one"]);
    }

    #[test]
    fn a_copy_that_a_script_drops_is_not_saved_at_the_end_either() {
        let script = "// use: copy\nif clip.text == \"drop\" { skip(); }";
        let mut history = Scripted::new(script, Pace::default());
        for text in ["one", "drop"] {
            history.jobs.send(copy(text)).unwrap();
        }
        history.has_seen_all();
        history.jobs.send(Job::Stop).unwrap();
        history.free = None;
        while !matches!(next_of(&history.replies), Reply::Stopped) {}
        let rows = history.store().recent(100, None).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].preview, "one");
    }

    #[cfg(unix)]
    #[test]
    fn a_program_gets_a_copy_only_once_it_cannot_be_marked_private_any_more() {
        let place = tempfile::tempdir().unwrap();
        let got = place.path().join("got");
        let args = ["-c", "cat > \"$0.part\"; mv \"$0.part\" \"$0\""];
        let args = args.into_iter().chain(got.to_str()).map(String::from);
        let settings = Settings {
            scripts: true,
            outside_programs: true,
            programs: vec![crate::settings::Program {
                name: "p".into(),
                path: "/bin/sh".into(),
                args: args.collect(),
            }],
            ..Settings::default()
        };
        let script = "// use: copy\nrun(\"p\", clip.text);";
        let mut history = Scripted::with(script, Pace::default(), settings);
        history.free = None;
        let start = Instant::now();
        history.jobs.send(copy("one")).unwrap();
        while !got.exists() {
            assert!(start.elapsed() < Duration::from_secs(20));
            thread::sleep(Duration::from_millis(5));
        }
        assert!(start.elapsed() >= SETTLED);
        assert_eq!(std::fs::read(&got).unwrap(), b"one");
    }

    #[test]
    fn a_large_copy_is_not_lost_while_others_wait_for_a_script() {
        let script = "// use: copy\nclip.text = \"changed\";";
        let mut history = Scripted::new(script, Pace::default());
        let texts = ["a", "b", "c"].map(|letter| letter.repeat(MOST_UNSAVED / 5 * 2));
        for text in &texts {
            history.jobs.send(copy(text)).unwrap();
        }
        // The first two make room for the third, which has its own time.
        let mut told = 0;
        for _ in 0..4 {
            match next_of(&history.replies) {
                Reply::Then(_) => told += 1,
                Reply::Saved => {}
                _ => panic!("a copy was not saved"),
            }
        }
        assert_eq!(told, 2);
        history.free = None;
        let rows = history.rows();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].preview, "changed");
        assert!(rows[1].preview.starts_with('b') && rows[2].preview.starts_with('a'));
    }

    fn next_of(replies: &Receiver<Reply>) -> Reply {
        replies.recv_timeout(Duration::from_secs(20)).unwrap()
    }

    #[test]
    fn made_texts_go_by_the_rules_and_with_a_source_that_is_marked_as_private() {
        let mut loaded = Settings::load(Path::new("no such folder"));
        loaded.settings.skip_patterns = vec![PatternRule {
            pattern: "secret".into(),
            app: None,
        }];
        let recording = Arc::new(Recording::new(&loaded, Arc::new(Lang::new("en", &[]))));
        let (send, replies) = mpsc::channel();
        let reply = move |reply| {
            let _ = send.send(reply);
        };
        let store = Store::in_memory().unwrap();
        let jobs = spawn(store, &Settings::default(), reply).unwrap();
        let next = || replies.recv_timeout(Duration::from_secs(20)).unwrap();
        let count = |ticket| {
            let wanted = Wanted {
                limit: 10,
                ..Wanted::default()
            };
            jobs.send(Job::List { wanted, ticket }).unwrap();
            loop {
                if let Reply::Rows { listing, .. } = next() {
                    break listing.rows.len();
                }
            }
        };
        let make = || Job::Make {
            from: ClipId(1),
            texts: vec!["a secret".into(), "two".into()],
            recording: recording.clone(),
        };
        let mark = || Job::MarkedPrivate(Box::default(), Instant::now(), None);

        jobs.send(copy("one two")).unwrap();
        jobs.send(make()).unwrap();
        assert_eq!(count(1), 2);
        jobs.send(mark()).unwrap();
        assert_eq!(count(2), 0);
        // The mark came between reading the text and making the clips.
        jobs.send(make()).unwrap();
        assert_eq!(count(3), 0);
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
        assert!(matches!(next(), Reply::Problem(_, why) if why.contains("without its formatting")));
        assert!(matches!(next(), Reply::Saved));

        // An error that stays is told at once, and not after a minute.
        let damage = "ALTER TABLE clips RENAME TO gone";
        other.execute_batch(damage).unwrap();
        jobs.send(copy("two")).unwrap();
        let problem = || match next() {
            Reply::Problem(_, why) | Reply::NotSaved(_, why) => why,
            _ => panic!("no problem"),
        };
        // The clean-up of the start waited for the lock too, and may meet the damage first.
        let first = problem();
        let why = if first.contains("cleaned up") {
            problem()
        } else {
            first
        };
        assert!(why.contains("was not saved"), "{why}");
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
        let Reply::NotSaved(NotSaved::Locked, why) = next() else {
            panic!("nothing was said");
        };
        assert!(why.contains("too much is waiting"), "{why}");
        other.execute_batch("COMMIT").unwrap();
        for _ in 0..2 {
            assert!(matches!(next(), Reply::Saved));
        }
    }

    #[test]
    fn settled_work_is_refused_after_a_while() {
        let (send, replies) = mpsc::channel();
        let reply = move |reply| {
            let _ = send.send(reply);
        };
        let pace = Pace {
            keep_trying: TRY_AGAIN,
            ..Pace::default()
        };
        let store = Store::in_memory().unwrap();
        let jobs = spawn_with(store, &Settings::default(), pace, reply).unwrap();
        jobs.send(copy("one")).unwrap();
        let next = || replies.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(matches!(next(), Reply::Saved));
        let work = Job::Reopen(alone(|| panic!("the copy is too new")));
        let work = Job::OrElse(Box::new(work), Box::new(|_| {}));
        jobs.send(Job::Settled(Box::new(work))).unwrap();
        assert!(matches!(next(), Reply::Problem(_, why) if why == LOCKED));
        assert!(matches!(next(), Reply::Then(_)));
        let look = Job::Read(Box::new(|store| {
            assert!(store.is_none());
            Box::new(|_| {})
        }));
        jobs.send(Job::Settled(Box::new(look))).unwrap();
        assert!(matches!(next(), Reply::Then(_)));
    }

    #[test]
    fn a_question_waits_for_the_history_but_not_for_ever() {
        for (back, comes_back) in [(BACK_WITHIN, true), (TRY_AGAIN, false)] {
            let (send, replies) = mpsc::channel();
            let reply = move |reply| {
                let _ = send.send(reply);
            };
            let pace = Pace {
                back,
                ..Pace::default()
            };
            let store = Store::in_memory().unwrap();
            let jobs = spawn_with(store, &Settings::default(), pace, reply).unwrap();
            let (go, wait) = mpsc::channel::<()>();
            jobs.send(Job::Reopen(alone(move || {
                let _ = wait.recv_timeout(Duration::from_secs(20));
                (
                    Some(Store::in_memory().unwrap()),
                    Box::new(|_: &Rc<View>| {}),
                )
            })))
            .unwrap();
            let (tell, told) = mpsc::channel();
            let look = move |store: Option<&Store>| -> Call {
                tell.send(store.is_some()).unwrap();
                Box::new(|_| {})
            };
            jobs.send(Job::Back(Box::new(look))).unwrap();
            if comes_back {
                assert!(told.recv_timeout(5 * LOOK_AGAIN).is_err());
                go.send(()).unwrap();
            }
            assert_eq!(told.recv_timeout(Duration::from_secs(20)), Ok(comes_back));
            drop(go);
            let is_problem = |reply| matches!(reply, Reply::Problem(..));
            assert!(!replies.try_iter().any(is_problem));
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
        // Longer than a busy computer takes from the first copy to the second.
        let idle = Duration::from_millis(500);
        let jobs = spawn_with(store, &settings, after(idle), reply).unwrap();
        for text in ["one", "two"] {
            jobs.send(copy(text)).unwrap();
        }
        let next = || replies.recv_timeout(Duration::from_secs(20));
        for _ in 0..2 {
            assert!(matches!(next(), Ok(Reply::Saved)));
        }
        assert!(matches!(next(), Ok(Reply::Changed)));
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
            assert!(matches!(next(), Ok(Reply::Saved)));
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
        let wanted = Wanted {
            limit: 10,
            ..Wanted::default()
        };
        jobs.send(Job::List { wanted, ticket: 1 }).unwrap();
        let Ok(Reply::Rows { listing, .. }) = next() else {
            panic!("no list");
        };
        assert_eq!(listing.rows.len(), 1);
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
            assert!(matches!(next(), Ok(Reply::Saved)));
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
        assert!(matches!(next(), Reply::Saved));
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

    /// Without the news that the history closes and opens, which only sync needs.
    fn receiving() -> (impl Fn(Reply) + Send + 'static, impl Fn() -> Reply) {
        let (send, replies) = mpsc::channel();
        let reply = move |reply| {
            if !matches!(reply, Reply::Open(_)) {
                let _ = send.send(reply);
            }
        };
        let next = move || {
            let reply = replies.recv_timeout(Duration::from_secs(20));
            reply.expect("a reply")
        };
        (reply, next)
    }

    #[test]
    fn work_that_deletes_clips_can_be_undone_and_then_they_leave() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let store = Store::open(&path).unwrap().store;
        let (reply, next) = receiving();
        let pace = Pace {
            undo: Duration::from_secs(1),
            ..Pace::default()
        };
        let jobs = spawn_with(store, &Settings::default(), pace, reply).unwrap();
        jobs.send(copy("one")).unwrap();
        assert!(matches!(next(), Reply::Saved));
        jobs.send(Job::With(Box::new(|store| {
            store.delete(&[ClipId(1)]).unwrap();
            Box::new(|_| {})
        })))
        .unwrap();
        assert!(matches!(next(), Reply::Then(_)));

        let other = rusqlite::Connection::open(&path).unwrap();
        let count = || -> u32 {
            let clips = "SELECT count(*) FROM clips";
            other.query_row(clips, [], |row| row.get(0)).unwrap()
        };
        assert_eq!(count(), 1);
        let long_ago = "UPDATE clips SET deleted_at = 1";
        other.execute(long_ago, []).unwrap();
        let start = Instant::now();
        while count() > 0 {
            assert!(start.elapsed() < Duration::from_secs(20), "still there");
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn store_with(texts: &[&str]) -> (tempfile::TempDir, PathBuf, Store) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let mut store = Store::open(&path).unwrap().store;
        for text in texts {
            let Job::Capture(copied, ..) = copy(text) else {
                panic!("no copy");
            };
            store.add(&copied.capture).unwrap();
        }
        (dir, path, store)
    }

    fn until_empty(path: &Path, table: &str) {
        let other = rusqlite::Connection::open(path).unwrap();
        let rows = format!("SELECT count(*) FROM {table}");
        let start = Instant::now();
        while other
            .query_row(&rows, [], |row| row.get::<_, u32>(0))
            .unwrap()
            > 0
        {
            assert!(start.elapsed() < Duration::from_secs(20), "still there");
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn picture(png: &str) -> Capture {
        Capture {
            formats: vec![Format {
                name: "image/png".into(),
                data: png.into(),
            }],
            source_app: None,
            at: now_ms(),
            origin: Origin::default(),
        }
    }

    /// A history with these pictures, and what tells that it is closed.
    fn painted(dir: &Path, pictures: &[&str], settings: &Settings) -> (Sender<Job>, Receiver<()>) {
        let mut store = Store::open(&dir.join("clips.db")).unwrap().store;
        for png in pictures {
            store.add(&picture(png)).unwrap();
        }
        let (stopped, end) = mpsc::channel();
        let reply = move |reply| {
            if matches!(reply, Reply::Stopped) {
                let _ = stopped.send(());
            }
        };
        let jobs = spawn(store, settings, reply).unwrap();
        jobs.send(Job::PictureFolder(dir.join("pasted"))).unwrap();
        (jobs, end)
    }

    fn file_of(jobs: &Sender<Job>, png: &str) -> PathBuf {
        let (to, path) = mpsc::channel();
        jobs.send(Job::PictureFile {
            png: png.into(),
            dragged: false,
            to,
        })
        .unwrap();
        let path = path.recv_timeout(Duration::from_secs(20)).unwrap().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), png.as_bytes());
        path
    }

    fn until_gone(path: &Path) {
        let start = Instant::now();
        while path.exists() {
            assert!(start.elapsed() < Duration::from_secs(20), "still there");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_file_of_a_picture_goes_when_its_clip_is_gone_for_good() {
        let dir = tempfile::tempdir().unwrap();
        let (jobs, _end) = painted(dir.path(), &["one", "two"], &Settings::default());
        let [one, two] = ["one", "two"].map(|png| file_of(&jobs, png));
        jobs.send(Job::Delete(vec![ClipId(1)])).unwrap();
        for _ in 0..2 {
            with(&jobs, |_| ());
            // The worker was at rest in between.
            thread::sleep(Duration::from_millis(50));
        }
        assert!(one.exists(), "an undo can bring the clip back");
        with(&jobs, |store| store.delete_now(&[ClipId(1)]).unwrap());
        until_gone(&one);
        assert!(two.exists());
    }

    #[test]
    fn the_file_of_a_picture_goes_when_its_copy_turns_out_to_be_private() {
        let dir = tempfile::tempdir().unwrap();
        let (jobs, _end) = painted(dir.path(), &[], &Settings::default());
        let Job::Capture(mut copied, recording, at) = copy("") else {
            panic!("no copy");
        };
        copied.capture = picture("one");
        copied.number = 5;
        jobs.send(Job::Capture(copied, recording, at)).unwrap();
        let file = file_of(&jobs, "one");
        with(&jobs, |_| ());
        thread::sleep(Duration::from_millis(50));
        assert!(file.exists());
        let mark = Job::MarkedPrivate(Box::default(), Instant::now(), Some(5));
        jobs.send(mark).unwrap();
        until_gone(&file);
    }

    #[test]
    fn a_clip_that_goes_with_its_paste_leaves_its_file_for_the_program_until_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let (jobs, end) = painted(dir.path(), &["one", "two"], &Settings::default());
        with(&jobs, |store| {
            store.set_wipe_after_paste(&[ClipId(1)], true).unwrap()
        });
        let [one, two] = ["one", "two"].map(|png| file_of(&jobs, png));
        let (to, stored) = mpsc::channel();
        jobs.send(Job::Fetch { id: ClipId(1), to }).unwrap();
        let stored = stored.recv_timeout(Duration::from_secs(20)).unwrap();
        let wipe = stored.unwrap().wipe.expect("it goes with its paste");
        jobs.send(Job::Pasted(wipe)).unwrap();
        for _ in 0..2 {
            assert!(!with(&jobs, |store| store.holds(ClipId(1)).unwrap()));
            thread::sleep(Duration::from_millis(50));
        }
        assert!(one.exists(), "the program may not have read it yet");
        jobs.send(Job::Quitting).unwrap();
        jobs.send(Job::Stop).unwrap();
        end.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(!one.exists());
        assert!(two.exists());
    }

    #[test]
    fn clearing_the_history_removes_the_files_of_all_pictures_at_once() {
        for for_good in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let pictures = ["one", "two", "three"];
            let (jobs, _end) = painted(dir.path(), &pictures, &Settings::default());
            with(&jobs, |store| {
                store.set_wipe_after_paste(&[ClipId(1)], true).unwrap();
                store.set_keep(&[ClipId(2)], true).unwrap();
            });
            let [one, two, three] = pictures.map(|png| file_of(&jobs, png));
            let (to, stored) = mpsc::channel();
            jobs.send(Job::Fetch { id: ClipId(1), to }).unwrap();
            let stored = stored.recv_timeout(Duration::from_secs(20)).unwrap();
            let wipe = stored.unwrap().wipe.expect("it goes with its paste");
            jobs.send(Job::Pasted(wipe)).unwrap();
            std::fs::write(&three, "an hour of drawing").unwrap();
            with(&jobs, move |store| match for_good {
                true => store.clear_for_good().unwrap(),
                false => store.clear_history().unwrap(),
            });
            with(&jobs, |_| ());
            assert!(!one.exists() && !two.exists());
            assert!(three.exists(), "somebody has changed it");
        }
    }

    #[test]
    fn a_picture_that_was_deleted_leaves_no_file_after_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let (jobs, end) = painted(dir.path(), &["one", "two"], &Settings::default());
        let [one, two] = ["one", "two"].map(|png| file_of(&jobs, png));
        jobs.send(Job::Delete(vec![ClipId(1)])).unwrap();
        jobs.send(Job::Quitting).unwrap();
        jobs.send(Job::Stop).unwrap();
        end.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(!one.exists(), "nobody can bring its clip back any more");
        assert!(two.exists());
    }

    #[test]
    fn a_start_removes_the_files_that_are_old_or_have_no_clip() {
        let dir = tempfile::tempdir().unwrap();
        let mut files = PictureFiles::new(dir.path().join("pasted"));
        let now = SystemTime::now();
        let [new, old, gone] =
            ["new", "old", "gone"].map(|png| files.write(png.into(), now).unwrap());
        let long_ago = now - Duration::from_secs(8 * 24 * 60 * 60);
        let file = std::fs::File::options().write(true).open(&old).unwrap();
        file.set_modified(long_ago).unwrap();
        drop(file);
        let (_jobs, _end) = painted(dir.path(), &["new", "old"], &Settings::default());
        until_gone(&old);
        until_gone(&gone);
        assert!(new.exists());
    }

    #[test]
    fn a_history_that_is_cleared_at_the_end_leaves_no_file_of_a_picture() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings {
            clear_on_quit: true,
            ..Settings::default()
        };
        let (jobs, end) = painted(dir.path(), &["one"], &settings);
        with(&jobs, |store| store.set_keep(&[ClipId(1)], true).unwrap());
        let file = file_of(&jobs, "one");
        jobs.send(Job::Quitting).unwrap();
        jobs.send(Job::Stop).unwrap();
        end.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(!file.exists());
        assert!(!dir.path().join("pasted").exists());
    }

    // The clock went back by some seconds between the delete and its purge.
    #[test]
    fn a_purge_that_came_too_early_is_made_again() {
        let (_dir, path, store) = store_with(&["one"]);
        let pace = Pace {
            undo: Duration::from_secs(1),
            ..Pace::default()
        };
        let jobs = spawn_with(store, &Settings::default(), pace, |_| {}).unwrap();
        jobs.send(Job::Delete(vec![ClipId(1)])).unwrap();
        thread::sleep(Duration::from_millis(1500));
        let other = rusqlite::Connection::open(&path).unwrap();
        let long_ago = "UPDATE clips SET deleted_at = 1";
        assert_eq!(other.execute(long_ago, []).unwrap(), 1, "already gone");
        until_empty(&path, "clips");
    }

    #[test]
    fn a_deleted_group_without_clips_leaves_the_file_too() {
        let (_dir, path, mut store) = store_with(&[]);
        let group = store.add_group(None, "Divorce").unwrap();
        let pace = Pace {
            undo: Duration::from_secs(1),
            ..Pace::default()
        };
        let jobs = spawn_with(store, &Settings::default(), pace, |_| {}).unwrap();
        with(&jobs, move |store| store.remove_group(group, true).unwrap());
        let other = rusqlite::Connection::open(&path).unwrap();
        let long_ago = "UPDATE clip_groups SET deleted_at = 1";
        assert_eq!(other.execute(long_ago, []).unwrap(), 1, "already gone");
        until_empty(&path, "clip_groups");
    }

    #[test]
    fn what_a_buffer_held_before_leaves_the_file() {
        let (dir, _path, store) = store_with(&[]);
        let pace = after(Duration::from_millis(100));
        let jobs = spawn_with(store, &Settings::default(), pace, |_| {}).unwrap();
        let fill = |text: &str| {
            let format = Format {
                name: "text/plain".into(),
                data: text.into(),
            };
            let formats = Vec::from_iter((!text.is_empty()).then_some(format));
            let (to, filled) = mpsc::channel();
            let job = Job::SetBuffer(1, formats, to, Box::new(|| true));
            jobs.send(job).unwrap();
            let filled = filled.recv_timeout(Duration::from_secs(20));
            assert!(matches!(filled, Ok(Ok(()))));
        };
        let is_in_a_file = |text: &str| {
            let files = std::fs::read_dir(dir.path()).unwrap().flatten();
            let mut files = files.map(|file| std::fs::read(file.path()).unwrap_or_default());
            files.any(|data| data.windows(text.len()).any(|part| part == text.as_bytes()))
        };
        fill("correct horse");
        for (before, now) in [("correct horse", "battery staple"), ("battery staple", "")] {
            assert!(is_in_a_file(before));
            fill(now);
            let start = Instant::now();
            while is_in_a_file(before) {
                let waited = start.elapsed();
                assert!(waited < Duration::from_secs(20), "{before} is still there");
                thread::sleep(Duration::from_millis(20));
            }
        }
    }

    #[test]
    fn two_clips_with_their_own_time_both_go_on_time() {
        let (_dir, path, mut store) = store_with(&["one", "two"]);
        for (id, after) in [(1, 300), (2, 1500)] {
            let at = Some(now_ms() + after);
            store.set_expires_at(&[ClipId(id)], at).unwrap();
        }
        let _jobs = spawn(store, &Settings::default(), |_| {}).unwrap();
        until_empty(&path, "clips");
    }

    // Any program that reads the file keeps the clean-up of an earlier delete from its end.
    #[test]
    fn a_reader_does_not_keep_a_clip_past_its_own_time() {
        let (_dir, path, mut store) = store_with(&["one", "two"]);
        store.delete_now(&[ClipId(1)]).unwrap();
        let at = Some(now_ms() + 1000);
        store.set_expires_at(&[ClipId(2)], at).unwrap();
        let reader = rusqlite::Connection::open(&path).unwrap();
        let read = "BEGIN; SELECT count(*) FROM clips";
        reader.execute_batch(read).unwrap();
        let _jobs = spawn(store, &Settings::default(), |_| {}).unwrap();
        until_empty(&path, "clips");
    }

    /// What the work gives once the worker has done it.
    fn with<T: Send + 'static>(
        jobs: &Sender<Job>,
        work: impl FnOnce(&mut Store) -> T + Send + 'static,
    ) -> T {
        let (tell, told) = mpsc::channel();
        let work = move |store: &mut Store| -> Call {
            let _ = tell.send(work(store));
            Box::new(|_| {})
        };
        jobs.send(Job::With(Box::new(work))).unwrap();
        told.recv_timeout(Duration::from_secs(20))
            .expect("the work was done")
    }

    #[test]
    fn what_was_given_up_for_good_does_not_come_back_with_a_reopening() {
        let (_dir, path, store) = store_with(&["secret"]);
        let (reply, next) = receiving();
        let jobs = spawn(store, &Settings::default(), reply).unwrap();
        let other = rusqlite::Connection::open(&path).unwrap();
        let other = with(&jobs, move |store| {
            store.delete(&[ClipId(1)]).unwrap();
            store.end_undo().unwrap();
            // The purge has to wait for another program.
            other.execute_batch("BEGIN IMMEDIATE").unwrap();
            other
        });
        jobs.send(Job::Reopen(alone(move || {
            drop(other);
            (Some(Store::open(&path).unwrap().store), Box::new(|_| {}))
        })))
        .unwrap();
        for _ in 0..2 {
            while !matches!(next(), Reply::Then(_)) {}
        }
        let back = with(&jobs, |store| store.undo_delete().unwrap());
        assert_eq!(back, None);
    }

    // As when the history is locked and unlocked: two works on it follow each other.
    #[test]
    fn what_was_given_up_for_good_stays_so_after_a_history_that_was_closed_in_between() {
        let (_dir, path, store) = store_with(&["secret", "other"]);
        let (reply, next) = receiving();
        let jobs = spawn(store, &Settings::default(), reply).unwrap();
        let done = || while !matches!(next(), Reply::Then(_)) {};
        let other = rusqlite::Connection::open(&path).unwrap();
        let other = with(&jobs, move |store| {
            store.delete(&[ClipId(1)]).unwrap();
            store.end_undo().unwrap();
            store.delete(&[ClipId(2)]).unwrap();
            // The purge has to wait for another program.
            other.execute_batch("BEGIN IMMEDIATE").unwrap();
            other
        });
        done();
        jobs.send(Job::Reopen(alone(move || {
            drop(other);
            (None, Box::new(|_| {}))
        })))
        .unwrap();
        done();
        jobs.send(Job::Reopen(alone(move || {
            (Some(Store::open(&path).unwrap().store), Box::new(|_| {}))
        })))
        .unwrap();
        done();
        let back = with(&jobs, |store| {
            (store.undo_delete().unwrap(), store.undo_delete().unwrap())
        });
        assert_eq!(back, (Some(1), None));
    }

    #[test]
    fn a_history_that_was_cleared_while_it_was_reopened_loses_no_later_copy() {
        let (_dir, path, store) = store_with(&["old"]);
        let (reply, next) = receiving();
        let jobs = spawn(store, &Settings::default(), reply).unwrap();
        let to = path.clone();
        jobs.send(Job::Reopen(alone(move || {
            let mut store = Store::open(&to).unwrap().store;
            store.clear_history().unwrap();
            (Some(store), Box::new(|_| {}))
        })))
        .unwrap();
        while !matches!(next(), Reply::Then(_)) {}
        let other = rusqlite::Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        jobs.send(copy("a later copy")).unwrap();
        with(&jobs, move |_| other.execute_batch("COMMIT").unwrap());
        thread::sleep(2 * TRY_AGAIN);
        assert_eq!(with(&jobs, |store| store.clips().unwrap()), 1);
    }

    #[test]
    fn a_copy_that_waits_for_another_program_is_saved_before_other_work() {
        let (_dir, path, store) = store_with(&[]);
        let jobs = spawn(store, &Settings::default(), |_| {}).unwrap();
        let other = rusqlite::Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        jobs.send(copy("one")).unwrap();
        assert_eq!(with(&jobs, |store| store.clips().unwrap()), 0);
        other.execute_batch("COMMIT").unwrap();
        assert_eq!(with(&jobs, |store| store.clips().unwrap()), 1);
    }

    #[test]
    fn a_copy_from_before_the_history_was_cleared_does_not_come_back() {
        let (_dir, path, store) = store_with(&[]);
        let jobs = spawn(store, &Settings::default(), |_| {}).unwrap();
        let other = rusqlite::Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        jobs.send(copy("secret")).unwrap();
        with(&jobs, move |store| {
            other.execute_batch("COMMIT").unwrap();
            store.clear_history().unwrap();
        });
        thread::sleep(2 * TRY_AGAIN);
        assert_eq!(with(&jobs, |store| store.clips().unwrap()), 0);
    }

    #[test]
    fn an_undo_of_a_clearing_brings_back_a_copy_that_waited_for_another_program() {
        let (_dir, path, store) = store_with(&["old"]);
        let jobs = spawn(store, &Settings::default(), |_| {}).unwrap();
        // The clean-up of the start would wait for the other program as well.
        thread::sleep(Duration::from_millis(300));
        let other = rusqlite::Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        jobs.send(copy("the copy")).unwrap();
        let let_go = thread::spawn(move || {
            thread::sleep(Duration::from_millis(700));
            other.execute_batch("COMMIT").unwrap();
        });
        with(&jobs, |store| store.clear_history().unwrap());
        let_go.join().unwrap();
        with(&jobs, |store| store.undo_delete().unwrap());
        thread::sleep(2 * TRY_AGAIN);
        assert_eq!(with(&jobs, |store| store.clips().unwrap()), 2);
    }

    #[test]
    fn work_that_only_reads_is_told_as_no_change() {
        let (send, replies) = mpsc::channel();
        let reply = move |reply| {
            let _ = send.send(reply);
        };
        let pace = after(Duration::from_millis(100));
        let store = Store::in_memory().unwrap();
        let jobs = spawn_with(store, &Settings::default(), pace, reply).unwrap();
        let next = || replies.recv_timeout(Duration::from_secs(1));
        // From the clean-up at the start.
        assert!(matches!(next(), Ok(Reply::Changed)));
        jobs.send(Job::Read(Box::new(|store| {
            store.unwrap().clips().unwrap();
            Box::new(|_| {})
        })))
        .unwrap();
        assert!(matches!(next(), Ok(Reply::Then(_))));
        assert!(next().is_err());
    }

    #[test]
    fn copies_that_do_not_fit_beside_a_closed_history_are_counted() {
        let (reply, next) = receiving();
        let store = Store::in_memory().unwrap();
        let jobs = spawn(store, &Settings::default(), reply).unwrap();
        let (go_on, may_go_on) = mpsc::channel::<()>();
        jobs.send(Job::Reopen(alone(move || {
            let _ = may_go_on.recv();
            (Store::in_memory().ok(), Box::new(|_| {}))
        })))
        .unwrap();
        for letter in ["a", "b", "c", "d"] {
            let text = letter.repeat(MOST_UNSAVED / 5 * 2);
            jobs.send(copy(&text)).unwrap();
        }
        // The answer comes behind the copies.
        let wanted = Wanted::default();
        jobs.send(Job::List { wanted, ticket: 1 }).unwrap();
        assert!(matches!(next(), Reply::NoRows { ticket: 1, .. }));
        drop(go_on);
        assert!(matches!(next(), Reply::Then(_)));
        assert!(matches!(next(), Reply::Changed));
        for _ in 0..2 {
            assert!(matches!(next(), Reply::Saved));
        }
        assert!(
            matches!(next(), Reply::NotSaved(NotSaved::Other, why) if why.ends_with("lost: 2"))
        );
        assert!(log::recent().iter().any(|line| line.ends_with("lost: 2")));
    }

    #[test]
    fn what_a_list_can_wait_for_comes_after_it() {
        let mut store = Store::in_memory().unwrap();
        for n in 0..100 {
            let text = format!("{n}\nmore");
            let clip = Capture {
                formats: vec![Format {
                    name: "text/plain".into(),
                    data: text.into_bytes(),
                }],
                source_app: None,
                at: n,
                origin: Origin::default(),
            };
            store.add(&clip).unwrap();
        }
        let mut png = Vec::new();
        let mut writer = png::Encoder::new(&mut png, 40, 40).write_header().unwrap();
        writer.write_image_data(&[7; 1600]).unwrap();
        writer.finish().unwrap();
        let image = Capture {
            formats: vec![Format {
                name: "image/png".into(),
                data: png,
            }],
            source_app: None,
            at: 100,
            origin: Origin::default(),
        };
        let Ok(Added::New(id)) = store.add(&image) else {
            panic!("not added");
        };
        let (send, replies) = mpsc::channel();
        let reply = move |reply| {
            let _ = send.send(reply);
        };
        let jobs = spawn(store, &Settings::default(), reply).unwrap();
        let next = || replies.recv_timeout(Duration::from_secs(20)).unwrap();

        let wanted = Wanted {
            limit: 1000,
            heads: true,
            ..Wanted::default()
        };
        jobs.send(Job::List { wanted, ticket: 3 }).unwrap();
        let Reply::Rows { listing, .. } = next() else {
            panic!("no list");
        };
        let mut read = listing.heads.len();
        assert!(read < 101);
        while read < 101 {
            let Reply::Heads {
                ticket,
                from,
                heads,
            } = next()
            else {
                panic!("no heads");
            };
            assert_eq!((ticket, from), (3, read));
            read += heads.len();
        }

        let holder = Arc::new(());
        let picture = |wanted| Job::Picture {
            id,
            scale: 1.0,
            wanted,
        };
        jobs.send(picture(Arc::downgrade(&holder))).unwrap();
        assert!(matches!(next(), Reply::Picture(of, Some(_)) if of == id));
        jobs.send(picture(Weak::new())).unwrap();
        assert!(matches!(next(), Reply::Picture(of, None) if of == id));
    }

    fn group_named(path: &str) -> Settings {
        Settings {
            active_group: vec![path.into()],
            ..Settings::default()
        }
    }

    #[test]
    fn a_look_at_the_groups_lets_the_history_rest() {
        let (send, replies) = mpsc::channel();
        let reply = move |reply| {
            let _ = send.send(reply);
        };
        let pace = after(Duration::from_millis(100));
        let store = Store::in_memory().unwrap();
        let jobs = spawn_with(store, &Settings::default(), pace, reply).unwrap();
        let next = || replies.recv_timeout(Duration::from_secs(1));
        // From the clean-up at the start.
        assert!(matches!(next(), Ok(Reply::Changed)));
        jobs.send(Job::Group(Box::new(|_, _| (Box::new(|_| {}), false))))
            .unwrap();
        assert!(matches!(next(), Ok(Reply::Then(_))));
        assert!(next().is_err());
    }

    #[test]
    fn a_group_that_is_gone_when_a_copy_comes_is_dropped() {
        let mut store = Store::in_memory().unwrap();
        let work = store.add_group(None, "Work").unwrap();
        let (reply, next) = receiving();
        let jobs = spawn_with(store, &group_named("Work"), Pace::default(), reply).unwrap();
        with(&jobs, move |store| store.remove_group(work, false).unwrap());
        jobs.send(copy("one")).unwrap();
        let (tell, told) = mpsc::channel();
        jobs.send(Job::Group(Box::new(move |_, collects| {
            let _ = tell.send(*collects);
            (Box::new(|_| {}), false)
        })))
        .unwrap();
        let collects = told.recv_timeout(Duration::from_secs(20));
        assert_eq!(collects, Ok(None));
        drop(next);
    }

    #[test]
    fn a_group_chosen_while_running_takes_the_next_copy() {
        let mut store = Store::in_memory().unwrap();
        let work = store.add_group(None, "Work").unwrap();
        let (reply, next) = receiving();
        let jobs = spawn_with(store, &Settings::default(), Pace::default(), reply).unwrap();
        jobs.send(Job::Settings(Box::new(group_named("Work"))))
            .unwrap();
        jobs.send(copy("one")).unwrap();
        let row = with(&jobs, |store| store.row(ClipId(1)).unwrap().unwrap());
        assert_eq!(row.group, Some(work));
        drop(next);
    }

    #[test]
    fn a_copy_that_waits_is_saved_before_the_group_for_new_clips_changes() {
        let (_dir, path, mut store) = store_with(&[]);
        let work = store.add_group(None, "Work").unwrap();
        let jobs = spawn(store, &Settings::default(), |_| {}).unwrap();
        let other = rusqlite::Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        jobs.send(copy("one")).unwrap();
        assert_eq!(with(&jobs, |store| store.clips().unwrap()), 0);
        other.execute_batch("COMMIT").unwrap();
        jobs.send(Job::Group(Box::new(move |_, collects| {
            *collects = Some(work);
            (Box::new(|_| {}), false)
        })))
        .unwrap();
        let row = with(&jobs, |store| store.row(ClipId(1)).unwrap().unwrap());
        assert_eq!(row.group, None);
    }
}
