//! Sync while the app runs: the port, what goes to which computer and when, and what becomes of the
//! clips that arrive. `SyncRun` belongs to the thread of the window, which never waits in here. The
//! ports and files have a thread of their own, the one of the history reads and saves the clips, and
//! each clip on its way has one more.

use crate::health::{Event, Problem};
use crate::lang::Lang;
use crate::notice_queue::Cause;
use crate::peers::{Outgoing, PeerId, Peers, RECEIVED, Switches, WhyNot, allowed, app_in_history};
use crate::recording::Recording;
use crate::screens::sync as screen;
use crate::scripts::{Report, Said};
use crate::settings::Settings;
use crate::sync_net::{
    self, Listener, PORT, PairError, Received, Refusal, SendError, What, lends_rights, to_path,
};
use crate::sync_view::{self, Fault, Reach};
use crate::view::{Call, View};
use crate::worker::{self, Job, now_ms};
use hoardling_core::{
    Added, App, AppList, Capture, ClipId, Error, Format, Kind, Limits, Origin, Source, Store,
    is_blank_text,
};
use hoardling_sync::new_code;
use hoardling_sys::machine::computer_name;
use hoardling_sys::network::{self, Address};
use hoardling_sys::source_app;
use slint::Timer;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ffi::OsStr;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};
use std::{
    fs, io,
    thread::{self, JoinHandle},
};

/// A program can mark a copy as private a moment after it made it, and by then nothing of it may
/// be on its way. The wait begins once the copy is saved: on macOS the last look for such a mark
/// comes 1.4 s after the copy was read.
const SEND_AFTER: Duration =
    Duration::from_millis(if cfg!(target_os = "macos") { 1500 } else { 500 });
const LOOK_AGAIN: Duration = Duration::from_millis(50);
/// The port can still belong to the listener from before, or to a Hoardling that is ending.
const PORT_WAIT: Duration = Duration::from_secs(5);
const TRY_AGAIN: Duration = Duration::from_millis(250);
/// shortcut: what was sent and received is only known for so many clips and while Hoardling runs. Keep
/// it in the history if marks can come later than a few seconds after the copy.
const MOST_KNOWN: usize = 1000;
/// A paired computer can delete what it sent for no longer than this.
const TAKE_BACK_WITHIN: Duration = Duration::from_secs(10 * 60);
/// How long the history has for that. The sender gives up after 30 seconds.
const HISTORY_ANSWERS: Duration = Duration::from_secs(10);

type Post = Arc<dyn Fn(Call) + Send + Sync>;
type Errand = Box<dyn FnOnce(&mut Ports) + Send>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Off,
    Starting,
    Runs,
    /// Hoardling runs as administrator, and there is no sync then.
    Elevated,
    /// The key or the list of computers cannot be used.
    Broken,
}

/// What the list of computers says above its rows.
#[derive(Clone, Default)]
pub struct Notice {
    pub text: String,
    /// The folder for received files can help.
    pub folder: bool,
}

pub struct SyncRun {
    /// Where this computer listens. Only tests change it.
    pub port: Cell<u16>,
    state: Cell<State>,
    door: Arc<Door>,
    errands: RefCell<Option<Errands>>,
    /// The thread for errands from before sync was turned off.
    last_errands: RefCell<Option<JoinHandle<()>>>,
    /// With our own key, so only while sync is on.
    peers: RefCell<Option<Peers>>,
    /// Of the computers in the list when sync was turned off, and of those that left it.
    names: RefCell<HashMap<PeerId, String>>,
    listens: Cell<Option<u16>>,
    /// Why it does not work, for as long as that is so.
    trouble: RefCell<String>,
    notice: RefCell<Notice>,
    reach: RefCell<Reach>,
    lines: RefCell<HashMap<PeerId, Line>>,
    batches: RefCell<HashMap<u64, Batch>>,
    /// The clips of copies that a mark can still come for, each with the number of its wait.
    young: RefCell<HashMap<ClipId, u64>>,
    numbers: Cell<u64>,
    /// What is on its way or can be there, the last one at the end. It stays when sync is turned off or
    /// the history is closed, because a mark can still come.
    there: RefCell<VecDeque<Sent>>,
    /// The number of the last clip that went out.
    last_sent: Cell<i64>,
    /// The computers that still have a private copy, because it could not be taken back.
    still_there: RefCell<Vec<PeerId>>,
}

/// The clips for one computer. They go one after the other.
#[derive(Default)]
struct Line {
    waiting: VecDeque<Parcel>,
    going: Option<Going>,
}

#[derive(Clone)]
struct Parcel {
    clip: ClipId,
    /// Everything that a new copy may come from. Without that it is the app in the history.
    made_by: Option<Vec<Source>>,
    /// A script or a rule for cleaning failed on this new copy, so it can still hold what was to be
    /// taken out.
    unchecked: bool,
    /// The person chose it, together with the others of this number.
    batch: Option<u64>,
}

struct Going {
    number: u64,
    parcel: Parcel,
    cancel: Arc<AtomicBool>,
    /// Under this number it has left the history. Before that nothing has to be stopped.
    out: Option<i64>,
    /// Why only this clip was stopped. The others of its batch still go.
    why: Option<WhyNot>,
}

#[derive(Clone, Copy)]
struct Sent {
    clip: ClipId,
    to: PeerId,
    /// None while it is on its way.
    ended: Option<Instant>,
    /// It has to be taken back once it is known that some of it went out.
    unwanted: bool,
    /// For the other computer, which can take the clip out again by it.
    number: i64,
}

/// What the person sent to one computer at once.
struct Batch {
    to: PeerId,
    total: u64,
    sent: u64,
    left: u64,
    /// Of the last one that arrived.
    kind: Kind,
    error: Option<(SendError, Kind)>,
}

struct Errands {
    queue: Sender<Errand>,
    thread: JoinHandle<()>,
}

/// What only the thread for the errands touches: to close a port and to change what may arrive both
/// wait for a clip that is being handed over.
#[derive(Default)]
struct Ports {
    clips: Option<Listener>,
    offer: Option<Listener>,
}

enum Trouble {
    Elevated,
    Io(io::Error),
}

impl SyncRun {
    pub(crate) fn new(recording: Arc<Recording>, settings: &Settings) -> SyncRun {
        SyncRun {
            port: Cell::new(PORT),
            state: Cell::new(State::Off),
            door: Arc::new(Door::new(Rules::new(recording, settings))),
            errands: RefCell::default(),
            last_errands: RefCell::default(),
            peers: RefCell::default(),
            names: RefCell::default(),
            listens: Cell::default(),
            trouble: RefCell::default(),
            notice: RefCell::default(),
            reach: RefCell::default(),
            lines: RefCell::default(),
            batches: RefCell::default(),
            young: RefCell::default(),
            numbers: Cell::default(),
            there: RefCell::default(),
            last_sent: Cell::default(),
            still_there: RefCell::default(),
        }
    }

    pub fn state(&self) -> State {
        self.state.get()
    }

    /// The paired computers, while sync runs.
    pub fn peers(&self) -> Option<Peers> {
        self.peers
            .borrow()
            .clone()
            .filter(|_| self.state.get() == State::Runs)
    }

    /// The port that is open for clips.
    pub fn listens(&self) -> Option<u16> {
        self.listens.get()
    }

    pub(crate) fn trouble(&self) -> String {
        self.trouble.borrow().clone()
    }

    pub(crate) fn notice(&self) -> Notice {
        self.notice.borrow().clone()
    }

    /// The person has seen it.
    pub(crate) fn forget_notice(&self) {
        self.notice.take();
    }

    pub(crate) fn with_reach<T>(&self, work: impl FnOnce(&Reach) -> T) -> T {
        work(&self.reach.borrow())
    }

    /// What is recorded from now on is also what may arrive and leave.
    pub(crate) fn set_rules(&self, recording: Arc<Recording>, settings: &Settings) {
        self.door.inside().rules = Arc::new(Rules::new(recording, settings));
    }

    /// While the history is locked nothing is taken, so that the sender hears of it, and nobody pairs.
    pub(crate) fn set_no_history(&self, on: bool) {
        self.door.inside().is_locked = on;
        if on {
            self.later(|ports| drop(ports.offer.take()));
        }
    }

    /// The history is closed while something else works on it, and it can stay closed after that.
    pub(crate) fn set_history_open(&self, on: bool) {
        self.door.inside().is_closed = !on;
    }

    /// A pause of the recording holds for clips from other computers too.
    pub(crate) fn set_paused(&self, on: bool) {
        self.door.inside().is_paused = on;
    }

    /// The person has read that a private copy can still be there.
    pub(crate) fn forget_still_there(&self) {
        self.still_there.take();
    }

    fn is_locked(&self) -> bool {
        self.door.inside().is_locked
    }

    /// Hoardling is about to end. What has been taken is still saved.
    pub(crate) fn end(&self) {
        self.door.inside().is_open = false;
    }

    /// Never the same twice, since the other computer can still know those from before a restart.
    fn number_to_send(&self) -> i64 {
        let next = now_ms().max(self.last_sent.get() + 1);
        self.last_sent.set(next);
        next
    }

    fn next_number(&self) -> u64 {
        self.numbers.set(self.numbers.get() + 1);
        self.numbers.get()
    }

    /// In their order. The thread for them starts with the first one, so there is none while sync is
    /// off.
    fn errand(&self, work: impl FnOnce(&mut Ports) + Send + 'static) -> io::Result<()> {
        let mut errands = self.errands.borrow_mut();
        if errands.is_none() {
            *errands = Some(run_errands(self.last_errands.take())?);
        }
        if let Some(errands) = &*errands {
            let _ = errands.queue.send(Box::new(work));
        }
        Ok(())
    }

    /// For what only matters while the thread is there.
    fn later(&self, work: impl FnOnce(&mut Ports) + Send + 'static) {
        if let Some(errands) = &*self.errands.borrow() {
            let _ = errands.queue.send(Box::new(work));
        }
    }

    /// Those that are waiting are still done. Then the ports close and the thread is gone.
    fn end_errands(&self) {
        if let Some(errands) = self.errands.take() {
            self.last_errands.replace(Some(errands.thread));
        }
    }
}

/// `before` can still have the port, and a list of computers to save.
fn run_errands(before: Option<JoinHandle<()>>) -> io::Result<Errands> {
    let (errands, queue) = mpsc::channel::<Errand>();
    let thread = thread::Builder::new().name("sync".into());
    let thread = thread.spawn(move || {
        if let Some(before) = before {
            let _ = before.join();
        }
        let mut ports = Ports::default();
        for work in queue {
            work(&mut ports);
        }
    })?;
    Ok(Errands {
        queue: errands,
        thread,
    })
}

fn now() -> SystemTime {
    SystemTime::now()
}

/// After the start and after every change of the settings.
pub(crate) fn follow_settings(view: &Rc<View>) {
    let run = &view.sync;
    if let Some(peers) = &*run.peers.borrow() {
        peers.set_never_send(view.loaded.borrow().never_send());
    }
    let is_on = view.loaded.borrow().settings.sync;
    match (is_on, run.state.get()) {
        (true, State::Off) => start(view),
        (false, State::Starting | State::Runs | State::Elevated | State::Broken) => stop(view),
        _ => look_again(view),
    }
}

/// Also when it is on and did not work.
pub(crate) fn turn(view: &Rc<View>, on: bool) {
    let mut settings = view.settings();
    if settings.sync != on {
        settings.sync = on;
        view.change_settings(settings);
    } else if on && matches!(view.sync.state.get(), State::Elevated | State::Broken) {
        start(view);
    }
    screen::refresh(view);
}

fn start(view: &Rc<View>) {
    let run = &view.sync;
    run.state.set(State::Starting);
    run.trouble.take();
    let turn = run.door.turn(true);
    let (door, jobs, post) = (run.door.clone(), view.jobs.clone(), view.post.clone());
    let (dir, port) = (view.dir.clone(), run.port.get());
    let never_send = view.loaded.borrow().never_send().map(<[String]>::to_vec);
    let asked = run.errand(move |ports| {
        let peers = match load(&dir, never_send.as_deref()) {
            Ok(peers) => peers,
            Err(why) => return post(Box::new(move |view| not_started(view, turn, why))),
        };
        let theirs = peers.clone();
        post(Box::new(move |view| started(view, turn, theirs)));
        let taker = Taker {
            door,
            turn,
            peers,
            jobs,
            post: post.clone(),
        };
        ports.clips = taker.listen(port, &dir.join(RECEIVED));
        let port = ports.clips.as_ref().map(Listener::port);
        post(Box::new(move |view| listens(view, turn, port)));
    });
    if let Err(e) = asked {
        not_started(view, turn, Trouble::Io(e));
    }
}

fn load(dir: &Path, never_send: Option<&[String]>) -> Result<Peers, Trouble> {
    if lends_rights() {
        return Err(Trouble::Elevated);
    }
    Peers::load(dir, never_send).map_err(Trouble::Io)
}

fn started(view: &Rc<View>, turn: u64, peers: Peers) {
    let run = &view.sync;
    if !run.door.is_turn(turn) {
        return;
    }
    // They can have changed since it was asked for.
    peers.set_never_send(view.loaded.borrow().never_send());
    run.peers.replace(Some(peers));
    run.state.set(State::Runs);
    screen::refresh(view);
}

fn not_started(view: &Rc<View>, turn: u64, why: Trouble) {
    let run = &view.sync;
    if !run.door.is_turn(turn) {
        return;
    }
    let lang = view.lang();
    let (state, text) = match why {
        Trouble::Elevated => (State::Elevated, sync_view::why_not(&lang, WhyNot::Elevated)),
        Trouble::Io(e) => {
            let text = lang.say("sync.notice.not-started", &[("why", &e.to_string())]);
            view.tell(Cause::Sync, &text);
            (State::Broken, text)
        }
    };
    run.state.set(state);
    run.trouble.replace(text);
    screen::refresh(view);
}

fn listens(view: &Rc<View>, turn: u64, port: Option<u16>) {
    let run = &view.sync;
    if !run.door.is_turn(turn) {
        return;
    }
    run.listens.set(port);
    view.heard(Event::SyncListens(port.is_some()));
    if port.is_none() {
        let (problem, lang) = (Problem::SyncPort, view.lang());
        let text = format!("{} {}", problem.sentence(&lang), problem.todo(&lang));
        view.tell(Cause::Sync, &text);
        run.trouble.replace(text);
    }
    screen::refresh(view);
}

fn stop(view: &Rc<View>) {
    let run = &view.sync;
    run.door.turn(false);
    run.state.set(State::Off);
    run.listens.take();
    run.trouble.take();
    run.notice.take();
    for line in run.lines.take().into_values() {
        if let Some(going) = line.going {
            going.cancel.store(true, Ordering::Relaxed);
        }
    }
    let batches: Vec<u64> = run.batches.borrow().keys().copied().collect();
    for number in batches {
        step(view, number, Kind::Other, Err(SendError::Cancelled));
    }
    run.end_errands();
    let (lang, peers) = (view.lang(), run.peers.take());
    let named = peers.iter().flat_map(|peers| {
        let name = |id| Some((id, sync_view::name_of(&lang, peers, &id)?));
        sync_view::others(peers).filter_map(move |machine| name(machine.id))
    });
    run.names.borrow_mut().extend(named);
    view.heard(Event::SyncOff);
    screen::refresh(view);
}

/// The rules of the moment.
struct Rules {
    recording: Arc<Recording>,
    skip_apps: AppList,
    limits: Limits,
    max_clip_bytes: u64,
}

impl Rules {
    fn new(recording: Arc<Recording>, settings: &Settings) -> Rules {
        Rules {
            recording,
            // An entry that cannot be used pauses the recording.
            skip_apps: AppList::new(&settings.skip_apps).0,
            limits: worker::limits(settings),
            max_clip_bytes: worker::max_clip_bytes(settings),
        }
    }

    /// Whether a clip of so many bytes from another computer can stay. One that takes more than all of
    /// them together may would go again at once.
    fn have_room_for(&self, size: usize) -> bool {
        let size = size as u64;
        size <= self.max_clip_bytes && !self.limits.is_too_much_received(1, size)
    }

    /// Whether a clip of the history would not be recorded today, as far as the history still knows
    /// what that goes by. It keeps no title of the window and no address.
    fn hold(&self, clip: &Capture, apps: &[App]) -> bool {
        let text = text_of(clip, |file| file.as_os_str());
        let is_left_out = |app: &App| {
            let is_refused = |text: &String| !self.recording.rules().allows_text(text, app);
            self.skip_apps.has(app) || text.as_ref().is_some_and(is_refused)
        };
        self.recording.is_paused() || apps.iter().any(is_left_out)
    }

    /// For a clip from another computer. With what the person hears, if there is more to say than that
    /// it was a rule.
    fn judge(&self, clip: &Capture) -> Result<(), Option<String>> {
        if self.recording.is_paused() {
            return Err(self.recording.problem());
        }
        // The folder is ours, and says nothing about the files.
        let text = text_of(clip, |file| file.file_name().unwrap_or_default());
        text.map_or(Ok(()), |text| self.recording.judge_text(&text))
    }
}

/// What the rules for text go by: the text, or what the files are called.
fn text_of(clip: &Capture, called: impl Fn(&Path) -> &OsStr) -> Option<String> {
    let text = if clip.kind() == Kind::Files {
        let files = files_of(&clip.formats);
        let names = files.iter().map(|file| called(file).to_string_lossy());
        names.collect::<Vec<_>>().join("\n")
    } else {
        clip.text()?.to_string()
    };
    (!is_blank_text(text.as_bytes())).then_some(text)
}

fn files_of(formats: &[Format]) -> Vec<PathBuf> {
    let lists = formats.iter().filter(|f| f.name == "text/uri-list");
    lists.flat_map(|f| files_in(&f.data)).collect()
}

fn files_in(list: &[u8]) -> Vec<PathBuf> {
    let list = String::from_utf8_lossy(list);
    list.lines().filter_map(to_path).collect()
}

/// Only for a clip that arrived, whose files are ours.
fn delete_files(formats: &[Format]) {
    for file in files_of(formats) {
        let _ = fs::remove_file(file);
    }
}

/// What the threads of the connections and of the history ask before they take a clip.
struct Door(Mutex<Inside>);

struct Inside {
    /// Goes up when sync is turned on or off. A clip of an earlier turn is not saved any more.
    turn: u64,
    is_open: bool,
    is_locked: bool,
    is_closed: bool,
    is_paused: bool,
    rules: Arc<Rules>,
    /// The clips that arrived in this turn, the last one at the end.
    arrived: VecDeque<Arrival>,
}

/// What a clip was like when it came, for the case that it is taken back.
#[derive(Clone)]
struct Arrival {
    from: PeerId,
    number: i64,
    until: Instant,
    /// What became of it in the history.
    added: Added,
    hash: [u8; 32],
    files: Vec<ReceivedFile>,
}

/// A file with the hash of what was in it, if it could be read.
#[derive(Clone)]
struct ReceivedFile(PathBuf, Option<blake3::Hash>);

impl ReceivedFile {
    fn new(path: PathBuf) -> ReceivedFile {
        let hash = hash_of(&path);
        ReceivedFile(path, hash)
    }

    fn is_as_it_came(&self) -> bool {
        self.1.is_some() && hash_of(&self.0) == self.1
    }
}

/// Whether another clip or a buffer has one of these files, for example because the person copied it
/// from the folder.
fn is_in_another(store: &Store, id: ClipId, files: &[ReceivedFile]) -> Result<bool, Error> {
    if files.is_empty() {
        return Ok(false);
    }
    let others = store.other_file_lists(id)?;
    let mut others = others.iter().flat_map(|list| files_in(list));
    // Windows and macOS do not tell the case of letters apart.
    let is_same = |a: &Path, b: &Path| a.as_os_str().eq_ignore_ascii_case(b);
    Ok(others.any(|other| {
        files
            .iter()
            .any(|ReceivedFile(file, _)| is_same(file, &other))
    }))
}

/// Whether the person has copied the same thing into a buffer.
fn is_in_a_buffer(store: &Store, hash: &[u8; 32]) -> Result<bool, Error> {
    for slot in 1..=3 {
        if has_hash(store.buffer(slot)?, hash) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn has_hash(formats: Vec<Format>, hash: &[u8; 32]) -> bool {
    let clip = Capture {
        formats,
        source_app: None,
        at: 0,
        origin: Origin::default(),
    };
    clip.hash() == *hash
}

fn hash_of(file: &Path) -> Option<blake3::Hash> {
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(fs::File::open(file).ok()?).ok()?;
    Some(hasher.finalize())
}

impl Door {
    fn new(rules: Rules) -> Door {
        Door(Mutex::new(Inside {
            turn: 0,
            is_open: false,
            is_locked: false,
            is_closed: false,
            is_paused: false,
            rules: Arc::new(rules),
            arrived: VecDeque::new(),
        }))
    }

    fn inside(&self) -> MutexGuard<'_, Inside> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn turn(&self, on: bool) -> u64 {
        let mut inside = self.inside();
        inside.arrived.clear();
        inside.turn += 1;
        inside.is_open = on;
        inside.turn
    }

    fn is_turn(&self, turn: u64) -> bool {
        self.inside().turn == turn
    }

    fn rules(&self) -> Arc<Rules> {
        self.inside().rules.clone()
    }

    /// The rules, if a clip is taken now. One that is taken back does not have to wait for the end of a
    /// pause.
    fn open(&self, turn: u64, takes_back: bool) -> Option<Arc<Rules>> {
        let inside = self.inside();
        let has_history = !inside.is_locked && !inside.is_closed;
        let is_open = inside.is_open && has_history && (takes_back || !inside.is_paused);
        (is_open && inside.turn == turn).then(|| inside.rules.clone())
    }

    fn remember(&self, arrival: Arrival) {
        let mut inside = self.inside();
        inside.arrived.push_back(arrival);
        if inside.arrived.len() > MOST_KNOWN {
            inside.arrived.pop_front();
        }
    }

    /// This clip came from that computer too, so none of the others can take it back any more.
    fn forget_others(&self, id: ClipId, from: PeerId) {
        self.inside().arrived.retain(|one| {
            let (Added::New(clip) | Added::Moved(clip) | Added::Restored(clip)) = one.added else {
                return true;
            };
            clip != id || one.from == from
        });
    }

    /// In another history the same numbers stand for other clips.
    fn forget_arrived(&self) {
        self.inside().arrived.clear();
    }

    fn arrived(&self, from: PeerId, number: i64) -> Option<Arrival> {
        let inside = self.inside();
        let mut arrived = inside.arrived.iter().rev();
        let it = arrived.find(|one| (one.from, one.number) == (from, number))?;
        (Instant::now() < it.until).then(|| it.clone())
    }
}

/// Takes what arrives, on the threads of the connections.
#[derive(Clone)]
struct Taker {
    door: Arc<Door>,
    turn: u64,
    peers: Peers,
    jobs: Sender<Job>,
    post: Post,
}

impl Taker {
    fn listen(&self, port: u16, folder: &Path) -> Option<Listener> {
        let until = Instant::now() + PORT_WAIT;
        loop {
            let taker = self.clone();
            let on = move |got| taker.take(got);
            match sync_net::listen(port, self.peers.clone(), folder.to_path_buf(), on) {
                Ok(listener) => return Some(listener),
                Err(_) if self.door.is_turn(self.turn) && Instant::now() < until => {
                    thread::sleep(TRY_AGAIN);
                }
                Err(_) => return None,
            }
        }
    }

    /// Whether it is taken. If not, the sender hears that it was refused.
    fn take(&self, got: Received) -> bool {
        let from = got.from;
        let (clip, number) = match got.what {
            What::Clip(clip, number) => (Some(clip), number),
            What::TakenBack(number) => (None, Some(number)),
            What::Refused(why) => {
                (self.post)(Box::new(move |view| refused(view, from, why)));
                return false;
            }
        };
        let (answer, answered) = mpsc::channel();
        let mut arrived = Arrived {
            from,
            turn: self.turn,
            number,
            clip,
            files: Vec::new(),
            peers: self.peers.clone(),
            door: self.door.clone(),
            answer,
        };
        let Some(rules) = self.door.open(self.turn, arrived.takes_back()) else {
            arrived.delete_files();
            return false;
        };
        let judged = arrived.clip.as_ref().map_or(Ok(()), |c| rules.judge(c));
        if let Err(why) = judged {
            arrived.delete_files();
            (self.post)(Box::new(move |view| left_out(view, from, why)));
            return false;
        }
        if !rules.have_room_for(arrived.size()) {
            arrived.delete_files();
            (self.post)(Box::new(move |view| too_large(view, from)));
            return false;
        }
        arrived.note_files();
        let takes_back = arrived.takes_back();
        match self.jobs.send(Job::Received(Box::new(arrived))) {
            // The sender only believes that the clip is gone once it is.
            Ok(()) if takes_back => answered.recv_timeout(HISTORY_ANSWERS).unwrap_or(false),
            Ok(()) => true,
            Err(mpsc::SendError(job)) => {
                if let Job::Received(arrived) = job {
                    arrived.delete_files();
                }
                false
            }
        }
    }
}

/// A clip from another computer on its way into the history, or one that it takes back.
pub struct Arrived {
    from: PeerId,
    turn: u64,
    /// The one that the clip has there.
    number: Option<i64>,
    /// None if it is taken back.
    clip: Option<Capture>,
    files: Vec<ReceivedFile>,
    peers: Peers,
    door: Arc<Door>,
    /// Hears if a clip that is taken back is gone by now.
    answer: Sender<bool>,
}

impl Arrived {
    pub(crate) fn size(&self) -> usize {
        let formats = self.clip.iter().flat_map(|clip| &clip.formats);
        formats.map(|f| f.data.len()).sum()
    }

    pub(crate) fn takes_back(&self) -> bool {
        self.clip.is_none()
    }

    /// Reads each of them, so not on the thread of the history.
    fn note_files(&mut self) {
        let files = self.clip.iter().flat_map(|clip| files_of(&clip.formats));
        self.files = files.map(ReceivedFile::new).collect();
    }

    pub(crate) fn delete_files(&self) {
        if let Some(clip) = &self.clip {
            delete_files(&clip.formats);
        }
    }

    /// Waits up to two seconds if another program writes, and then it can be tried again.
    pub(crate) fn settle(&self, store: &mut Store) -> Result<Call, Error> {
        let Some(clip) = &self.clip else {
            // Nobody may wait for it any more.
            let _ = self.answer.send(self.delete(store)?);
            return Ok(Box::new(|view| view.follow(crate::screens::News::Clips)));
        };
        // Both can have changed since it came.
        let kinds = self.peers.switches(&self.from).receive;
        if !self.door.is_turn(self.turn) || !kinds.holds(clip.kind()) {
            self.delete_files();
            return Ok(Box::new(|_| {}));
        }
        let from = self.from;
        let added = if self.door.rules().have_room_for(self.size()) {
            store.add_received(clip, &from.to_string())?
        } else {
            Added::TooLarge
        };
        Ok(match added {
            Added::New(id) | Added::Moved(id) | Added::Restored(id) => {
                self.door.forget_others(id, from);
                if let Some(number) = self.number {
                    self.door.remember(Arrival {
                        from,
                        number,
                        until: Instant::now() + TAKE_BACK_WITHIN,
                        added,
                        hash: clip.hash(),
                        files: self.files.clone(),
                    });
                }
                let kind = clip.kind();
                Box::new(move |view| kept(view, from, kind))
            }
            Added::TooLarge => {
                self.delete_files();
                Box::new(move |view| too_large(view, from))
            }
        })
    }

    /// Whether nothing is left here of what came with this number. What the person has made of it
    /// since is theirs, also in a buffer, and of a number that is not known nobody can say it.
    fn delete(&self, store: &mut Store) -> Result<bool, Error> {
        let it = self.number.and_then(|n| self.door.arrived(self.from, n));
        let Some(it) = it else { return Ok(false) };
        let is_gone = match it.added {
            // Of a clip that the person had deleted before nothing has come back with it.
            Added::New(id) | Added::Restored(id) => {
                if !it.files.iter().all(ReceivedFile::is_as_it_came)
                    || is_in_another(store, id, &it.files)?
                    || !store.take_back(id, &it.hash, &self.from.to_string())?
                {
                    return Ok(false);
                }
                let mut all_gone = true;
                for ReceivedFile(path, _) in &it.files {
                    all_gone &= fs::remove_file(path).is_ok();
                }
                all_gone
            }
            // It was here before, so it has brought nothing.
            Added::Moved(_) | Added::TooLarge => return Ok(true),
        };
        Ok(is_gone && !is_in_a_buffer(store, &it.hash)?)
    }

    /// It could not be saved, or not deleted.
    pub(crate) fn lost(self, why: &str) -> Call {
        self.delete_files();
        let (from, why) = (self.from, why.to_string());
        let (cause, key) = if self.takes_back() {
            (Cause::NotTakenBack, "sync.notice.not-deleted")
        } else {
            (Cause::Sync, "sync.notice.not-kept")
        };
        Box::new(move |view| {
            let name = name_of(view, &from);
            let text = view.lang().say(key, &[("name", &name), ("why", &why)]);
            view.tell(cause, &text);
        })
    }
}

/// What does not work now, for the status screen.
pub(crate) fn faults(view: &View) -> Vec<Fault> {
    let run = &view.sync;
    if run.state.get() == State::Broken {
        let (id, sentence) = ("not-started".into(), run.trouble());
        return vec![Fault { id, sentence }];
    }
    let faults = |peers| run.with_reach(|reach| reach.faults(&view.lang(), &peers, now()));
    run.peers().map(faults).unwrap_or_default()
}

fn name_of(view: &View, id: &PeerId) -> String {
    let (lang, run) = (view.lang(), &view.sync);
    let peers = run.peers.borrow();
    let name = peers
        .as_ref()
        .and_then(|peers| sync_view::name_of(&lang, peers, id));
    name.or_else(|| run.names.borrow().get(id).cloned())
        .unwrap_or_else(|| lang.say("sync.nameless", &[]))
}

/// Runs `work` with what it needs to put the news of a computer into words.
fn in_words<T>(
    view: &View,
    work: impl FnOnce(&mut Reach, &Lang, &Peers) -> Option<T>,
) -> Option<T> {
    let peers = view.sync.peers.borrow().clone()?;
    work(&mut view.sync.reach.borrow_mut(), &view.lang(), &peers)
}

fn kept(view: &Rc<View>, from: PeerId, kind: Kind) {
    in_words(view, |reach, lang, peers| {
        reach.received(lang, peers, &from, Ok(kind), now())
    });
    view.follow(crate::screens::News::Clips);
    screen::refresh(view);
}

fn too_large(view: &Rc<View>, from: PeerId) {
    let said = in_words(view, |reach, lang, peers| {
        reach.too_large(lang, peers, &from, now())
    });
    not_kept(view, said, false);
}

fn refused(view: &Rc<View>, from: PeerId, why: Refusal) {
    let said = in_words(view, |reach, lang, peers| {
        reach.received(lang, peers, &from, Err(why), now())
    });
    let folder = sync_view::open_folder_button(&view.lang(), why).is_some();
    not_kept(view, said, folder);
}

/// The person hears it, since the other computer learns only that the clip was refused.
fn not_kept(view: &Rc<View>, said: Option<String>, folder: bool) {
    if let Some(text) = said {
        view.tell(Cause::Sync, &text);
        view.sync.notice.replace(Notice { text, folder });
    }
    screen::refresh(view);
}

/// Said each time, as for a copy that a rule leaves out.
fn left_out(view: &Rc<View>, from: PeerId, why: Option<String>) {
    let (lang, name) = (view.lang(), name_of(view, &from));
    let text = match why {
        Some(why) => lang.say("sync.notice.left-out-as", &[("name", &name), ("why", &why)]),
        None => lang.say("sync.notice.left-out", &[("name", &name)]),
    };
    view.tell(Cause::Sync, &text);
    let folder = false;
    view.sync.notice.replace(Notice { text, folder });
    screen::refresh(view);
}

/// All that can have made a copy.
fn apps_of(sources: &[Source]) -> Vec<App> {
    let mut apps = Vec::new();
    for source in sources {
        apps.push(App {
            program: source.program.clone(),
            path: source.path.clone(),
        });
        if source.front != App::default() {
            apps.push(source.front.clone());
        }
    }
    apps
}

/// For the history, once it has a copy and while sync is on. If scripts `failed` on it, or if it is
/// `uncleaned`, it goes only by hand, and what was said of that is said again with this.
pub(crate) fn copied(
    clip: ClipId,
    made_by: &[Source],
    failed: Option<Report>,
    uncleaned: Option<String>,
) -> Call {
    let made_by = made_by.to_vec();
    Box::new(move |view| {
        wait_for_a_mark(view, clip);
        let Some(peers) = view.sync.peers() else {
            return;
        };
        for machine in sync_view::others(&peers) {
            if machine.switches.every_copy {
                let copy = Parcel {
                    clip,
                    made_by: Some(made_by.clone()),
                    unchecked: failed.is_some() || uncleaned.is_some(),
                    batch: None,
                };
                view.sync.queue_copy(machine.id, copy);
                next(view, machine.id);
            }
        }
        let failed = failed.filter(|said| !said.0.is_empty());
        let failed = failed.map(|said| (Cause::Script, said.sentence(&view.lang())));
        let uncleaned = uncleaned.map(|said| (Cause::CopyLeftOut, said));
        let said: Vec<_> = failed.into_iter().chain(uncleaned).collect();
        if !said.is_empty() {
            tell_not_sent(view, clip, made_by, said);
        }
    })
}

/// Not of a copy that would have stayed here anyway.
fn tell_not_sent(view: &Rc<View>, clip: ClipId, made_by: Vec<Source>, said: Vec<(Cause, String)>) {
    let Some(peers) = view.sync.peers() else {
        return;
    };
    let door = view.sync.door.clone();
    let checked = Parcel {
        clip,
        made_by: Some(made_by),
        unchecked: false,
        batch: None,
    };
    view.send(Job::Read(Box::new(move |store| {
        let found = store.and_then(|store| read(store, &checked, &door.rules()).ok());
        let goes = |clip: &Outgoing| {
            sync_view::others(&peers).any(|one| allowed(&one.switches, clip).is_ok())
        };
        if !matches!(found, Some(Found::Clip(clip)) if goes(&clip)) {
            return Box::new(|_| {});
        }
        Box::new(move |view| {
            let not_sent = Said::NotSent.sentence(&view.lang());
            for (cause, said) in said {
                view.tell(cause, &format!("{said} {not_sent}"));
            }
        })
    })));
}

fn wait_for_a_mark(view: &Rc<View>, clip: ClipId) {
    let number = view.sync.next_number();
    view.sync.young.borrow_mut().insert(clip, number);
    go_after(view, clip, number, SEND_AFTER);
}

fn go_after(view: &Rc<View>, clip: ClipId, number: u64, wait: Duration) {
    let view = Rc::downgrade(view);
    Timer::single_shot(wait, move || {
        let Some(view) = view.upgrade() else { return };
        // A pause has begun meanwhile, and with it the clipboard is asked in another way.
        if view.clipboard.looks_for_a_mark() {
            return go_after(&view, clip, number, LOOK_AGAIN);
        }
        // Of several steps of one copy the last one counts.
        let mut young = view.sync.young.borrow_mut();
        if young.get(&clip) != Some(&number) {
            return;
        }
        young.remove(&clip);
        drop(young);
        for (to, number) in view.sync.not_out(|one| one.clip == clip) {
            look(&view, to, number);
        }
    });
}

/// Sends these clips to one computer, because the person chose both. The number is for `cancel` and for
/// `screens::sync::sent`.
pub(crate) fn send_by_hand(view: &Rc<View>, to: PeerId, clips: &[ClipId]) -> u64 {
    let run = &view.sync;
    let number = run.next_number();
    let total = clips.len() as u64;
    run.batches.borrow_mut().insert(
        number,
        Batch {
            to,
            total,
            sent: 0,
            left: total,
            kind: Kind::Other,
            error: None,
        },
    );
    for clip in clips {
        let parcel = Parcel {
            clip: *clip,
            made_by: None,
            unchecked: false,
            batch: Some(number),
        };
        run.queue(to, parcel);
    }
    next(view, to);
    number
}

impl Going {
    fn stop(&mut self, why: WhyNot) {
        self.why = Some(why);
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl SyncRun {
    fn queue(&self, to: PeerId, parcel: Parcel) {
        let mut lines = self.lines.borrow_mut();
        lines.entry(to).or_default().waiting.push_back(parcel);
    }

    /// A program can take several steps for one copy. It goes once, but any of the apps can be the one
    /// that is never sent, and any of the steps can say that the copy stays here. It is the same
    /// clip each time, so of the scripts the last run counts.
    fn queue_copy(&self, to: PeerId, mut copy: Parcel) {
        let mut lines = self.lines.borrow_mut();
        let line = lines.entry(to).or_default();
        let clip = copy.clip;
        let is_same = |parcel: &Parcel| parcel.batch.is_none() && parcel.clip == clip;
        let going = line
            .going
            .take_if(|g| g.out.is_none() && is_same(&g.parcel));
        line.waiting.extend(going.map(|going| going.parcel));
        line.waiting.retain(|parcel| {
            let is_same = is_same(parcel);
            if is_same && let Some(made_by) = &mut copy.made_by {
                made_by.extend(parcel.made_by.iter().flatten().cloned());
            }
            !is_same
        });
        line.waiting.push_back(copy);
    }

    /// Those that are next for their computer and have not left the history, with their numbers.
    fn not_out(&self, is_meant: impl Fn(&Parcel) -> bool) -> Vec<(PeerId, u64)> {
        let lines = self.lines.borrow();
        let next = lines.iter().filter_map(|(to, line)| {
            let next = line.going.as_ref().filter(|next| next.out.is_none())?;
            is_meant(&next.parcel).then_some((*to, next.number))
        });
        next.collect()
    }

    /// Does something with the clip that is on its way, if it is still the one of this number.
    fn going<T>(&self, to: &PeerId, number: u64, work: impl FnOnce(&mut Going) -> T) -> Option<T> {
        let mut lines = self.lines.borrow_mut();
        let going = lines.get_mut(to)?.going.as_mut()?;
        (going.number == number).then(|| work(going))
    }

    fn stop_going(&self, to: &PeerId, number: u64, why: WhyNot) {
        self.going(to, number, |going| going.stop(why));
    }

    fn drop_waiting(&self, to: &PeerId, is_meant: impl Fn(&Parcel) -> bool) -> u64 {
        let mut lines = self.lines.borrow_mut();
        let Some(line) = lines.get_mut(to) else {
            return 0;
        };
        let before = line.waiting.len();
        line.waiting.retain(|parcel| !is_meant(parcel));
        (before - line.waiting.len()) as u64
    }
}

/// The next clip for this computer, if none is on its way.
fn next(view: &Rc<View>, to: PeerId) {
    let run = &view.sync;
    let number = {
        let mut lines = run.lines.borrow_mut();
        let Some(line) = lines.get_mut(&to) else {
            return;
        };
        if line.going.is_some() {
            return;
        }
        let Some(parcel) = line.waiting.pop_front() else {
            lines.remove(&to);
            return;
        };
        let number = run.next_number();
        line.going = Some(Going {
            number,
            parcel,
            cancel: Arc::default(),
            out: None,
            why: None,
        });
        number
    };
    look(view, to, number);
}

/// Reads the clip right before it goes, since by now it can be gone, or it can be left out. One that a
/// mark can still come for is looked at again after its wait.
fn look(view: &Rc<View>, to: PeerId, number: u64) {
    let run = &view.sync;
    let Some(parcel) = run.going(&to, number, |going| going.parcel.clone()) else {
        return;
    };
    if run.young.borrow().contains_key(&parcel.clip) {
        return;
    }
    let (clip, door) = (parcel.clip, run.door.clone());
    let look = Box::new(move |store: Option<&Store>| -> Call {
        let found = store.map(|store| read(store, &parcel, &door.rules()));
        let found = match found {
            Some(Ok(found)) => found,
            _ => Found::No(WhyNot::NotRead),
        };
        Box::new(move |view| set_out(view, to, number, found))
    });
    view.send(Job::Leave(clip, look));
}

/// The history or the rules have changed. A clip can wait for the other computer to answer for a
/// while, and it does not go if it would not be sent any more. `sync_net` sees by itself when a switch
/// or the list of the apps that are never sent changes.
pub(crate) fn look_again(view: &View) {
    let Some(peers) = view.sync.peers() else {
        return;
    };
    for (to, line) in view.sync.lines.borrow().iter() {
        let going = line.going.as_ref();
        let Some(going) = going.filter(|going| going.out.is_some()) else {
            continue;
        };
        let (to, number, parcel) = (*to, going.number, going.parcel.clone());
        let (clip, door, peers) = (parcel.clip, view.sync.door.clone(), peers.clone());
        let look = Box::new(move |store: Option<&Store>| -> Call {
            let found = store.and_then(|store| read(store, &parcel, &door.rules()).ok());
            let why = match found {
                Some(Found::Clip(clip)) => allowed(&peers.switches(&to), &clip).err(),
                Some(Found::No(why)) => Some(why),
                None => Some(WhyNot::NotRead),
            };
            Box::new(move |view| {
                if let Some(why) = why {
                    view.sync.stop_going(&to, number, why);
                }
            })
        });
        view.send(Job::Leave(clip, look));
    }
}

enum Found {
    Clip(Box<Outgoing>),
    No(WhyNot),
}

fn read(store: &Store, parcel: &Parcel, rules: &Rules) -> Result<Found, Error> {
    let row = store.row(parcel.clip)?;
    let details = store.details(parcel.clip)?;
    let Some((row, details)) = row.zip(details) else {
        return Ok(Found::No(WhyNot::NotRead));
    };
    let named = row.source_app.as_deref();
    let apps = match &parcel.made_by {
        // The person can still send it.
        Some(made_by) if parcel.unchecked || made_by.iter().any(|one| one.stays_here) => {
            return Ok(Found::No(WhyNot::OnlyByHand));
        }
        Some(made_by) => {
            let mut apps = apps_of(made_by);
            // A cleaned copy can have become a clip that was here, and that still has what another app
            // had copied.
            let is_named = |one| source_app(one, cfg!(target_os = "macos")).as_deref() == named;
            if !made_by.iter().any(is_named) {
                apps.push(app_in_history(named));
            }
            apps
        }
        None => vec![app_in_history(named)],
    };
    let clip = Capture {
        formats: store.formats(parcel.clip)?,
        source_app: row.source_app,
        at: row.used_at,
        origin: Origin::default(),
    };
    if rules.hold(&clip, &apps) {
        return Ok(Found::No(WhyNot::Rule));
    }
    Ok(Found::Clip(Box::new(Outgoing {
        clip,
        apps,
        // It gets one when it goes.
        number: 0,
        wipe: details.wipe_after_paste,
        expires: details.expires_at.is_some(),
        received: details.received_from.is_some(),
        by_hand: parcel.batch.is_some(),
    })))
}

fn set_out(view: &Rc<View>, to: PeerId, number: u64, found: Found) {
    let run = &view.sync;
    // It can have been copied again since it was read, and two looks can have been under way.
    let waits = |going: &mut Going| {
        let clip = going.parcel.clip;
        (going.out.is_none() && !run.young.borrow().contains_key(&clip)).then_some(clip)
    };
    let Some(Some(clip)) = run.going(&to, number, waits) else {
        return;
    };
    let mut outgoing = match found {
        Found::Clip(outgoing) => *outgoing,
        Found::No(why) => {
            let result = Err(SendError::NotAllowed(why));
            return ended(view, to, number, Kind::Other, result);
        }
    };
    let Some(peers) = run.peers() else { return };
    outgoing.number = run.number_to_send();
    let sent_as = outgoing.number;
    let Some(cancel) = run.going(&to, number, |going| {
        going.out = Some(sent_as);
        going.cancel.clone()
    }) else {
        return;
    };
    let mut there = run.there.borrow_mut();
    there.push_back(Sent {
        clip,
        to,
        ended: None,
        unwanted: false,
        number: sent_as,
    });
    if there.len() > MOST_KNOWN {
        there.pop_front();
    }
    drop(there);
    let kind = outgoing.clip.kind();
    let post = view.post.clone();
    sync_net::send(&peers, &to, outgoing, cancel, move |(result, began)| {
        post(Box::new(move |view| {
            look_after(view, sent_as, began);
            ended(view, to, number, kind, result);
        }));
    });
}

/// If some of a clip went out, it may have arrived, even if the answer was lost.
fn look_after(view: &Rc<View>, number: i64, began: bool) {
    let mut there = view.sync.there.borrow_mut();
    let Some(at) = there.iter().position(|sent| sent.number == number) else {
        return;
    };
    if began && !there[at].unwanted {
        there[at].ended = Some(Instant::now());
        return;
    }
    let sent = there.remove(at);
    drop(there);
    if let Some(sent) = sent.filter(|_| began) {
        take_back(view, sent);
    }
}

fn ended(view: &Rc<View>, to: PeerId, number: u64, kind: Kind, result: Result<(), SendError>) {
    let run = &view.sync;
    let going = run.going(&to, number, |going| (going.parcel.batch, going.why));
    let Some((batch, why)) = going else { return };
    let result = match (result, why) {
        (Err(SendError::Cancelled), Some(why)) => Err(SendError::NotAllowed(why)),
        (result, _) => result,
    };
    if let Some(line) = run.lines.borrow_mut().get_mut(&to) {
        line.going = None;
    }
    if let Some(batch) = batch {
        step(view, batch, kind, result);
    } else {
        // Nobody chose these, so they only go into the status and onto the screen for sync.
        if result.is_err_and(|e| e != SendError::Cancelled && sync_view::stops_the_rest(&e)) {
            run.drop_waiting(&to, |parcel| parcel.batch.is_none());
        }
        if let Some(text) = reached(view, to, kind, &result) {
            let folder = false;
            run.notice.replace(Notice { text, folder });
        }
        screen::refresh(view);
    }
    next(view, to);
}

fn reached(view: &View, to: PeerId, kind: Kind, result: &Result<(), SendError>) -> Option<String> {
    in_words(view, |reach, lang, peers| {
        reach.sent(lang, peers, &to, kind, result, now())
    })
}

/// One clip of those that the person sent has come to its end.
fn step(view: &Rc<View>, number: u64, kind: Kind, result: Result<(), SendError>) {
    let to = {
        let mut batches = view.sync.batches.borrow_mut();
        let Some(batch) = batches.get_mut(&number) else {
            return;
        };
        batch.left = batch.left.saturating_sub(1);
        match result {
            Ok(()) => {
                batch.sent += 1;
                batch.kind = kind;
            }
            Err(e) => {
                batch.error.get_or_insert((e, kind));
                if sync_view::stops_the_rest(&e) {
                    batch.left = 0;
                }
            }
        }
        batch.to
    };
    finish(view, to, number);
}

fn finish(view: &Rc<View>, to: PeerId, number: u64) {
    let run = &view.sync;
    let batch = {
        let mut batches = run.batches.borrow_mut();
        if batches.get(&number).is_none_or(|batch| batch.left > 0) {
            return;
        }
        batches.remove(&number)
    };
    let Some(batch) = batch else { return };
    run.drop_waiting(&to, |parcel| parcel.batch == Some(number));
    let (result, kind) = match batch.error {
        Some((e, kind)) => (Err(e), kind),
        None => (Ok(()), batch.kind),
    };
    // The whole of it is said below.
    reached(view, to, kind, &result);
    let error = result.err();
    let said = in_words(view, |_, lang, peers| {
        sync_view::sent_by_hand(lang, peers, &to, batch.sent, batch.total, error.as_ref())
    });
    screen::sent(view, number, said);
}

/// Stops what the person sent. `screens::sync::sent` hears of the end.
pub(crate) fn cancel(view: &Rc<View>, number: u64) {
    let run = &view.sync;
    let to = run.batches.borrow().get(&number).map(|batch| batch.to);
    let Some(to) = to else { return };
    let dropped = run.drop_waiting(&to, |parcel| parcel.batch == Some(number));
    if let Some(batch) = run.batches.borrow_mut().get_mut(&number) {
        batch.left -= dropped;
        if dropped > 0 {
            batch
                .error
                .get_or_insert((SendError::Cancelled, Kind::Other));
        }
    }
    let going = run.lines.borrow().get(&to).and_then(|line| {
        let going = line.going.as_ref()?;
        let is_ours = going.parcel.batch == Some(number);
        is_ours.then(|| (going.number, going.out.is_some(), going.cancel.clone()))
    });
    match going {
        // `ended` follows once the connection is closed.
        Some((_, true, cancel)) => cancel.store(true, Ordering::Relaxed),
        Some((going, false, _)) => {
            ended(view, to, going, Kind::Other, Err(SendError::Cancelled));
        }
        None => finish(view, to, number),
    }
}

/// For the history: these copies turned out to be private after they had been saved, with when their
/// first step was made. None of them goes anywhere now, and the computers that have got one delete it
/// again. What was sent before that copy stays there. This comes also while sync is off, for what went
/// out before.
pub(crate) fn taken_back(clips: Vec<(ClipId, Instant)>) -> Call {
    Box::new(move |view| {
        let run = &view.sync;
        let is_one = |clip: ClipId| clips.iter().any(|(one, _)| *one == clip);
        for line in run.lines.borrow_mut().values_mut() {
            let going = line.going.as_mut();
            if let Some(going) = going.filter(|going| is_one(going.parcel.clip)) {
                going.stop(WhyNot::NotRead);
            }
        }
        keep_here(view, |one| is_one(one.clip));
        let mut back = Vec::new();
        run.there.borrow_mut().retain_mut(|sent| {
            let Some(ended) = sent.ended else {
                sent.unwanted |= is_one(sent.clip);
                return true;
            };
            let mut clips = clips.iter();
            let is_marked = clips.any(|(clip, since)| *clip == sent.clip && ended >= *since);
            back.extend(is_marked.then_some(*sent));
            !is_marked
        });
        for sent in back {
            take_back(view, sent);
        }
    })
}

/// For the history, right before it closes: what comes after can be another one, where the same numbers
/// stand for other clips.
pub(crate) fn history_closed() -> Call {
    Box::new(|view| {
        let run = &view.sync;
        run.young.take();
        run.door.forget_arrived();
        for going in run.lines.borrow().values().filter_map(|l| l.going.as_ref()) {
            going.cancel.store(true, Ordering::Relaxed);
        }
        keep_here(view, |_| true);
    })
}

/// For the history: nobody knows whether these copies are private. The person can still send them.
pub(crate) fn mark_not_known(clips: Vec<(ClipId, Vec<Source>)>) -> Call {
    Box::new(move |view| {
        for (clip, made_by) in clips {
            // Of one that stays here anyway the person has heard already.
            let is_it = |one: &Parcel| one.clip == clip && one.batch.is_none() && !one.unchecked;
            if keep_here(view, is_it) {
                let said = view.lang().say("copy.mark-not-known", &[]);
                tell_not_sent(view, clip, made_by, vec![(Cause::CopyLeftOut, said)]);
            }
        }
    })
}

/// Nothing of these clips has gone out yet, and nothing will. Says whether there were any.
fn keep_here(view: &Rc<View>, is_meant: impl Fn(&Parcel) -> bool) -> bool {
    let going = view.sync.not_out(&is_meant);
    let mut waiting = Vec::new();
    let mut any = !going.is_empty();
    for line in view.sync.lines.borrow_mut().values_mut() {
        line.waiting.retain(|parcel| {
            let stays = is_meant(parcel);
            if stays {
                waiting.extend(parcel.batch);
            }
            any |= stays;
            !stays
        });
    }
    let gone = Err(SendError::NotAllowed(WhyNot::NotRead));
    for batch in waiting {
        step(view, batch, Kind::Other, gone);
    }
    for (to, number) in going {
        ended(view, to, number, Kind::Other, gone);
    }
    any
}

fn take_back(view: &Rc<View>, sent: Sent) {
    let from = sent.to;
    // Nothing is opened while sync is off.
    let Some(peers) = view.sync.peers() else {
        return not_taken_back(view, from);
    };
    let post = view.post.clone();
    sync_net::take_back(&peers, &from, sent.number, move |result| {
        if result.is_err() {
            post(Box::new(move |view| not_taken_back(view, from)));
        }
    });
}

/// Names every computer that still has such a copy, since the notice takes the place of the last one.
fn not_taken_back(view: &Rc<View>, from: PeerId) {
    let lang = view.lang();
    let mut still_there = view.sync.still_there.borrow_mut();
    if !still_there.contains(&from) {
        still_there.push(from);
    }
    let names = still_there.iter().map(|id| name_of(view, id));
    let names = names
        .reduce(|first, last| lang.say("status.and", &[("first", &first), ("last", &last)]))
        .unwrap_or_default();
    let text = lang.say("sync.notice.not-taken-back", &[("name", &names)]);
    view.tell(Cause::NotTakenBack, &text);
}

pub(crate) fn rename(view: &Rc<View>, id: PeerId, name: &str) {
    let Some(peers) = view.sync.peers() else {
        return;
    };
    peers.rename(&id, name);
    save(view, peers);
    screen::refresh(view);
}

/// The list goes into its file on the thread for errands, and the person hears if it does not.
fn save(view: &Rc<View>, peers: Peers) {
    let (run, dir, post) = (&view.sync, view.dir.clone(), view.post.clone());
    let _ = run.errand(move |_| tell_if_not_saved(&post, peers.save(&dir)));
    if run.state.get() == State::Off {
        run.end_errands();
    }
}

fn tell_if_not_saved(post: &Post, saved: io::Result<()>) {
    if saved.is_err() {
        post(Box::new(|view| {
            view.tell(Cause::Sync, &sync_view::save_failed(&view.lang()));
        }));
    }
}

/// `set` gets the switches as they are when its turn has come.
pub(crate) fn switch(
    view: &Rc<View>,
    id: PeerId,
    set: impl FnOnce(&mut Switches) + Send + 'static,
) {
    let Some(peers) = view.sync.peers() else {
        return;
    };
    let (dir, post) = (view.dir.clone(), view.post.clone());
    view.sync.later(move |_| {
        let before = peers.switches(&id);
        let mut after = before.clone();
        set(&mut after);
        peers.set_switches(&id, after.clone());
        tell_if_not_saved(&post, peers.save(&dir));
        post(Box::new(move |view| {
            let run = &view.sync;
            run.reach.borrow_mut().switched(&id, &before, &after);
            screen::refresh(view);
        }));
    });
}

/// It leaves the list on the screen once nothing from it can arrive any more.
pub(crate) fn forget(view: &Rc<View>, id: PeerId) {
    let run = &view.sync;
    let Some(peers) = run.peers() else { return };
    // A mark can still come for what went there.
    let name = name_of(view, &id);
    run.names.borrow_mut().insert(id, name);
    // The thread of the clip sees by itself that the computer is gone, but only once it is.
    if let Some(going) = run.lines.borrow_mut().remove(&id).and_then(|l| l.going) {
        going.cancel.store(true, Ordering::Relaxed);
    }
    let batches: Vec<u64> = {
        let mut batches = run.batches.borrow_mut();
        let theirs = batches.extract_if(|_, batch| batch.to == id);
        theirs.map(|(number, _)| number).collect()
    };
    for number in batches {
        screen::sent(view, number, None);
    }
    let (dir, post) = (view.dir.clone(), view.post.clone());
    run.later(move |_| {
        peers.remove(&id);
        tell_if_not_saved(&post, peers.save(&dir));
        post(Box::new(move |view| {
            view.sync.reach.borrow_mut().forget(&id);
            view.sync.still_there.borrow_mut().retain(|one| *one != id);
            screen::refresh(view);
        }));
    });
}

/// What the other computer needs.
pub(crate) struct Shown {
    pub addresses: Vec<Address>,
    pub port: u16,
    pub code: String,
}

/// Opens a port for one computer and makes a code for it. `screens::sync` hears of each step with this
/// number, until it calls `end_offer`.
pub(crate) fn offer(view: &Rc<View>) -> u64 {
    let run = &view.sync;
    let number = run.next_number();
    let Some(peers) = run.peers() else {
        return number;
    };
    if run.is_locked() {
        not_while_locked(view, number);
        return number;
    }
    let post = view.post.clone();
    run.later(move |ports| {
        let code = new_code();
        let connected = {
            let post = post.clone();
            move || post(Box::new(move |view| screen::connected(view, number)))
        };
        let done = {
            let (post, peers) = (post.clone(), peers.clone());
            move |result| {
                post(Box::new(move |view| {
                    paired(view, &peers, number, false, result);
                }));
            }
        };
        // Only one at a time.
        ports.offer.take();
        let offered = sync_net::offer_pair(&peers, &computer_name(), &code, connected, done);
        let shown = offered.map(|listener| {
            let shown = Shown {
                addresses: listener.addresses(),
                port: listener.port(),
                code,
            };
            ports.offer = Some(listener);
            shown
        });
        post(Box::new(move |view| screen::offered(view, number, shown)));
    });
    number
}

pub(crate) fn end_offer(view: &View) {
    view.sync.later(|ports| drop(ports.offer.take()));
}

/// The addresses of this computer, for `screens::sync::own`.
pub(crate) fn ask_own_addresses(view: &View) {
    let post = view.post.clone();
    view.sync.later(move |_| {
        let own = network::addresses().into_iter();
        let own: Vec<IpAddr> = own.map(|one| one.ip.into()).collect();
        post(Box::new(move |view| screen::own(view, own)));
    });
}

/// Pairs with the computer that shows this code. The number is as for `offer`.
pub(crate) fn join(view: &Rc<View>, to: SocketAddr, code: String, cancel: Arc<AtomicBool>) -> u64 {
    let run = &view.sync;
    let number = run.next_number();
    if run.is_locked() {
        not_while_locked(view, number);
    } else if let Some(peers) = run.peers() {
        let post = view.post.clone();
        run.later(move |_| {
            let theirs = peers.clone();
            let done = move |result| {
                post(Box::new(move |view| {
                    paired(view, &theirs, number, true, result);
                }));
            };
            sync_net::join_pair(&peers, &computer_name(), &code, to, cancel, done);
        });
    }
    number
}

/// The page learns the number only after this.
fn not_while_locked(view: &View, number: u64) {
    (view.post)(Box::new(move |view| {
        screen::paired(view, number, None, sync_view::locked_step(&view.lang()));
    }));
}

/// Two that are paired stay so, also if the screen was left or sync was turned off just before.
fn paired(
    view: &Rc<View>,
    peers: &Peers,
    number: u64,
    typed: bool,
    result: Result<PeerId, PairError>,
) {
    let run = &view.sync;
    if let Ok(id) = &result {
        run.reach.borrow_mut().paired(id, now());
        save(view, peers.clone());
    }
    let lang = view.lang();
    let id = result.as_ref().ok().copied();
    let step = if typed {
        sync_view::ended_step(&lang, peers, &result)
    } else {
        sync_view::offer_ended_step(&lang, peers, &result)
    };
    screen::paired(view, number, id, step);
    screen::refresh(view);
}

/// Not as administrator, since the Explorer would get those rights.
pub(crate) fn open_folder(view: &View) {
    if lends_rights() {
        return;
    }
    let folder = std::path::absolute(view.dir.join(RECEIVED));
    let opened = folder
        .map_err(|e| e.to_string())
        .and_then(|folder| hoardling_sys::open::mark(&folder).map_err(|e| e.to_string()));
    if let Err(why) = opened {
        let text = view.lang().say("sync.notice.not-opened", &[("why", &why)]);
        view.tell(Cause::NotDone, &text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Command;
    use crate::commands::{self, Here};
    use crate::desk::{self, App as Hoardling, HOTKEY, PATIENCE, alone};
    use crate::lock_run;
    use crate::palette::Applies;
    use crate::peers::Kinds;
    use crate::scripts::{Scripts, tests::say_yes};
    use crate::settings::{CleanReplace, PatternRule};
    use crate::sync_net::to_uri;
    use crate::{Clips, Condition, MainWindow, Screen, SyncField, SyncPage, SyncSwitch, Syncing};
    use hoardling_core::lock;
    use hoardling_sync::Peer;
    use hoardling_sys::Copied;
    use i_slint_backend_testing::{ElementQuery, mock_elapsed_time};
    use slint::platform::Key;
    use slint::{ComponentHandle, Model};
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::sync::mpsc::Receiver;
    use tempfile::TempDir;

    const ALL: Kinds = Kinds {
        text: true,
        images: true,
        files: true,
    };

    /// Not by a try to connect, which would use the code up and close the port itself.
    fn is_free(port: u16) -> bool {
        TcpListener::bind(("0.0.0.0", port)).is_ok()
    }

    fn here(port: u16) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], port))
    }

    fn turn_on(app: &Hoardling) {
        app.view.sync.port.set(0);
        turn(&app.view, true);
        app.until("the port", |app| app.view.sync.listens().is_some());
    }

    /// Hoardling with sync on and an open window with these clips.
    fn on_with(texts: &[&str]) -> Hoardling {
        let app = Hoardling::open_with(texts);
        turn_on(&app);
        app
    }

    /// Lets the time of the window pass too, which stands still in a test.
    fn until(app: &Hoardling, what: &str, done: impl Fn() -> bool) {
        app.until(what, |_| {
            mock_elapsed_time(Duration::from_millis(20));
            done()
        });
    }

    /// For so long that everything that is on its way would have arrived.
    fn long_after(app: &Hoardling) {
        let end = Instant::now() + 2 * SEND_AFTER;
        until(app, "a long time", || Instant::now() > end);
    }

    /// Copies something with this program. It is too young to be sent until the time of the window
    /// goes on.
    fn copy_from(app: &Hoardling, text: &str, program: &str) {
        let reads = app.fake.reads();
        app.fake
            .copy(desk::capture(text), vec![desk::source(program)]);
        app.view.on_event(hoardling_sys::Event::ClipboardChanged);
        app.until("the copy", |app| {
            let is_listed = app.lines().first().is_some_and(|line| line == text);
            is_listed && app.fake.reads() > reads
        });
    }

    fn copy(app: &Hoardling, text: &str) {
        copy_from(app, text, "notepad.exe");
    }

    /// Until the page on the screen takes an answer.
    fn rest(app: &Hoardling) {
        for _ in 0..3 {
            // Asking for the elements builds them, as drawing them does.
            ElementQuery::from_root(&app.window()).find_all();
            mock_elapsed_time(Duration::from_millis(5));
        }
        mock_elapsed_time(Duration::from_millis(600));
    }

    fn page(app: &Hoardling, at: SyncPage) -> MainWindow {
        until(app, &format!("the page {at:?}"), || {
            let window = app.window();
            app.view.shown() == Screen::Sync && window.global::<Syncing>().get_page() == at
        });
        rest(app);
        app.window()
    }

    fn message(app: &Hoardling) -> String {
        let window = page(app, SyncPage::Message);
        window.global::<Syncing>().get_message().into()
    }

    fn footer(app: &Hoardling) -> String {
        app.window().get_notice().into()
    }

    /// Adds a computer that gets all kinds, and every copy if that is wanted.
    fn add(app: &Hoardling, name: &str, public: [u8; 32], port: u16, every_copy: bool) -> PeerId {
        let peers = app.view.sync.peers().unwrap();
        let name = name.to_string();
        let id = peers.add(Peer { name, public }, here(port));
        let mut all = Switches::default();
        (all.send, all.receive, all.every_copy) = (ALL, ALL, every_copy);
        peers.set_switches(&id, all);
        id
    }

    /// Another computer that is paired with this one.
    struct Other {
        _dir: TempDir,
        peers: Peers,
        _listener: Listener,
        got: Receiver<Received>,
        texts: RefCell<Vec<String>>,
        /// The clips by the number that they have here, and those that were taken back.
        numbers: RefCell<Vec<i64>>,
        back: RefCell<Vec<i64>>,
        id: PeerId,
        us: PeerId,
    }

    impl Other {
        fn of(app: &Hoardling, name: &str, every_copy: bool) -> Other {
            let dir = tempfile::tempdir().unwrap();
            let peers = Peers::load(&dir.path().join("data"), Some(&[])).unwrap();
            let (tell, got) = mpsc::channel();
            let on = move |got| tell.send(got).is_ok();
            let folder = dir.path().join("in");
            let listener = sync_net::listen(0, peers.clone(), folder, on).unwrap();
            let public = peers.identity().public();
            let id = add(app, name, public, listener.port(), every_copy);
            let ours = app.view.sync.peers().unwrap();
            let public = ours.identity().public();
            let name = "This one".to_string();
            let us = peers.add(
                Peer { name, public },
                here(app.view.sync.listens().unwrap()),
            );
            let mut all = Switches::default();
            (all.send, all.receive) = (ALL, ALL);
            peers.set_switches(&us, all);
            Other {
                _dir: dir,
                peers,
                _listener: listener,
                got,
                texts: RefCell::default(),
                numbers: RefCell::default(),
                back: RefCell::default(),
                id,
                us,
            }
        }

        /// What it has got so far.
        fn texts(&self) -> Vec<String> {
            for got in self.got.try_iter() {
                match got.what {
                    What::Clip(clip, number) => {
                        self.texts.borrow_mut().push(clip.text().unwrap().into());
                        self.numbers.borrow_mut().extend(number);
                    }
                    What::TakenBack(number) => self.back.borrow_mut().push(number),
                    What::Refused(why) => panic!("{why}"),
                }
            }
            self.texts.borrow().clone()
        }

        fn send(&self, text: &str, number: i64) -> Result<(), SendError> {
            self.send_clip(desk::capture(text), number)
        }

        fn send_clip(&self, clip: Capture, number: i64) -> Result<(), SendError> {
            let clip = Outgoing {
                clip,
                apps: vec![app_in_history(Some("notes.exe"))],
                number,
                wipe: false,
                expires: false,
                received: false,
                by_hand: true,
            };
            let (tell, told) = mpsc::channel();
            sync_net::send(
                &self.peers,
                &self.us,
                clip,
                Arc::default(),
                move |(result, _)| {
                    let _ = tell.send(result);
                },
            );
            told.recv_timeout(PATIENCE).unwrap()
        }

        fn take_back(&self, number: i64) -> Result<(), SendError> {
            let (tell, told) = mpsc::channel();
            sync_net::take_back(&self.peers, &self.us, number, move |result| {
                let _ = tell.send(result);
            });
            told.recv_timeout(PATIENCE).unwrap()
        }

        /// The numbers of the clips that it was asked to delete.
        fn back(&self) -> Vec<i64> {
            self.texts();
            self.back.borrow().clone()
        }
    }

    /// Uses the button of the message, which does not go by itself.
    fn dismiss(app: &Hoardling) {
        mock_elapsed_time(Duration::from_secs(60));
        let window = app.window();
        let clips = window.global::<Clips>();
        let ids: Vec<_> = clips.get_answers().iter().map(|one| one.id).collect();
        assert_eq!(ids, ["dismiss"]);
        clips.invoke_answered(0);
        assert_eq!(footer(app), "");
    }

    fn change_settings(app: &Hoardling, change: impl FnOnce(&mut Settings)) {
        let mut settings = app.view.settings();
        change(&mut settings);
        app.view.change_settings(settings);
    }

    fn rule(pattern: &str) -> Vec<PatternRule> {
        vec![PatternRule {
            pattern: pattern.into(),
            app: None,
        }]
    }

    fn in_store(app: &Hoardling, work: impl FnOnce(&mut Store) + Send + 'static) {
        app.view.send(Job::With(Box::new(move |store| {
            work(store);
            Box::new(|view| view.follow(crate::screens::News::Clips))
        })));
        app.catch_up();
    }

    /// Puts another history with these clips in the place of this one.
    fn change_history(app: &Hoardling, texts: &'static [&'static str]) {
        app.view.send(Job::Reopen(alone(move || {
            let mut store = Store::in_memory().unwrap();
            for text in texts {
                store.add(&desk::capture(text)).unwrap();
            }
            let nothing: Call = Box::new(|_| {});
            (Some(store), nothing)
        })));
        app.until("the other history", |app| {
            app.lines().iter().rev().eq(texts.iter())
        });
    }

    fn nothing() -> Vec<String> {
        Vec::new()
    }

    #[test]
    fn off_opens_no_socket() {
        let app = Hoardling::new();
        app.copy("one");
        app.wait();
        assert_eq!(app.view.sync.state(), State::Off);
        // Not even the thread that would open it.
        assert!(app.view.sync.errands.borrow().is_none());

        turn_on(&app);
        let port = app.view.sync.listens().unwrap();
        assert!(TcpStream::connect(here(port)).is_ok());
        turn(&app.view, false);
        assert_eq!(app.view.sync.state(), State::Off);
        app.until("the closed port", |_| {
            TcpStream::connect(here(port)).is_err()
        });
        // As before it was turned on: no thread, and no key in memory.
        let run = &app.view.sync;
        assert!(run.errands.borrow().is_none() && run.peers.borrow().is_none());
        app.until("the end of the thread", |_| {
            let last = run.last_errands.borrow();
            last.as_ref().is_some_and(JoinHandle::is_finished)
        });
    }

    #[test]
    fn a_copy_goes_to_the_computers_with_every_copy_once_it_is_old_enough() {
        let app = on_with(&[]);
        let other = Other::of(&app, "Laptop", true);
        let by_hand = Other::of(&app, "Study", false);
        copy(&app, "one");
        app.wait();
        assert_eq!(other.texts(), nothing());
        until(&app, "the copy there", || other.texts() == ["one"]);
        long_after(&app);
        assert_eq!(other.texts(), ["one"]);
        assert_eq!(by_hand.texts(), nothing());
    }

    #[test]
    fn what_goes_into_a_copy_buffer_is_never_sent() {
        let app = on_with(&[]);
        let other = Other::of(&app, "Laptop", true);
        fill_buffer(&app, "chosen", "notepad.exe");
        assert!(app.view.run("buffer-paste:1", false));
        app.until("the paste", |app| app.fake.sent().len() == 2);
        assert_eq!(
            app.fake.sent()[1].clipboard,
            desk::capture("chosen").formats
        );
        app.view.on_event(hoardling_sys::Event::ClipboardChanged);
        open_again(&app);
        long_after(&app);
        // Nor by hand, for it is no clip.
        let send = format!("send-to:{}", other.id);
        assert!(!app.view.run_on(&send, &app.view.marked()));
        long_after(&app);
        assert_eq!(other.texts(), nothing());
        assert_eq!(app.lines(), nothing());
        // Nor when the two find each other again.
        app.view.sync.peers().unwrap().save(app.dir.path()).unwrap();
        turn(&app.view, false);
        turn_on(&app);
        copy(&app, "one");
        until(&app, "the copy there", || !other.texts().is_empty());
        long_after(&app);
        assert_eq!(other.texts(), ["one"]);
    }

    /// As the buffers know it: by its path on macOS.
    fn program(name: &str) -> Source {
        Source {
            path: Some(name.into()),
            ..desk::source(name)
        }
    }

    /// The person selects this in a program and copies it into buffer 1.
    fn fill_buffer(app: &Hoardling, text: &str, by: &str) {
        app.fake.set_app(hoardling_core::App {
            program: Some(by.into()),
            path: Some(by.into()),
        });
        app.fake.select(desk::capture(text), vec![program(by)]);
        assert!(app.view.run("buffer-copy:1", false));
        app.until("the buffer", |app| buffers(app)[0] == text);
        open_again(app);
    }

    /// After a command that has worked in the app behind the window.
    fn open_again(app: &Hoardling) {
        app.until("the window to close", |app| !app.view.is_open());
        app.view.on_event(HOTKEY);
        app.until("the window", |app| app.view.is_open());
        app.catch_up();
    }

    /// The text in each of the three.
    fn buffers(app: &Hoardling) -> [String; 3] {
        let (tell, told) = mpsc::channel();
        in_store(app, move |store| {
            let held = [1, 2, 3].map(|slot| Capture {
                formats: store.buffer(slot).unwrap(),
                ..desk::capture("")
            });
            tell.send(held).unwrap();
        });
        let held = told.recv_timeout(PATIENCE).unwrap();
        held.map(|held| held.text().unwrap_or_default().into())
    }

    #[test]
    fn a_copy_from_an_app_that_is_never_sent_stays() {
        let app = on_with(&[]);
        let settings = Settings {
            never_send_apps: vec!["private.exe".into()],
            ..app.view.settings()
        };
        app.view.change_settings(settings);
        let other = Other::of(&app, "Laptop", true);
        let copy = |text: &str, source: Source| {
            app.fake.copy(desk::capture(text), vec![source]);
            app.view.on_event(hoardling_sys::Event::ClipboardChanged);
            app.until("the copy", |app| {
                app.lines().first().is_some_and(|line| line == text)
            });
        };
        copy("a secret", desk::source("private.exe"));
        // It was only in front.
        let behind = Source {
            front: App {
                program: Some("private.exe".into()),
                path: None,
            },
            ..desk::source("helper.exe")
        };
        copy("another one", behind);
        copy("one", desk::source("notepad.exe"));
        until(&app, "the copy there", || !other.texts().is_empty());
        assert_eq!(other.texts(), ["one"]);
        assert_eq!(footer(&app), "");
    }

    #[test]
    fn a_rule_that_came_after_the_copy_still_keeps_it_here() {
        let app = on_with(&[]);
        let other = Other::of(&app, "Laptop", true);
        copy(&app, "my-secret");
        change_settings(&app, |s| s.skip_patterns = rule("secret"));
        app.copy("one");
        until(&app, "the copy there", || !other.texts().is_empty());
        assert_eq!(other.texts(), ["one"]);
    }

    fn send_to(app: &Hoardling) -> MainWindow {
        assert!(app.view.run_on("send-to", &app.view.marked()));
        let window = page(app, SyncPage::SendTo);
        until(app, "the answer of the history", || {
            let targets = window.global::<Syncing>().get_targets();
            targets.iter().all(|row| !row.off)
        });
        rest(app);
        window
    }

    #[test]
    fn a_clip_goes_to_the_computer_that_was_picked() {
        let app = on_with(&["one", "two"]);
        let first = Other::of(&app, "Laptop", false);
        let second = Other::of(&app, "Study", false);
        app.select(1);
        send_to(&app);
        app.press(Key::DownArrow);
        app.press(Key::Return);
        assert_eq!(message(&app), "Study has received 1 clip.");
        assert_eq!(second.texts(), ["one"]);
        assert_eq!(first.texts(), nothing());
        app.press(Key::Return);
        until(&app, "the clips", || app.view.shown() == Screen::Clips);
        assert_eq!(app.lines(), ["two", "one"]);
    }

    #[test]
    fn a_key_for_one_computer_sends_without_a_list_unless_there_is_a_question() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", false);
        let second = Other::of(&app, "Study", false);
        let command = format!("send-to:{}", second.id);
        assert!(app.view.run_on(&command, &app.view.marked()));
        until(&app, "the end", || !footer(&app).is_empty());
        assert_eq!(footer(&app), "Study has received 1 clip.");
        assert_eq!(app.view.shown(), Screen::Clips);
        assert_eq!(second.texts(), ["one"]);

        // Only the file name of its app is known.
        app.view.change_settings(Settings {
            never_send_apps: vec![r"C:\Apps\*.exe".into()],
            ..app.view.settings()
        });
        assert!(app.view.run_on(&command, &app.view.marked()));
        let window = page(&app, SyncPage::SendTo);
        let data = window.global::<Syncing>();
        until(&app, "the answer", || {
            data.get_targets().iter().all(|row| !row.off)
        });
        rest(&app);
        assert_eq!(data.get_marked_target(), second.id.to_string().as_str());
        app.press(Key::Return);
        page(&app, SyncPage::Warning);
        assert_eq!(data.get_asked(), second.id.to_string().as_str());
        assert!(data.get_warning().contains("Never send"));
        app.press(Key::Escape);
        page(&app, SyncPage::SendTo);
        assert_eq!(second.texts(), ["one"]);
        // The mark is still on the same computer.
        app.press(Key::Return);
        page(&app, SyncPage::Warning);
        app.press(Key::Tab);
        app.press(Key::Return);
        assert_eq!(message(&app), "Study has received 1 clip.");
        assert_eq!(second.texts(), ["one", "one"]);
        assert_eq!(other.texts(), nothing());
    }

    /// Something that takes connections and never answers.
    struct Silent(TcpListener);

    impl Silent {
        fn new() -> Silent {
            let socket = TcpListener::bind(here(0)).unwrap();
            socket.set_nonblocking(true).unwrap();
            Silent(socket)
        }

        fn port(&self) -> u16 {
            self.0.local_addr().unwrap().port()
        }

        fn connection(&self, app: &Hoardling) -> TcpStream {
            let found = RefCell::new(None);
            until(app, "a connection", || {
                let stream = self.0.accept().ok();
                found.replace(stream.map(|(stream, _)| stream));
                found.borrow().is_some()
            });
            let stream = found.take().unwrap();
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(PATIENCE)).unwrap();
            stream
        }
    }

    fn is_closed(mut stream: TcpStream) -> bool {
        let read = stream.read_to_end(&mut Vec::new());
        let late = [io::ErrorKind::WouldBlock, io::ErrorKind::TimedOut];
        read.map_or_else(|e| !late.contains(&e.kind()), |_| true)
    }

    #[test]
    fn esc_cancels_a_send() {
        let app = on_with(&["one"]);
        let silent = Silent::new();
        add(&app, "Laptop", [7; 32], silent.port(), false);
        send_to(&app);
        app.press(Key::Return);
        page(&app, SyncPage::Sending);
        let stream = silent.connection(&app);
        app.press(Key::Escape);
        let said = message(&app);
        assert!(said.contains("Sending was cancelled."), "{said}");
        assert!(is_closed(stream));
    }

    #[test]
    fn a_send_goes_on_after_the_window_was_closed_and_its_end_is_told() {
        let app = on_with(&["one"]);
        let silent = Silent::new();
        add(&app, "Laptop", [7; 32], silent.port(), false);
        send_to(&app);
        app.press(Key::Return);
        page(&app, SyncPage::Sending);
        let stream = silent.connection(&app);
        app.view.close();
        app.wait();
        app.view.on_event(HOTKEY);
        app.until("the window", |app| app.view.is_open());
        assert_eq!(footer(&app), "");
        drop(stream);
        until(&app, "the end", || !footer(&app).is_empty());
        let said = footer(&app);
        assert!(said.starts_with("0 of 1 clip reached Laptop."), "{said}");
    }

    #[test]
    fn a_computer_that_is_off_is_told_on_its_screen_and_not_in_the_footer() {
        let app = on_with(&[]);
        let nobody = Silent::new().port();
        add(&app, "Laptop", [7; 32], nobody, true);
        for text in ["one", "two"] {
            app.copy(text);
            until(&app, "the end of the send", || {
                !faults(&app.view).is_empty() && app.view.sync.lines.borrow().is_empty()
            });
        }
        assert_eq!(footer(&app), "");
        app.view.go(Screen::Sync, "");
        let window = page(&app, SyncPage::List);
        let notice = window.global::<Syncing>().get_notice();
        assert!(notice.contains("Laptop"), "{notice}");
        app.view.go(Screen::Status, "");
        until(&app, "the status", || {
            let points = app.window().global::<Condition>().get_points();
            points.iter().any(|point| point.sentence.contains("Laptop"))
        });
        assert_eq!(faults(&app.view).len(), 1);
    }

    #[test]
    fn a_clip_that_comes_in_is_listed_and_does_not_go_back() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        assert_eq!(other.send("hello", 1), Ok(()));
        until(&app, "the clip", || app.lines() == ["hello", "one"]);
        long_after(&app);
        assert_eq!(other.texts(), nothing());
        // Nor is it put on the clipboard.
        assert_eq!(app.fake.written().len(), 0);
    }

    #[test]
    fn the_rules_hold_for_a_clip_that_comes_in() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", false);
        change_settings(&app, |s| s.skip_patterns = rule("secret"));
        assert_eq!(other.send("my-secret", 1), Err(SendError::Refused));
        until(&app, "the notice", || !footer(&app).is_empty());
        let said = footer(&app);
        let why = "A copy was left out by the rule \"secret\".";
        assert_eq!(said, format!("Laptop sent a clip. {why}"));
        assert_eq!(other.send("hello", 2), Ok(()));
        until(&app, "the clip", || app.lines() == ["hello", "one"]);
    }

    #[test]
    fn nothing_is_taken_while_the_history_is_locked_or_when_hoardling_ends() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", false);
        app.view.set_no_history(true);
        assert_eq!(other.send("two", 1), Err(SendError::Refused));
        app.view.set_no_history(false);
        assert_eq!(other.send("two", 2), Ok(()));
        app.view.sync.end();
        assert_eq!(other.send("three", 3), Err(SendError::Refused));
        until(&app, "the clip", || app.lines() == ["two", "one"]);
    }

    /// It begins to listen before anything else says that there is no history.
    #[test]
    fn nothing_is_taken_at_a_start_without_an_open_history_from_the_first_moment_on() {
        let loaded = Settings::load(Path::new("no such folder"));
        let app = Hoardling::loaded(Default::default(), crate::vault::Vault::default(), loaded);
        turn_on(&app);
        let other = Other::of(&app, "Laptop", false);
        assert_eq!(other.send("two", 1), Err(SendError::Refused));
    }

    const PASSWORD: &str = "correct horse battery";

    /// Hoardling with sync on and an empty history that has a password. It is open.
    fn on_encrypted() -> Hoardling {
        let app = on_with(&[]);
        let path = app.dir.path().join(crate::data_folder::HISTORY);
        drop(Store::open(&path).unwrap());
        lock::encrypt(&path, PASSWORD).unwrap();
        unlock(&app);
        app
    }

    fn unlock(app: &Hoardling) {
        lock_run::tests::unlock(&app.view, PASSWORD);
        until(app, "the open history", || {
            app.view.lock.is_encrypted() && !app.view.lock.is_locked() && !app.view.is_paused()
        });
    }

    fn lock_now(app: &Hoardling) {
        lock_run::lock(&app.view);
        until(app, "the lock", || app.view.lock.is_locked());
        app.catch_up();
    }

    /// By the way that the person takes, with a history that has a password.
    #[test]
    fn a_locked_computer_takes_and_sends_nothing_until_it_is_unlocked() {
        let app = on_encrypted();
        let other = Other::of(&app, "Laptop", true);
        app.copy("one");
        until(&app, "the copy there", || other.texts() == ["one"]);

        lock_now(&app);
        assert_eq!(other.send("two", 1), Err(SendError::Refused));
        app.copy("three");
        long_after(&app);
        assert_eq!(other.texts(), ["one"]);

        unlock(&app);
        assert_eq!(other.send("four", 2), Ok(()));
        app.view.on_event(HOTKEY);
        until(&app, "the clip", || app.lines() == ["four", "one"]);
    }

    /// It cannot be deleted then, and later its number is not known any more. Each time the other
    /// computer has to hear that it is still here, because only then its person is told.
    #[test]
    fn a_clip_that_is_taken_back_during_the_lock_stays_and_its_sender_hears_that() {
        let app = on_encrypted();
        let other = Other::of(&app, "Laptop", false);
        assert_eq!(other.send("theirs", 1), Ok(()));
        app.catch_up();
        lock_now(&app);
        assert_eq!(other.take_back(1), Err(SendError::Refused));
        unlock(&app);
        assert_eq!(other.take_back(1), Err(SendError::Refused));
        app.view.on_event(HOTKEY);
        until(&app, "the clip", || app.lines() == ["theirs"]);
    }

    #[test]
    fn a_private_copy_that_the_other_computer_does_not_delete_is_told() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        copy(&app, "secret");
        until(&app, "the copy there", || other.texts() == ["secret"]);
        until_all_ended(&app);
        // From now on it refuses everything, as a computer whose history is locked does.
        drop(other.got);
        mark_the_last(&app);
        until(&app, "the notice", || !footer(&app).is_empty());
        let said = footer(&app);
        assert!(said.contains("Laptop"), "{said}");
        assert!(said.contains("could not be taken back"), "{said}");
    }

    /// One is on its way, one waits behind it, and one is so new that it could still be marked. `close`
    /// closes the history and opens it again, before the other computer answers.
    fn nothing_goes_after(close: impl FnOnce(&Hoardling)) {
        let app = on_encrypted();
        let other = Other::of(&app, "Laptop", true);
        let between = Between::new(&app, &other);
        app.copy("first");
        let first = between.socket.connection(&app);
        app.copy("second");
        let wait = |clips| {
            until(&app, "the clips that wait", || {
                app.view.sync.lines.borrow()[&other.id].waiting.len() == clips
            });
        };
        wait(1);
        app.copy("third");
        wait(2);
        assert!(!app.view.sync.young.borrow().is_empty());
        close(&app);
        assert!(app.view.sync.young.borrow().is_empty());
        let lines = app.view.sync.lines.borrow();
        assert!(lines.values().all(|line| line.waiting.is_empty()));
        drop(lines);
        between.pass(first, |_, _| {});
        long_after(&app);
        assert!(between.socket.0.accept().is_err());
        assert_eq!(other.texts(), nothing());
    }

    #[test]
    fn what_was_to_be_sent_at_the_lock_does_not_go_after_it_either() {
        nothing_goes_after(|app| {
            lock_now(app);
            unlock(app);
        });
    }

    /// The next history is there before the one on its way has heard that it is not to go.
    #[test]
    fn what_was_to_be_sent_does_not_go_from_a_history_that_opens_at_once() {
        nothing_goes_after(|app| history_closed()(&app.view));
    }

    #[test]
    fn the_file_of_a_received_picture_goes_when_the_history_is_locked() {
        let app = on_encrypted();
        let other = Other::of(&app, "Laptop", false);
        assert_eq!(other.send_clip(picture("a picture"), 1), Ok(()));
        app.until("the picture", |app| app.lines().len() == 1);
        let file = paste_path(&app);
        assert!(file.exists());
        lock_now(&app);
        app.until("the file to go", |_| !file.exists());
    }

    /// Whether a file under this folder holds these words.
    fn is_in_a_file(folder: &Path, words: &str) -> bool {
        fs::read_dir(folder).unwrap().flatten().any(|entry| {
            let path = entry.path();
            if path.is_dir() {
                return is_in_a_file(&path, words);
            }
            let bytes = fs::read(path).unwrap_or_default();
            let mut parts = bytes.windows(words.len());
            parts.any(|part| part == words.as_bytes())
        })
    }

    #[test]
    fn what_comes_in_or_is_cleaned_or_in_a_buffer_is_neither_in_a_readable_file_nor_in_the_log() {
        const TEXTS: [&str; 5] = [
            "sent by the laptop",
            "taken back by the laptop",
            "written with a mistoke",
            "written with a mistake",
            "put into a buffer",
        ];
        let app = on_encrypted();
        change_settings(&app, |s| {
            s.clean_replace = vec![CleanReplace {
                pattern: "mistoke".into(),
                replace: "mistake".into(),
                app: None,
            }];
        });
        let other = Other::of(&app, "Laptop", true);
        assert_eq!(other.send(TEXTS[1], 1), Ok(()));
        assert_eq!(other.send(TEXTS[0], 2), Ok(()));
        assert_eq!(other.take_back(1), Ok(()));
        app.copy(TEXTS[2]);
        until(&app, "the copy there", || other.texts() == [TEXTS[3]]);
        assert_eq!(app.lines(), [TEXTS[3], TEXTS[0]]);
        fill_buffer(&app, TEXTS[4], "notepad.exe");
        app.view.sync.peers().unwrap().save(app.dir.path()).unwrap();

        let is_readable = || {
            let (folder, log) = (app.dir.path(), crate::log::recent().join("\n"));
            assert!(is_in_a_file(folder, "Laptop"), "nothing was looked at");
            TEXTS.map(|text| is_in_a_file(folder, text) || log.contains(text))
        };
        assert_eq!(is_readable(), [false; 5]);
        lock_now(&app);
        assert_eq!(is_readable(), [false; 5]);
    }

    #[test]
    fn a_clip_that_is_taken_back_goes_and_one_that_was_here_before_stays() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", false);
        assert_eq!(other.send("private", 5), Ok(()));
        until(&app, "the clip", || app.lines() == ["private", "one"]);
        assert_eq!(other.send("one", 6), Ok(()));
        until(&app, "the same clip", || app.lines() == ["one", "private"]);
        assert_eq!(other.take_back(5), Ok(()));
        assert_eq!(other.take_back(6), Ok(()));
        until(&app, "the clip to go", || app.lines() == ["one"]);
        assert_eq!(other.send("last", 7), Ok(()));
        until(&app, "one more", || app.lines() == ["last", "one"]);
    }

    #[test]
    fn a_clip_that_a_second_computer_sent_too_is_not_taken_back_by_the_first() {
        let app = on_with(&["one"]);
        let [laptop, study] = ["Laptop", "Study"].map(|name| Other::of(&app, name, false));
        for other in [&laptop, &study] {
            assert_eq!(other.send("both", 1), Ok(()));
            app.catch_up();
        }
        assert_eq!(laptop.take_back(1), Err(SendError::Refused));
        app.catch_up();
        assert_eq!(app.lines(), ["both", "one"]);
    }

    /// Nobody can say of such a clip that it is gone, so the sender has to hear that.
    #[test]
    fn a_number_that_is_not_known_any_more_is_refused() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", false);
        assert_eq!(other.send("theirs", 5), Ok(()));
        until(&app, "the clip", || app.lines() == ["theirs", "one"]);
        assert_eq!(other.take_back(4), Err(SendError::Refused));

        app.view.sync.door.inside().arrived[0].until = Instant::now();
        assert_eq!(other.take_back(5), Err(SendError::Refused), "too late");

        assert_eq!(other.send("theirs", 6), Ok(()));
        app.catch_up();
        app.view.sync.peers().unwrap().save(app.dir.path()).unwrap();
        turn(&app.view, false);
        turn_on(&app);
        let public = app.view.sync.peers().unwrap().identity().public();
        let name = "This one".to_string();
        let port = app.view.sync.listens().unwrap();
        other.peers.add(Peer { name, public }, here(port));
        assert_eq!(other.take_back(6), Err(SendError::Refused), "was off");
        assert_eq!(app.lines(), ["theirs", "one"]);

        assert_eq!(other.send("theirs", 7), Ok(()));
        app.catch_up();
        change_history(&app, &["next"]);
        let answer = other.take_back(7);
        assert_eq!(answer, Err(SendError::Refused), "another history");
        assert_eq!(app.lines(), ["next"]);
    }

    #[test]
    fn what_the_person_has_made_of_a_received_clip_stays() {
        let app = on_with(&[]);
        let other = Other::of(&app, "Laptop", false);
        for (number, text) in [(1, "to rewrite"), (2, "to keep"), (3, "to copy")] {
            assert_eq!(other.send(text, number), Ok(()));
        }
        until(&app, "the clips", || app.lines().len() == 3);
        in_store(&app, |store| {
            store.set_text(ClipId(1), "my own words").unwrap();
            store.set_keep(&[ClipId(2)], true).unwrap();
        });
        copy(&app, "to copy");
        for number in 1..=3 {
            assert_eq!(other.take_back(number), Err(SendError::Refused), "{number}");
        }
        app.catch_up();
        assert_eq!(app.lines(), ["to copy", "to keep", "my own words"]);
    }

    #[test]
    fn a_received_file_goes_with_its_clip_unless_it_was_changed_here() {
        let app = on_with(&[]);
        let other = Other::of(&app, "Laptop", false);
        let send = |name: &str, number| {
            let file = other._dir.path().join(name);
            fs::write(&file, "theirs").unwrap();
            let clip = Capture {
                formats: vec![desk::format("text/uri-list", &to_uri(&file))],
                ..desk::capture("")
            };
            assert_eq!(other.send_clip(clip, number), Ok(()));
            app.dir.path().join(RECEIVED).join(name)
        };
        let (changed, same) = (send("a.txt", 1), send("b.txt", 2));
        until(&app, "the clips", || app.lines().len() == 2);
        fs::write(&changed, "my work").unwrap();
        assert_eq!(other.take_back(1), Err(SendError::Refused));
        assert_eq!(other.take_back(2), Ok(()));
        until(&app, "the clip to go", || app.lines().len() == 1);
        assert_eq!(fs::read_to_string(changed).unwrap(), "my work");
        assert!(!same.exists());
    }

    /// The clip with this picture, without any text.
    fn picture(png: &str) -> Capture {
        Capture {
            formats: vec![desk::format("image/png", png)],
            ..desk::capture("")
        }
    }

    /// Pastes the newest clip as a path and gives that.
    fn paste_path(app: &Hoardling) -> PathBuf {
        let pasted = app.fake.sent().len();
        app.select(0);
        assert!(app.view.run_on("paste-plain", &app.view.marked()));
        app.until("the paste", |app| app.fake.sent().len() > pasted);
        let [path] = &app.fake.sent()[pasted].clipboard[..] else {
            panic!("more than a path");
        };
        assert_eq!(path.name, "text/plain");
        app.view.on_event(hoardling_sys::Event::ClipboardChanged);
        open_again(app);
        String::from_utf8(path.data.clone()).unwrap().into()
    }

    #[test]
    fn the_file_of_a_received_picture_goes_when_its_clip_is_taken_back() {
        let app = on_with(&[]);
        let other = Other::of(&app, "Laptop", false);
        let files = [1, 2].map(|number: i64| {
            let png = format!("picture {number}");
            assert_eq!(other.send_clip(picture(&png), number), Ok(()));
            app.until("the picture", |app| app.lines().len() == number as usize);
            let file = paste_path(&app);
            assert_eq!(fs::read_to_string(&file).unwrap(), png);
            file
        });
        assert_eq!(other.take_back(1), Ok(()));
        until(&app, "the clip to go", || app.lines().len() == 1);
        app.until("the file to go", |_| !files[0].exists());
        assert!(files[1].exists());
    }

    /// Neither as the text that is pasted nor when the person copies it from its folder.
    #[test]
    fn the_file_behind_a_pasted_path_is_not_sent() {
        let app = on_with(&[]);
        let other = Other::of(&app, "Laptop", true);
        assert_eq!(other.send_clip(picture("a picture"), 1), Ok(()));
        app.until("the picture", |app| app.lines().len() == 1);
        let file = paste_path(&app);
        long_after(&app);
        assert_eq!(app.lines().len(), 1);
        let copied = Capture {
            formats: vec![desk::format("text/uri-list", &to_uri(&file))],
            ..desk::capture("")
        };
        app.fake.copy(copied, vec![desk::source("explorer.exe")]);
        app.view.on_event(hoardling_sys::Event::ClipboardChanged);
        app.until("the copy", |app| app.lines().len() == 2);
        long_after(&app);
        copy(&app, "one");
        until(&app, "the next copy there", || !other.texts().is_empty());
        assert_eq!(other.texts(), ["one"]);
    }

    /// The person has copied one of them from the folder, as a clip or into a buffer.
    #[test]
    fn a_received_file_that_something_else_names_stays_with_its_clip() {
        for is_in_buffer in [false, true] {
            keeps_a_file_that_is_also(is_in_buffer);
        }
    }

    fn keeps_a_file_that_is_also(is_in_buffer: bool) {
        let app = on_with(&[]);
        let other = Other::of(&app, "Laptop", false);
        let clip = |files: &[PathBuf]| {
            let list: Vec<String> = files.iter().map(|file| to_uri(file)).collect();
            Capture {
                formats: vec![desk::format("text/uri-list", &list.join("\n"))],
                ..desk::capture("")
            }
        };
        let theirs = ["a.txt", "b.txt"].map(|name| other._dir.path().join(name));
        for file in &theirs {
            fs::write(file, "theirs").unwrap();
        }
        assert_eq!(other.send_clip(clip(&theirs), 1), Ok(()));
        until(&app, "the clip", || app.lines().len() == 1);
        let file = app.dir.path().join(RECEIVED).join("a.txt");
        let own = clip(std::slice::from_ref(&file));
        in_store(&app, move |store| {
            if is_in_buffer {
                return store.set_buffer(2, &own.formats).unwrap();
            }
            let Added::New(id) = store.add(&own).unwrap() else {
                panic!("it was there before");
            };
            // An undo can bring it back.
            store.delete(&[id]).unwrap();
        });
        assert_eq!(other.take_back(1), Err(SendError::Refused));
        assert!(file.exists());
        app.catch_up();
        assert_eq!(app.lines().len(), 1);
    }

    /// Hoardling with sync on and a history in a file, which something else can open too.
    fn on_file() -> (TempDir, Hoardling, rusqlite::Connection) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let store = Store::open(&path).unwrap().store;
        let app = Hoardling::with(store, desk::sheet());
        app.view.on_event(HOTKEY);
        app.until("the window", |app| app.view.is_open());
        turn_on(&app);
        (dir, app, rusqlite::Connection::open(path).unwrap())
    }

    #[test]
    fn the_text_of_a_clip_that_is_taken_back_leaves_the_file_at_once() {
        let (_dir, app, file) = on_file();
        let other = Other::of(&app, "Laptop", false);
        assert_eq!(other.send("private", 1), Ok(()));
        until(&app, "the clip", || app.lines() == ["private"]);
        assert_eq!(other.take_back(1), Ok(()));
        let count = |what: &str| -> u32 {
            let sql = format!("SELECT count(*) FROM {what}");
            file.query_row(&sql, [], |row| row.get(0)).unwrap()
        };
        assert_eq!(count("clips"), 0);
        app.until("the clean file", |_| count("meta WHERE key = 'scrub'") == 0);
    }

    #[test]
    fn a_received_clip_that_waits_goes_with_its_files_when_the_history_is_cleared() {
        let (_dir, app, file) = on_file();
        let other = Other::of(&app, "Laptop", false);
        file.execute_batch("BEGIN IMMEDIATE").unwrap();
        let theirs = other._dir.path().join("a.txt");
        fs::write(&theirs, "theirs").unwrap();
        let clip = Capture {
            formats: vec![desk::format("text/uri-list", &to_uri(&theirs))],
            ..desk::capture("")
        };
        assert_eq!(other.send_clip(clip, 1), Ok(()));
        let here = app.dir.path().join(RECEIVED).join("a.txt");
        assert!(here.exists());
        in_store(&app, move |store| {
            file.execute_batch("COMMIT").unwrap();
            store.clear_history().unwrap();
        });
        until(&app, "the file to go", || !here.exists());
        app.wait();
        assert_eq!(app.lines(), nothing());
    }

    /// All received clips together get half of the size, and a clip may be larger than that.
    #[test]
    fn a_clip_that_is_larger_than_the_share_of_received_ones_is_refused_and_told() {
        let settings = Settings {
            max_history_mb: Some(1),
            ..desk::sheet()
        };
        let app = Hoardling::with(Store::in_memory().unwrap(), settings);
        app.view.on_event(HOTKEY);
        app.until("the window", |app| app.view.is_open());
        turn_on(&app);
        let other = Other::of(&app, "Laptop", false);
        let send = |size: usize, number| {
            let clip = Capture {
                formats: vec![desk::format("text/plain", &"x".repeat(size))],
                ..desk::capture("")
            };
            other.send_clip(clip, number)
        };
        assert_eq!(send((512 << 10) + 1, 1), Err(SendError::Refused));
        until(&app, "the notice", || !footer(&app).is_empty());
        let said = footer(&app);
        assert!(said.contains("from Laptop was larger"), "{said}");
        assert!(said.contains("“Size of the history”"), "{said}");
        assert_eq!(send(512 << 10, 2), Ok(()));
        until(&app, "the clip", || app.lines().len() == 1);
    }

    /// The clean-up would come after a quiet time, and this computer does not give one.
    #[test]
    fn more_than_their_share_of_received_clips_go_at_once_and_no_own_one() {
        let settings = Settings {
            max_clips: Some(4),
            ..desk::sheet()
        };
        let app = Hoardling::with(Store::in_memory().unwrap(), settings);
        app.view.on_event(HOTKEY);
        app.until("the window", |app| app.view.is_open());
        turn_on(&app);
        let other = Other::of(&app, "Laptop", false);
        copy(&app, "mine");
        for (number, text) in [(1, "one"), (2, "two"), (3, "three")] {
            assert_eq!(other.send(text, number), Ok(()));
        }
        until(&app, "the clean-up", || {
            app.lines() == ["three", "two", "mine"]
        });
    }

    /// What the person has put into a buffer is theirs. The other computer has to hear that it is still here.
    #[test]
    fn a_clip_that_is_in_a_copy_buffer_too_goes_only_from_the_history() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", false);
        for (number, text) in [(1, "private"), (2, "fine")] {
            assert_eq!(other.send(text, number), Ok(()));
        }
        until(&app, "the clips", || app.lines().len() == 3);
        fill_buffer(&app, "private", "notepad.exe");
        assert_eq!(other.take_back(1), Err(SendError::Refused));
        assert_eq!(other.take_back(2), Ok(()));
        until(&app, "the clips to go", || app.lines() == ["one"]);
        assert_eq!(buffers(&app), ["private", "", ""]);
    }

    #[test]
    fn a_clip_from_another_computer_goes_into_no_copy_buffer() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", false);
        // Nothing is selected, so an answer is still waited for.
        assert!(app.view.run("buffer-copy:1", false));
        app.until("the keys", |app| app.fake.sent().len() == 1);
        assert_eq!(other.send("theirs", 1), Ok(()));
        app.wait();
        app.view.open();
        until(&app, "the clip", || app.lines() == ["theirs", "one"]);
        assert_eq!(buffers(&app), [""; 3]);
        fill_buffer(&app, "chosen", "notepad.exe");
        assert_eq!(other.send("more", 2), Ok(()));
        until(&app, "one more", || {
            app.lines() == ["more", "theirs", "one"]
        });
        assert_eq!(buffers(&app), ["chosen", "", ""]);
    }

    #[test]
    fn a_clip_that_was_deleted_here_and_came_again_goes_again() {
        for is_kept in [false, true] {
            let app = on_with(&["one", "private"]);
            let other = Other::of(&app, "Laptop", false);
            let id = app.view.marked().clips[0].id;
            app.view.send(Job::Delete(vec![id]));
            app.until("the clip to go", |app| app.lines() == ["one"]);
            assert_eq!(other.send("private", 5), Ok(()));
            until(&app, "the clip", || app.lines() == ["private", "one"]);
            if is_kept {
                in_store(&app, move |store| {
                    store.set_keep(&[id], true).unwrap();
                });
                assert_eq!(other.take_back(5), Err(SendError::Refused));
                assert_eq!(app.lines(), ["private", "one"]);
            } else {
                assert_eq!(other.take_back(5), Ok(()));
                until(&app, "the clip to go again", || app.lines() == ["one"]);
                // Not even an undo finds what the other computer has taken back.
                in_store(&app, |store| {
                    assert_eq!(store.undo_delete().unwrap(), None);
                });
            }
        }
    }

    #[test]
    fn a_clip_that_could_not_be_deleted_is_told_until_the_person_dismisses_it() {
        let app = on_with(&["one"]);
        let from = Other::of(&app, "Laptop", false).id;
        let arrived = Arrived {
            from,
            turn: 0,
            number: Some(5),
            clip: None,
            files: Vec::new(),
            peers: app.view.sync.peers().unwrap(),
            door: app.view.sync.door.clone(),
            answer: mpsc::channel().0,
        };
        arrived.lost("the drive is full")(&app.view);
        assert!(footer(&app).contains("the drive is full"));
        dismiss(&app);
    }

    #[test]
    fn a_pause_keeps_out_what_other_computers_send() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", false);
        assert_eq!(other.send("two", 1), Ok(()));
        until(&app, "the clip", || app.lines() == ["two", "one"]);
        app.view.pause(true);
        assert_eq!(other.send("three", 2), Err(SendError::Refused));
        // What is to go does not wait for the end of it.
        assert_eq!(other.take_back(1), Ok(()));
        until(&app, "the clip to go", || app.lines() == ["one"]);
        app.resume();
        assert_eq!(other.send("four", 3), Ok(()));
        until(&app, "the next clip", || app.lines() == ["four", "one"]);
    }

    #[test]
    fn a_clip_is_refused_while_no_history_is_open() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", false);
        app.view.send(Job::Reopen(alone(|| {
            let nothing: Call = Box::new(|_| {});
            (None, nothing)
        })));
        app.until("the closed history", |app| {
            app.view.sync.door.inside().is_closed
        });
        app.wait();
        assert_eq!(other.send("two", 1), Err(SendError::Refused));
        change_history(&app, &["next"]);
        assert_eq!(other.send("two", 2), Ok(()));
        until(&app, "the clip", || app.lines() == ["two", "next"]);
    }

    #[test]
    fn the_command_line_shows_a_received_clip_like_any_other() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", false);
        assert_eq!(other.send("two", 1), Ok(()));
        until(&app, "the clip", || app.lines() == ["two", "one"]);
        let ask = |command| String::from_utf8(app.answer(command).unwrap()).unwrap();
        let all = ask(Command::List);
        let lines: Vec<&str> = all.lines().collect();
        assert!(lines.iter().any(|line| line.ends_with("one")), "{all}");
        let theirs = lines.into_iter().find(|line| line.ends_with("two"));
        let found = ask(Command::Search("two".into()));
        assert_eq!(found.lines().next(), theirs);
        assert!(!all.contains("Laptop"), "{all}");
    }

    /// Turns the scripts on, with these files and a yes to each.
    fn use_scripts(app: &Hoardling, files: &[(&str, &str)]) {
        let folder = app.dir.path().join("scripts");
        fs::create_dir(&folder).unwrap();
        for (name, text) in files {
            fs::write(folder.join(name), text).unwrap();
        }
        desk::say_yes(app.dir.path());
        change_settings(app, |settings| settings.scripts = true);
    }

    /// Until what it gives is dropped, a script is at work on every copy.
    fn hold_scripts(app: &Hoardling) -> Sender<()> {
        let (go_on, waits) = mpsc::channel();
        let hold = move |_: &mut Scripts| {
            let _ = waits.recv();
        };
        app.view.scripts.give(hold).unwrap();
        go_on
    }

    /// Copies something that does not have to come into the list.
    fn copy_unseen(app: &Hoardling, text: &str) {
        let reads = app.fake.reads();
        let source = desk::source("notepad.exe");
        app.fake.copy(desk::capture(text), vec![source]);
        app.view.on_event(hoardling_sys::Event::ClipboardChanged);
        app.until("the copy", |app| app.fake.reads() > reads);
        app.catch_up();
    }

    /// One step of a copy, with the time when it was made. The test says that itself, because a slow computer
    /// needs longer for them than the half a second that two steps can be apart.
    fn copy_step(app: &Hoardling, text: &str, source: Source, number: i64, at: Instant) {
        let step = Copied {
            capture: desk::capture(text),
            source,
            others: Vec::new(),
            number,
            too_large: Vec::new(),
            missing: Vec::new(),
        };
        let recording = app.view.sync.door.rules().recording.clone();
        app.view.send(Job::Capture(Box::new(step), recording, at));
    }

    /// Until this computer knows the end of all that it has sent.
    fn until_all_ended(app: &Hoardling) {
        until(app, "the end of what was sent", || {
            let there = app.view.sync.there.borrow();
            there.iter().all(|sent| sent.ended.is_some())
        });
    }

    #[test]
    fn other_computers_get_a_copy_as_its_scripts_left_it() {
        let app = on_with(&[]);
        let script = "// use: copy\nif clip.text == \"left out\" { skip(); }\nclip.text += \"!\";";
        use_scripts(&app, &[("a.rhai", script)]);
        // Of the text before the scripts it says nothing.
        change_settings(&app, |settings| settings.skip_patterns = rule("two!"));
        let other = Other::of(&app, "Laptop", true);
        let held = hold_scripts(&app);
        for text in ["one", "left out", "two", "three"] {
            copy_unseen(&app, text);
        }
        long_after(&app);
        assert_eq!(other.texts(), nothing());
        drop(held);
        until(&app, "the copies there", || other.texts().len() == 2);
        // What the command line adds goes to no script and to no other computer.
        assert_eq!(app.answer(Command::Add("four".into())), Ok(Vec::new()));
        long_after(&app);
        assert_eq!(other.texts(), ["one!", "three!"]);
        assert_eq!(app.lines(), ["four", "three!", "two!", "one!"]);
    }

    /// The first step is saved and could go. The scripts can still leave out the second one, and either
    /// can say that the copy stays here.
    #[test]
    fn a_copy_waits_while_a_script_is_at_work_on_its_next_step() {
        for stays_here in [[false, false], [true, false], [false, true]] {
            let app = on_with(&[]);
            use_scripts(&app, &[("a.rhai", "// use: copy\nclip.text += \"!\";")]);
            let other = Other::of(&app, "Laptop", true);
            let start = Instant::now();
            let copy = |number: usize| {
                let source = Source {
                    stays_here: stays_here[number],
                    ..desk::source("notepad.exe")
                };
                let at = start + Duration::from_millis(number as u64);
                copy_step(&app, "one", source, number as i64, at);
            };
            copy(0);
            app.until("the first step", |app| app.lines() == ["one!"]);
            let held = hold_scripts(&app);
            copy(1);
            app.catch_up();
            long_after(&app);
            assert_eq!(other.texts(), nothing(), "{stays_here:?}");
            drop(held);
            if stays_here == [false, false] {
                until(&app, "the copy there", || !other.texts().is_empty());
            }
            app.wait();
            long_after(&app);
            let goes = usize::from(stays_here == [false, false]);
            assert_eq!(other.texts().len(), goes, "{stays_here:?}");
        }
    }

    #[test]
    fn a_clip_from_another_computer_runs_only_the_scripts_for_pastes_and_waits_for_none() {
        let app = on_with(&[]);
        let scripts = [
            ("a.rhai", "// use: copy\nclip.text += \"!\";"),
            ("b.rhai", "// use: paste\nclip.text += \"?\";"),
        ];
        use_scripts(&app, &scripts);
        let other = Other::of(&app, "Laptop", false);
        let held = hold_scripts(&app);
        copy_unseen(&app, "here");
        assert_eq!(other.send("private", 1), Ok(()));
        app.until("the clip", |app| app.lines() == ["private"]);
        assert_eq!(other.take_back(1), Ok(()));
        assert_eq!(other.send("there", 2), Ok(()));
        app.until("the next clip", |app| app.lines() == ["there"]);
        drop(held);
        app.until("the copy", |app| app.lines() == ["here!", "there"]);
        app.select(1);
        let there = app.view.marked().clips[0].id;
        assert_eq!(app.answer(Command::Paste(there)), Ok(Vec::new()));
        app.until("the paste", |app| !app.fake.sent().is_empty());
        let sent = &app.fake.sent()[0].clipboard;
        let text = sent.iter().find(|format| format.name == "text/plain");
        assert_eq!(text.unwrap().data, b"there?");
    }

    #[test]
    fn a_script_for_pastes_gets_the_picture_and_not_the_path_that_is_pasted_for_it() {
        for (script, is_pasted) in [("if clip.text != () { skip(); }", true), ("skip();", false)] {
            let app = Hoardling::open_with(&[]);
            use_scripts(&app, &[("a.rhai", &format!("// use: paste\n{script}"))]);
            app.fake
                .copy(picture("a picture"), vec![desk::source("paint.exe")]);
            app.view.on_event(hoardling_sys::Event::ClipboardChanged);
            app.until("the copy", |app| app.lines().len() == 1);
            if is_pasted {
                assert!(paste_path(&app).exists());
                continue;
            }
            app.select(0);
            assert!(app.view.run_on("paste-plain", &app.view.marked()));
            app.until("the notice", |app| {
                let window = app.view.window();
                window.is_some_and(|window| !window.get_notice().is_empty())
            });
            assert!(app.fake.sent().is_empty());
            assert!(!app.dir.path().join("pasted").exists());
        }
    }

    /// It is saved later than others, and only then it can go.
    #[test]
    fn a_copy_with_a_group_from_a_script_goes_later_and_is_still_taken_back() {
        let app = on_with(&["one"]);
        use_scripts(&app, &[("a.rhai", "// use: copy\nclip.group = \"links\";")]);
        let other = Other::of(&app, "Laptop", true);
        let start = Instant::now();
        copy_unseen(&app, "secret");
        until(&app, "the copy there", || other.texts() == ["secret"]);
        assert!(start.elapsed() > Duration::from_millis(1500));
        let number = other.numbers.borrow()[0];
        mark_the_last(&app);
        until(&app, "the news there", || other.back() == [number]);
        app.until("the clip to go", |app| app.lines() == ["one"]);
        assert_eq!(footer(&app), "");
    }

    /// Before and after the buffer copy, what the scripts have is what is on the clipboard.
    #[test]
    fn a_copy_that_a_script_has_is_not_mixed_up_with_one_into_a_buffer() {
        let app = on_with(&[]);
        use_scripts(&app, &[("a.rhai", "// use: copy\nclip.text += \"!\";")]);
        let other = Other::of(&app, "Laptop", true);
        let held = hold_scripts(&app);
        copy_unseen(&app, "one");
        fill_buffer(&app, "chosen", "mail.exe");
        copy_unseen(&app, "two");
        drop(held);
        until(&app, "the copies there", || other.texts().len() == 2);
        long_after(&app);
        assert_eq!(other.texts(), ["one!", "two!"]);
        assert_eq!(app.lines(), ["two!", "one!"]);
        assert_eq!(buffers(&app), ["chosen", "", ""]);
    }

    /// The copy still waits for a script, and since then something went into a buffer.
    #[test]
    fn a_late_mark_finds_the_copy_of_its_own_program() {
        for (buffer_by, marked_by, goes) in [
            ("mail.exe", "notepad.exe", false),
            ("mail.exe", "mail.exe", true),
            // It can be about either of the two then.
            ("notepad.exe", "notepad.exe", false),
        ] {
            let app = on_with(&[]);
            use_scripts(&app, &[("a.rhai", "// use: copy\n")]);
            let other = Other::of(&app, "Laptop", true);
            let held = hold_scripts(&app);
            copy_step(&app, "one", program("notepad.exe"), 1, not_long_ago());
            fill_buffer(&app, "chosen", buffer_by);
            mark_with_a_new_number(&app, marked_by);
            drop(held);
            if goes {
                until(&app, "the copy there", || !other.texts().is_empty());
            }
            app.wait();
            long_after(&app);
            let expected = if goes { vec!["one".into()] } else { nothing() };
            assert_eq!(other.texts(), expected, "{buffer_by} {marked_by}");
            assert_eq!(app.lines(), expected, "{buffer_by} {marked_by}");
            if marked_by != buffer_by {
                assert_eq!(buffers(&app)[0], "chosen");
            }
        }
    }

    /// For a copy that a mark still belongs to, however long this computer needs until then.
    fn not_long_ago() -> Instant {
        Instant::now() + Duration::from_secs(600)
    }

    /// The program writes its copy again with a mark, as on Windows.
    fn mark_with_a_new_number(app: &Hoardling, by: &str) {
        app.fake.mark_private(vec![program(by)]);
        app.view.on_event(hoardling_sys::Event::ClipboardChanged);
        app.wait();
    }

    #[test]
    fn a_copy_that_went_out_is_taken_back_although_a_buffer_was_filled_since() {
        let app = on_with(&[]);
        let other = Other::of(&app, "Laptop", true);
        let (notepad, first) = ("notepad.exe", Instant::now());
        copy_step(&app, "secret", program(notepad), 0, first);
        until(&app, "the copy there", || other.texts() == ["secret"]);
        until_all_ended(&app);
        // The last step is not long ago, however long this computer needs until the mark.
        for number in 1..=100 {
            let at = first + number * Duration::from_millis(400);
            copy_step(&app, "secret", program(notepad), number.into(), at);
        }
        fill_buffer(&app, "secret", notepad);
        mark_with_a_new_number(&app, notepad);
        // On a slow computer the later steps go out too. Each number is taken back on a connection of its
        // own, so any of them can be the first.
        until(&app, "the news there", || {
            let mut back = other.back();
            back.sort_unstable();
            back == *other.numbers.borrow()
        });
        app.until("the clip to go", |app| app.lines().is_empty());
    }

    const NOT_SENT: &str = "was not sent to your other computers";

    /// The person hears `why` and that the clip was not sent, and it is not.
    fn stays_here(app: &Hoardling, other: &Other, why: &str) {
        until(app, "the notice", || footer(app).contains(NOT_SENT));
        let said = footer(app);
        assert!(said.contains(why), "{said}");
        long_after(app);
        assert_eq!(other.texts(), nothing());
    }

    #[test]
    fn a_copy_on_which_a_script_failed_goes_only_by_hand() {
        let app = on_with(&[]);
        let script = "// use: copy\nif clip.text == \"secret\" { clip.text = tidy(clip.text); }";
        use_scripts(&app, &[("a.rhai", script)]);
        let other = Other::of(&app, "Laptop", true);
        copy(&app, "secret");
        stays_here(&app, &other, "“a” failed at line 2");
        copy(&app, "fine");
        until(&app, "the next copy there", || other.texts() == ["fine"]);
        app.select(1);
        let command = format!("send-to:{}", other.id);
        assert!(app.view.run_on(&command, &app.view.marked()));
        until(&app, "the clip there", || {
            other.texts() == ["fine", "secret"]
        });
    }

    #[test]
    fn a_copy_on_which_a_script_ran_into_a_limit_stays_here() {
        let app = on_with(&[]);
        use_scripts(&app, &[("a.rhai", "// use: copy\nloop { }")]);
        let other = Other::of(&app, "Laptop", true);
        copy(&app, "secret");
        stays_here(&app, &other, "limit");
    }

    #[test]
    fn a_copy_that_is_saved_before_its_script_is_done_stays_here() {
        let app = on_with(&[]);
        use_scripts(&app, &[("a.rhai", "// use: copy\nclip.text = \"\";")]);
        let other = Other::of(&app, "Laptop", true);
        let _held = hold_scripts(&app);
        copy_unseen(&app, "secret");
        // Too much waits now.
        copy_unseen(&app, &"b".repeat(worker::MOST_UNSAVED));
        app.until("the copy", |app| app.lines() == ["secret"]);
        stays_here(&app, &other, "gave no answer");
    }

    #[test]
    fn copies_stay_here_while_a_script_waits_for_a_yes() {
        let app = on_with(&[]);
        use_scripts(&app, &[]);
        let file = app.dir.path().join("scripts/a.rhai");
        fs::write(file, "// use: copy\n").unwrap();
        let other = Other::of(&app, "Laptop", true);
        copy(&app, "secret");
        stays_here(&app, &other, "“a” did not run");
        app.view.end_notice(Cause::Script);
        // It is named only once.
        copy(&app, "next");
        long_after(&app);
        assert_eq!((other.texts(), footer(&app)), (nothing(), String::new()));
        app.view.scripts.give(say_yes).unwrap();
        copy(&app, "next");
        until(&app, "the copy there", || other.texts() == ["next"]);
    }

    #[test]
    fn a_copy_that_is_too_large_to_clean_goes_only_by_hand() {
        let app = on_with(&[]);
        change_settings(&app, |settings| {
            settings.clean_line_ends = true;
            settings.max_clip_mb = 1;
        });
        let other = Other::of(&app, "Laptop", true);
        copy_unseen(&app, &format!("{} ", "x".repeat(400_000)));
        stays_here(&app, &other, "together with its cleaned text");
        copy(&app, "fine");
        until(&app, "the next copy there", || other.texts() == ["fine"]);
    }

    /// Neither the text that a rule took out nor what an app on the list had copied.
    #[test]
    fn a_cleaned_copy_goes_cleaned_and_not_with_what_an_app_on_the_list_has_copied() {
        let app = on_with(&[]);
        change_settings(&app, |settings| {
            settings.clean_line_ends = true;
            settings.never_send_apps = vec!["private.exe".into()];
        });
        let other = Other::of(&app, "Laptop", true);
        copy_unseen(&app, "one  ");
        until(&app, "the copy there", || other.texts() == ["one"]);
        copy_from(&app, "secret", "private.exe");
        // Until then the two would be sent as one, by the apps of both.
        long_after(&app);
        copy_unseen(&app, "secret  ");
        assert_eq!(app.lines(), ["secret", "one"]);
        long_after(&app);
        copy(&app, "two");
        until(&app, "the next copy there", || {
            other.texts() == ["one", "two"]
        });
        // The clip is still that of the app, so not even the person can send it.
        app.select(1);
        let command = format!("send-to:{}", other.id);
        assert!(app.view.run_on(&command, &app.view.marked()));
        long_after(&app);
        assert_eq!(other.texts(), ["one", "two"]);
    }

    /// As from a program that takes what is on the clipboard and puts it there again.
    #[test]
    fn our_own_text_that_comes_back_is_given_to_no_script_and_not_sent_again() {
        let app = on_with(&[]);
        change_settings(&app, |settings| {
            settings.clean_line_ends = true;
            settings.clean_clipboard = true;
        });
        use_scripts(
            &app,
            &[("a.rhai", "// use: copy\nclip.text = \"!\" + clip.text;")],
        );
        let other = Other::of(&app, "Laptop", true);
        copy_unseen(&app, "one  ");
        until(&app, "the copy there", || other.texts() == ["!one"]);
        let ours = [desk::format("text/plain", "!one")];
        app.until("the text on the clipboard", |app| {
            app.fake.written() == ours
        });
        let come_back = || {
            let reads = app.fake.reads();
            let same = Capture {
                formats: ours.to_vec(),
                ..desk::capture("")
            };
            app.fake.copy(same, vec![desk::source("helper.exe")]);
            app.view.on_event(hoardling_sys::Event::ClipboardChanged);
            app.until("the copy", |app| app.fake.reads() > reads);
            app.catch_up();
        };
        copy_unseen(&app, "!two");
        until(&app, "the next copy there", || other.texts().len() == 2);
        come_back();
        app.until("the clip on top", |app| app.lines() == ["!one", "!!two"]);
        long_after(&app);
        assert_eq!(other.texts(), ["!one", "!!two"]);
        // Without its clip it is a copy like any other.
        let id = app.view.marked().clips[0].id;
        app.view.send(Job::Delete(vec![id]));
        app.until("the clip to go", |app| app.lines() == ["!!two"]);
        come_back();
        app.until("the copy", |app| app.lines() == ["!!one", "!!two"]);
        until(&app, "that copy there", || other.texts().len() == 3);
    }

    #[test]
    fn a_copy_that_a_rule_could_not_clean_goes_only_by_hand() {
        let app = on_with(&[]);
        // It is stopped once the text is more than 4 MiB longer.
        change_settings(&app, |settings| {
            settings.clean_replace = vec![CleanReplace {
                pattern: "x".into(),
                replace: "y".repeat(4096),
                ..CleanReplace::default()
            }];
        });
        let other = Other::of(&app, "Laptop", true);
        let secret = "x".repeat(2000);
        copy_unseen(&app, &secret);
        stays_here(&app, &other, "A copy was saved as it was");
        copy(&app, "fine");
        until(&app, "the next copy there", || other.texts() == ["fine"]);
        app.select(1);
        let command = format!("send-to:{}", other.id);
        assert!(app.view.run_on(&command, &app.view.marked()));
        until(&app, "the clip there", || {
            other.texts() == ["fine", &*secret]
        });
    }

    /// A file that is there and gives an error when it is read.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_copy_stays_here_if_a_script_cannot_be_read() {
        let app = on_with(&[]);
        use_scripts(&app, &[("b.rhai", "// use: copy\nclip.text += \"!\";")]);
        let file = app.dir.path().join("scripts/a.rhai");
        std::os::unix::fs::symlink("/proc/self/mem", file).unwrap();
        let other = Other::of(&app, "Laptop", true);
        copy_unseen(&app, "secret");
        app.until("the copy", |app| app.lines() == ["secret!"]);
        stays_here(&app, &other, "“a” did not run");
    }

    #[test]
    fn only_of_a_copy_that_would_have_gone_it_is_told_that_it_did_not() {
        let app = on_with(&[]);
        use_scripts(
            &app,
            &[("a.rhai", "// use: copy\nclip.text = tidy(clip.text);")],
        );
        let other = Other::of(&app, "Laptop", false);
        let failed = |text: &str| {
            copy(&app, text);
            long_after(&app);
            let said = footer(&app);
            assert!(said.contains("“a” failed"), "{said}");
            assert!(!said.contains(NOT_SENT), "{said}");
            app.view.end_notice(Cause::Script);
        };
        failed("one");
        let ours = app.view.sync.peers().unwrap();
        let mut switches = ours.switches(&other.id);
        switches.every_copy = true;
        ours.set_switches(&other.id, switches);
        change_settings(&app, |settings| {
            settings.never_send_apps = vec!["notepad.exe".into()];
        });
        failed("two");
        assert_eq!(other.texts(), nothing());
    }

    /// The mark that a program adds to its last copy, however long after it.
    fn mark_the_last(app: &Hoardling) {
        app.fake.add_mark(vec![desk::source("notepad.exe")]);
        app.view.on_event(hoardling_sys::Event::ClipboardChanged);
    }

    #[test]
    fn a_copy_that_is_marked_as_private_in_time_goes_nowhere() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        copy(&app, "secret");
        mark_the_last(&app);
        app.until("the clip to go", |app| app.lines() == ["one"]);
        // This one was here before, so it stays in the list.
        copy(&app, "two");
        until(&app, "the copy there", || other.texts() == ["two"]);
        // Not from the same program, for which it could be one more step of the first copy.
        copy_from(&app, "one", "helper.exe");
        let reads = app.fake.reads();
        mark_the_last(&app);
        app.until("the mark", |app| app.fake.reads() > reads);
        app.wait();
        long_after(&app);
        assert_eq!(other.texts(), ["two"]);
        assert_eq!(app.lines(), ["one", "two"]);
        assert_eq!(footer(&app), "");
    }

    /// Its program marks it in time, but by then nothing is read from the clipboard any more.
    #[test]
    fn a_copy_that_is_marked_as_private_right_after_a_pause_began_goes_nowhere() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        copy(&app, "secret");
        app.view.pause(true);
        mark_the_last(&app);
        long_after(&app);
        assert_eq!(other.texts(), nothing());
        assert_eq!(app.lines(), ["one"]);
    }

    /// The clipboard is emptied first, and the marked copy comes a moment later.
    #[test]
    fn a_copy_that_is_made_again_with_a_mark_in_two_steps_goes_nowhere() {
        for pauses in [false, true] {
            let app = on_with(&["one"]);
            let other = Other::of(&app, "Laptop", true);
            copy(&app, "secret");
            if pauses {
                app.view.pause(true);
            }
            for made_by in [Vec::new(), vec![desk::source("notepad.exe")]] {
                app.fake.mark_private(made_by);
                app.view.on_event(hoardling_sys::Event::ClipboardChanged);
                std::thread::sleep(Duration::from_millis(150));
            }
            long_after(&app);
            let stays = app.lines().contains(&"secret".to_string());
            assert_eq!(
                (stays, other.texts()),
                (false, nothing()),
                "with a pause: {pauses}"
            );
        }
    }

    /// The clipboard is emptied, and nothing comes after that.
    #[test]
    fn a_copy_that_may_have_been_marked_goes_only_by_hand() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        copy(&app, "secret");
        app.view.pause(true);
        app.fake.mark_private(Vec::new());
        until(&app, "the end of the look", || {
            !app.view.clipboard.looks_for_a_mark()
        });
        stays_here(&app, &other, "whether the last copy is private");
        assert_eq!(app.lines(), ["secret", "one"]);
        app.select(0);
        let command = format!("send-to:{}", other.id);
        assert!(app.view.run_on(&command, &app.view.marked()));
        until(&app, "the clip there", || other.texts() == ["secret"]);

        app.view.pause(false);
        app.wait();
        copy(&app, "two");
        until(&app, "the next copy there", || {
            other.texts() == ["secret", "two"]
        });
    }

    #[test]
    fn a_copy_that_may_have_been_marked_while_its_script_ran_stays_here() {
        let app = on_with(&[]);
        use_scripts(&app, &[("a.rhai", "// use: copy\nclip.text = clip.text;")]);
        let other = Other::of(&app, "Laptop", true);
        let held = hold_scripts(&app);
        copy_unseen(&app, "secret");
        app.view.pause(true);
        app.fake.mark_private(Vec::new());
        until(&app, "the end of the look", || {
            !app.view.clipboard.looks_for_a_mark()
        });
        app.wait();
        drop(held);
        app.until("the copy", |app| app.lines() == ["secret"]);
        long_after(&app);
        assert_eq!(other.texts(), nothing());
    }

    /// What others copy during a pause, or its own program without a mark, takes nothing out.
    #[test]
    fn a_look_after_a_pause_takes_only_what_is_private() {
        type Happens = fn(&Hoardling);
        let cases: [(Happens, &[&str]); 4] = [
            (
                |app| app.fake.mark_private(vec![desk::source("vault.exe")]),
                &["two", "one"],
            ),
            (
                |app| {
                    let by = vec![desk::source("notepad.exe")];
                    app.fake.copy(desk::capture("three"), by);
                },
                &["two", "one"],
            ),
            // The next copy is recorded between two pauses, and only that one is marked.
            (
                |app| {
                    app.view.pause(false);
                    app.wait();
                    copy(app, "three");
                    app.view.pause(true);
                    app.fake.add_mark(vec![desk::source("notepad.exe")]);
                },
                &["two", "one"],
            ),
            (
                |app| {
                    app.view.pause(false);
                    app.view.pause(true);
                },
                &["two", "one"],
            ),
        ];
        for (at, (happens, left)) in cases.into_iter().enumerate() {
            let app = on_with(&["one"]);
            copy(&app, "two");
            app.view.pause(true);
            happens(&app);
            long_after(&app);
            assert_eq!(app.lines(), left, "{at}");
            assert!(!app.view.clipboard.looks_for_a_mark(), "{at}");
        }
    }

    /// The clipboard is slow to answer, and nobody knows yet whether the copy has a mark.
    #[test]
    fn a_copy_does_not_go_before_the_look_for_its_mark_is_over_also_after_a_short_pause() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        for (text, is_marked) in [("secret", true), ("two", false)] {
            copy(&app, text);
            let held = app.fake.hold_reads();
            app.view.pause(true);
            app.view.pause(false);
            app.wait();
            assert!(!app.view.is_paused());
            // Far longer than the usual wait, but not on the clock that the look goes by.
            mock_elapsed_time(4 * SEND_AFTER);
            app.catch_up();
            assert!(!app.view.sync.young.borrow().is_empty(), "{text}");
            if is_marked {
                app.fake.add_mark(vec![desk::source("notepad.exe")]);
            }
            drop(held);
            long_after(&app);
            assert_eq!(app.lines().contains(&text.to_string()), !is_marked);
        }
        until(&app, "the copy there", || other.texts() == ["two"]);
    }

    #[test]
    fn a_copy_that_is_sent_by_hand_at_once_waits_for_the_mark_too() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", false);
        copy(&app, "secret");
        app.select(0);
        let newest = app.view.marked();
        assert!(app.view.run_on(&format!("send-to:{}", other.id), &newest));
        app.until("the clip to be next", |app| {
            !app.view.sync.lines.borrow().is_empty()
        });
        app.wait();
        mark_the_last(&app);
        until(&app, "the end", || !footer(&app).is_empty());
        let said = footer(&app);
        assert!(said.starts_with("0 of 1 clip reached Laptop."), "{said}");
        long_after(&app);
        assert_eq!(other.texts(), nothing());
    }

    #[test]
    fn a_copy_that_its_program_wants_to_keep_here_only_goes_by_hand() {
        let app = on_with(&[]);
        let other = Other::of(&app, "Laptop", true);
        let here_only = Source {
            stays_here: true,
            ..desk::source("notepad.exe")
        };
        app.fake.copy(desk::capture("only here"), vec![here_only]);
        app.view.on_event(hoardling_sys::Event::ClipboardChanged);
        app.until("the copy", |app| app.lines() == ["only here"]);
        // A later step of the same copy does not say it again.
        copy(&app, "only here");
        copy(&app, "two");
        until(&app, "the copy there", || other.texts() == ["two"]);
        app.select(1);
        let command = format!("send-to:{}", other.id);
        assert!(app.view.run_on(&command, &app.view.marked()));
        until(&app, "the clip there", || {
            other.texts() == ["two", "only here"]
        });
    }

    #[test]
    fn every_computer_that_still_has_a_private_copy_is_named() {
        let app = on_with(&["one"]);
        let ids = ["Laptop", "Study"].map(|name| {
            let key = name.as_bytes()[0];
            add(&app, name, [key; 32], 1, false)
        });
        for id in [ids[0], ids[1], ids[0]] {
            not_taken_back(&app.view, id);
        }
        let said = footer(&app);
        assert!(said.contains("Laptop") && said.contains("Study"), "{said}");
        assert_eq!(said.matches("Laptop").count(), 1, "{said}");
        // The person has seen it.
        dismiss(&app);
        not_taken_back(&app.view, ids[1]);
        let said = footer(&app);
        assert!(!said.contains("Laptop") && said.contains("Study"), "{said}");
    }

    #[test]
    fn a_clip_that_turned_out_to_be_private_is_taken_back_there() {
        let app = on_with(&[]);
        let other = Other::of(&app, "Laptop", true);
        copy(&app, "one");
        until(&app, "the first copy there", || other.texts() == ["one"]);
        copy(&app, "two");
        until(&app, "the second copy there", || {
            other.texts() == ["one", "two"]
        });
        let number = other.numbers.borrow()[1];
        // Otherwise the end of the sending can come after the mark, which is another way to be taken back.
        until_all_ended(&app);
        mark_the_last(&app);
        until(&app, "the news there", || {
            other.texts();
            *other.back.borrow() == [number]
        });
        app.until("the clip to go", |app| app.lines() == ["one"]);
        assert_eq!(footer(&app), "");
    }

    #[test]
    fn a_clip_that_was_there_before_the_private_copy_stays_there() {
        let app = on_with(&[]);
        let other = Other::of(&app, "Laptop", true);
        copy(&app, "one");
        until(&app, "the copy there", || other.texts() == ["one"]);
        copy(&app, "two");
        until(&app, "the next copy there", || other.texts().len() == 2);
        // Not from the same program, for which it could be one more step of the first copy.
        copy_from(&app, "one", "helper.exe");
        until(&app, "the same again", || other.texts().len() == 3);
        let last = other.numbers.borrow()[2];
        mark_the_last(&app);
        long_after(&app);
        // Not the first one. What the last one has brought there only the other computer knows.
        assert_eq!(other.back(), [last]);
        assert_eq!(app.lines(), ["one", "two"]);
    }

    #[test]
    fn a_private_copy_that_was_cleaned_leaves_nothing_here_and_is_taken_back_there() {
        let app = on_with(&["one"]);
        let id = app.view.marked().clips[0].id;
        change_settings(&app, |settings| settings.clean_line_ends = true);
        let other = Other::of(&app, "Laptop", true);
        // Right after it, the next one could be a step of the same copy.
        long_after(&app);
        copy_unseen(&app, "one  ");
        until(&app, "the copy there", || other.texts() == ["one"]);
        until_all_ended(&app);
        let original = || {
            let (tell, told) = mpsc::channel();
            in_store(&app, move |store| {
                tell.send(store.original(id).unwrap()).unwrap();
            });
            told.recv().unwrap()
        };
        assert_eq!(original(), desk::capture("one  ").formats);
        mark_the_last(&app);
        until(&app, "the news there", || other.back().len() == 1);
        app.catch_up();
        assert_eq!(app.lines(), ["one"]);
        assert_eq!(original(), []);
    }

    #[test]
    fn every_step_of_a_copy_that_went_out_is_taken_back() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        let (program, at) = (desk::source("notepad.exe"), Instant::now());
        for number in 1..=2 {
            copy_step(&app, "secret", program.clone(), number, at);
            until(&app, "the copy there", || {
                other.texts().len() == number as usize
            });
        }
        let numbers = other.numbers.borrow().clone();
        assert_ne!(numbers[0], numbers[1]);
        app.view
            .send(Job::MarkedPrivate(Box::new(program), at, Some(2)));
        until(&app, "the news there", || other.back().len() == 2);
        let mut back = other.back();
        back.sort_unstable();
        assert_eq!(back, numbers);
    }

    /// The clip has gone out after the first step, and the mark comes before the later ones are saved.
    #[test]
    fn a_first_step_that_went_out_is_taken_back_while_a_script_has_the_later_ones() {
        let steps = [
            (&["one"][..], "secret"),
            (&["secret", "one"], "secret"),
            // It is only the same text once it is cleaned.
            (&["one"], "secret  "),
        ];
        for (before, later) in steps {
            let app = Hoardling::open_on_old(before);
            turn_on(&app);
            use_scripts(&app, &[("a.rhai", "// use: copy\n")]);
            change_settings(&app, |settings| settings.clean_line_ends = true);
            let other = Other::of(&app, "Laptop", true);
            let (program, first) = (desk::source("notepad.exe"), Instant::now());
            copy_step(&app, "secret", program.clone(), 1, first);
            until(&app, "the copy there", || other.texts() == ["secret"]);
            until_all_ended(&app);
            let (ended, held) = (Instant::now(), hold_scripts(&app));
            // The last one is made after the clip was sent.
            let (mut number, mut at) = (1, first);
            while at <= ended {
                number += 1;
                at += Duration::from_millis(400);
                copy_step(&app, later, program.clone(), number, at);
            }
            app.view
                .send(Job::MarkedPrivate(Box::new(program), at, Some(number)));
            until(&app, "the news there", || {
                other.back() == *other.numbers.borrow()
            });
            drop(held);
        }
    }

    /// It was here before, so it stays in the history, and nothing but the mark keeps it here.
    #[test]
    fn a_marked_copy_that_waits_behind_another_does_not_go() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        let between = Between::new(&app, &other);
        copy(&app, "two");
        let first = between.socket.connection(&app);
        copy_from(&app, "one", "helper.exe");
        app.until("the clip to wait", |app| {
            let lines = app.view.sync.lines.borrow();
            lines[&other.id].waiting.len() == 1
        });
        let reads = app.fake.reads();
        mark_the_last(&app);
        app.until("the mark", |app| app.fake.reads() > reads);
        app.catch_up();
        app.wait();
        // Nothing would hold up the next one.
        let peers = app.view.sync.peers().unwrap();
        let machine = peers.find(&other.id).unwrap();
        peers.add(machine.peer(), here(between.to));
        between.pass(first, |_, _| {});
        until(&app, "the first copy there", || !other.texts().is_empty());
        until(&app, "the end", || app.view.sync.lines.borrow().is_empty());
        assert_eq!(other.texts(), ["two"]);
        assert_eq!(app.lines(), ["one", "two"]);
    }

    #[test]
    fn a_mark_after_sync_was_turned_off_is_told() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        copy(&app, "secret");
        until(&app, "the copy there", || other.texts() == ["secret"]);
        turn(&app.view, false);
        mark_the_last(&app);
        until(&app, "the notice", || !footer(&app).is_empty());
        let said = footer(&app);
        assert!(said.contains("Laptop"), "{said}");
        assert!(said.contains("could not be taken back"), "{said}");
        // Nothing is opened for it.
        long_after(&app);
        assert_eq!(other.back(), [0; 0]);
        assert_eq!(app.lines(), ["one"]);
    }

    #[test]
    fn a_mark_after_the_history_was_changed_still_reaches_the_other_computer() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        copy(&app, "secret");
        until(&app, "the copy there", || other.texts() == ["secret"]);
        let number = other.numbers.borrow()[0];
        change_history(&app, &["next"]);
        mark_the_last(&app);
        until(&app, "the news there", || other.back() == [number]);
        assert_eq!(app.lines(), ["next"]);
        assert_eq!(footer(&app), "");
    }

    /// Its clips have the same numbers here.
    #[test]
    fn a_mark_in_the_next_history_takes_back_nothing_of_the_last_one() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        copy(&app, "two");
        until(&app, "the copy there", || other.texts() == ["two"]);
        app.select(0);
        let id = app.view.marked().clips[0].id;
        change_history(&app, &["next"]);
        copy_from(&app, "secret", "helper.exe");
        app.select(0);
        assert_eq!(app.view.marked().clips[0].id, id);
        app.fake.add_mark(vec![desk::source("helper.exe")]);
        app.view.on_event(hoardling_sys::Event::ClipboardChanged);
        app.until("the clip to go", |app| app.lines() == ["next"]);
        long_after(&app);
        assert_eq!(other.back(), [0; 0]);
        assert_eq!(other.texts(), ["two"]);
        assert_eq!(footer(&app), "");
    }

    /// Between the answer of the history and the sending it was copied again.
    #[test]
    fn a_clip_that_was_read_waits_if_it_can_still_be_marked() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        copy(&app, "two");
        app.select(0);
        let clip = app.view.marked().clips[0].id;
        app.catch_up();
        // The history is asked now, and its answer is not looked at yet.
        mock_elapsed_time(2 * SEND_AFTER);
        assert!(app.view.sync.young.borrow().is_empty());
        wait_for_a_mark(&app.view, clip);
        app.catch_up();
        let is_out = |app: &Hoardling| {
            let lines = app.view.sync.lines.borrow();
            lines[&other.id].going.as_ref().unwrap().out.is_some()
        };
        assert!(!is_out(&app));
        until(&app, "the copy there", || other.texts() == ["two"]);
    }

    /// Stands between two computers and passes on what they write once it is told to.
    struct Between {
        socket: Silent,
        to: u16,
    }

    impl Between {
        /// From now on this computer reaches the other one only through it.
        fn new(app: &Hoardling, other: &Other) -> Between {
            let peers = app.view.sync.peers().unwrap();
            let machine = peers.find(&other.id).unwrap();
            let socket = Silent::new();
            peers.add(machine.peer(), here(socket.port()));
            let to = machine.address.port();
            Between { socket, to }
        }

        /// `change` gets each message of the receiver with its number.
        fn pass(&self, stream: TcpStream, change: impl Fn(usize, &mut [u8]) + Send + 'static) {
            let there = TcpStream::connect(here(self.to)).unwrap();
            stream.set_read_timeout(None).unwrap();
            let (mut a, mut b) = (stream.try_clone().unwrap(), there.try_clone().unwrap());
            thread::spawn(move || {
                let _ = io::copy(&mut a, &mut b);
                let _ = b.shutdown(Shutdown::Write);
            });
            let (mut from, mut back) = (there, stream);
            thread::spawn(move || {
                for number in 0.. {
                    let mut length = [0; 2];
                    if from.read_exact(&mut length).is_err() {
                        break;
                    }
                    let mut message = vec![0; u16::from_be_bytes(length).into()];
                    if from.read_exact(&mut message).is_err() {
                        break;
                    }
                    change(number, &mut message);
                    let sent = back.write_all(&length);
                    if sent.and_then(|()| back.write_all(&message)).is_err() {
                        break;
                    }
                }
                let _ = back.shutdown(Shutdown::Both);
            });
        }
    }

    /// The other computer is slow to answer, and meanwhile something happens here.
    fn goes_after(change: impl FnOnce(&Hoardling, &Other)) -> bool {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        let between = Between::new(&app, &other);
        copy(&app, "secret");
        let stream = between.socket.connection(&app);
        change(&app, &other);
        app.catch_up();
        app.wait();
        between.pass(stream, |_, _| {});
        long_after(&app);
        other.texts() == ["secret"]
    }

    #[test]
    fn a_clip_that_waits_for_an_answer_goes_if_nothing_speaks_against_it() {
        assert!(goes_after(|app, _| {
            app.view.send(Job::Delete(vec![ClipId(1)]));
            app.until("the other clip to go", |app| app.lines() == ["secret"]);
            change_settings(app, |s| {
                s.skip_patterns = rule("other");
                s.never_send_apps = vec!["other.exe".into()];
            });
        }));
    }

    #[test]
    fn a_clip_that_was_deleted_meanwhile_does_not_go() {
        assert!(!goes_after(|app, _| {
            app.select(0);
            let id = app.view.marked().clips[0].id;
            app.view.send(Job::Delete(vec![id]));
            app.until("the clip to go", |app| app.lines() == ["one"]);
        }));
    }

    /// The other computer is slow to answer to the first of them.
    #[test]
    fn the_others_go_if_one_of_the_clips_was_deleted_meanwhile() {
        let app = on_with(&["one", "two", "three"]);
        let other = Other::of(&app, "Laptop", false);
        let between = Between::new(&app, &other);
        let ids = [1, 2, 3].map(ClipId);
        send_by_hand(&app.view, other.id, &ids);
        let first = between.socket.connection(&app);
        app.view.send(Job::Delete(vec![ids[0]]));
        for _ in 0..2 {
            between.pass(between.socket.connection(&app), |_, _| {});
        }
        assert!(is_closed(first));
        until(&app, "the end", || !footer(&app).is_empty());
        assert_eq!(other.texts(), ["two", "three"]);
        let said = footer(&app);
        assert!(said.starts_with("2 of 3 clips reached Laptop."), "{said}");
        assert!(said.contains("not in the history any more"), "{said}");
    }

    #[test]
    fn a_clip_that_is_to_be_wiped_or_to_expire_by_now_does_not_go() {
        type Mark = fn(&mut Store, ClipId);
        let wipe: Mark = |store, id| store.set_wipe_after_paste(&[id], true).unwrap();
        let expire: Mark = |store, id| {
            let later = now_ms() + 3_600_000;
            store.set_expires_at(&[id], Some(later)).unwrap();
        };
        for mark in [wipe, expire] {
            assert!(!goes_after(|app, _| {
                app.select(0);
                let id = app.view.marked().clips[0].id;
                in_store(app, move |store| mark(store, id));
            }));
        }
    }

    #[test]
    fn a_clip_of_a_history_that_was_closed_meanwhile_does_not_go() {
        // There is a clip with the same number in the next one.
        assert!(!goes_after(|app, _| change_history(app, &["next", "last"])));
    }

    #[test]
    fn a_clip_that_a_new_rule_leaves_out_does_not_go() {
        assert!(!goes_after(|app, _| {
            change_settings(app, |s| s.skip_patterns = rule("secret"));
        }));
        assert!(!goes_after(|app, _| {
            change_settings(app, |s| s.never_send_apps = vec!["notepad.exe".into()]);
        }));
    }

    /// A program can put a picture beside its text.
    #[test]
    fn a_picture_stays_if_it_is_turned_off_while_its_clip_waits() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        let between = Between::new(&app, &other);
        let both = Capture {
            formats: vec![
                desk::format("text/plain", "a table"),
                desk::format("image/png", "a picture of it"),
            ],
            ..desk::capture("")
        };
        app.fake.copy(both, vec![desk::source("notepad.exe")]);
        app.view.on_event(hoardling_sys::Event::ClipboardChanged);
        let first = between.socket.connection(&app);
        switch(&app.view, other.id, |all| all.send.images = false);
        between.pass(between.socket.connection(&app), |_, _| {});
        assert!(is_closed(first));
        let got = RefCell::new(None);
        until(&app, "the clip there", || {
            got.replace(other.got.try_recv().ok());
            got.borrow().is_some()
        });
        let Some(What::Clip(clip, Some(_))) = got.take().map(|got| got.what) else {
            panic!("no clip with a number");
        };
        assert_eq!(clip.formats, [desk::format("text/plain", "a table")]);
    }

    #[test]
    fn a_clip_does_not_go_once_a_switch_for_it_is_off() {
        assert!(!goes_after(|app, other| {
            switch(&app.view, other.id, |all| all.every_copy = false);
        }));
        assert!(!goes_after(|app, other| {
            switch(&app.view, other.id, |all| all.send.text = false);
        }));
        assert!(!goes_after(|app, _| turn(&app.view, false)));
        assert!(!goes_after(|app, other| forget(&app.view, other.id)));
    }

    /// The last word of the receiver says that the clip has arrived.
    #[test]
    fn a_spoiled_answer_does_not_hide_that_a_clip_can_be_there() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        let between = Between::new(&app, &other);
        copy(&app, "secret");
        let stream = between.socket.connection(&app);
        between.pass(stream, |number, message| {
            if number == 2 {
                message[0] ^= 1;
            }
        });
        until(&app, "the copy there", || other.texts() == ["secret"]);
        until(&app, "the end", || app.view.sync.lines.borrow().is_empty());
        let number = other.numbers.borrow()[0];
        mark_the_last(&app);
        between.pass(between.socket.connection(&app), |_, _| {});
        until(&app, "the news there", || other.back() == [number]);
    }

    #[test]
    fn a_clip_that_is_wiped_after_a_paste_does_not_go() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        in_store(&app, |store| {
            store.set_wipe_after_paste(&[ClipId(1)], true).unwrap();
        });
        copy(&app, "one");
        long_after(&app);
        copy(&app, "two");
        until(&app, "the next copy there", || !other.texts().is_empty());
        assert_eq!(other.texts(), ["two"]);
    }

    #[test]
    fn a_copy_from_an_app_that_is_left_out_by_now_does_not_go() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        copy_from(&app, "two", "private.exe");
        change_settings(&app, |s| s.skip_apps = vec!["private.exe".into()]);
        copy(&app, "three");
        until(&app, "the next copy there", || !other.texts().is_empty());
        long_after(&app);
        assert_eq!(other.texts(), ["three"]);
    }

    #[test]
    fn nothing_goes_or_comes_while_a_rule_cannot_be_used() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        copy(&app, "two");
        change_settings(&app, |s| s.skip_patterns = rule("("));
        long_after(&app);
        long_after(&app);
        assert_eq!(other.texts(), nothing());
        // A picture has no text that a rule could look at.
        let picture = Capture {
            formats: vec![desk::format("image/png", "a picture")],
            ..desk::capture("")
        };
        let sent = [other.send_clip(picture, 1), other.send("three", 2)];
        assert_eq!(sent, [Err(SendError::Refused), Err(SendError::Refused)]);
    }

    #[test]
    fn a_clip_with_its_own_expiry_time_goes_only_after_a_question() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        in_store(&app, |store| {
            let later = now_ms() + 3_600_000;
            store.set_expires_at(&[ClipId(1)], Some(later)).unwrap();
        });
        copy(&app, "one");
        long_after(&app);
        copy(&app, "two");
        until(&app, "the next copy there", || !other.texts().is_empty());
        assert_eq!(other.texts(), ["two"]);

        app.select(1);
        let command = format!("send-to:{}", other.id);
        assert!(app.view.run_on(&command, &app.view.marked()));
        let window = page(&app, SyncPage::SendTo);
        let data = window.global::<Syncing>();
        until(&app, "the answer", || {
            data.get_targets().iter().all(|row| !row.off)
        });
        rest(&app);
        app.press(Key::Return);
        page(&app, SyncPage::Warning);
        let warning = data.get_warning();
        assert!(warning.contains("will keep it"), "{warning}");
        app.press(Key::Tab);
        app.press(Key::Return);
        assert_eq!(message(&app), "Laptop has received 1 clip.");
        assert_eq!(other.texts(), ["two", "one"]);
    }

    #[test]
    fn a_clip_on_its_way_is_stopped_when_it_turns_out_to_be_private() {
        // The second one was there before, so it stays in the history. From the same program it could be
        // one more step of the first copy.
        for text in ["two", "one"] {
            let app = on_with(&["one"]);
            let other = Other::of(&app, "Laptop", true);
            let between = Between::new(&app, &other);
            copy_from(&app, text, "helper.exe");
            let stream = between.socket.connection(&app);
            mark_the_last(&app);
            app.until("the mark", |app| {
                let there = app.view.sync.there.borrow();
                there.iter().all(|sent| sent.unwanted)
            });
            between.pass(stream, |_, _| {});
            long_after(&app);
            assert_eq!(other.texts(), nothing());
            assert_eq!(app.lines(), ["one"]);
            // Nothing of the clip has gone out, so there is nothing to take back.
            assert!(between.socket.0.accept().is_err());
            assert_eq!(footer(&app), "");
        }
    }

    #[test]
    fn a_private_clip_that_the_other_computer_did_not_let_in_is_not_told() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        other.peers.set_switches(&other.us, Switches::default());
        copy(&app, "secret");
        until(&app, "the end", || {
            !app.view.sync.notice().text.is_empty() && app.view.sync.lines.borrow().is_empty()
        });
        mark_the_last(&app);
        app.until("the clip to go", |app| app.lines() == ["one"]);
        long_after(&app);
        assert_eq!(footer(&app), "");
    }

    /// The clip is there, but the mark comes before the answer that says so.
    #[test]
    fn a_private_clip_whose_answer_is_late_is_taken_back_or_told() {
        for sync_stays_on in [true, false] {
            let app = on_with(&["one"]);
            let other = Other::of(&app, "Laptop", true);
            let between = Between::new(&app, &other);
            copy(&app, "secret");
            let (answers, wait) = mpsc::channel::<()>();
            between.pass(between.socket.connection(&app), move |number, _| {
                if number == 2 {
                    let _ = wait.recv();
                }
            });
            until(&app, "the copy there", || other.texts() == ["secret"]);
            if !sync_stays_on {
                turn(&app.view, false);
            }
            mark_the_last(&app);
            app.until("the clip to go", |app| app.lines() == ["one"]);
            if sync_stays_on {
                between.pass(between.socket.connection(&app), |_, _| {});
                let number = other.numbers.borrow()[0];
                until(&app, "the news there", || other.back() == [number]);
                assert_eq!(footer(&app), "");
            } else {
                until(&app, "the notice", || !footer(&app).is_empty());
                assert!(footer(&app).contains("Laptop"), "{}", footer(&app));
            }
            drop(answers);
        }
    }

    #[test]
    fn the_notice_names_a_computer_that_was_forgotten() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", true);
        copy(&app, "secret");
        until(&app, "the copy there", || other.texts() == ["secret"]);
        forget(&app.view, other.id);
        long_after(&app);
        mark_the_last(&app);
        until(&app, "the notice", || !footer(&app).is_empty());
        assert!(footer(&app).contains("Laptop"), "{}", footer(&app));
    }

    #[test]
    fn several_steps_of_one_copy_are_sent_once_and_for_all_their_apps() {
        let app = on_with(&["one"]);
        app.view.change_settings(Settings {
            never_send_apps: vec!["private.exe".into()],
            ..app.view.settings()
        });
        let other = Other::of(&app, "Laptop", true);
        let steps = [
            ("a secret", "private.exe"),
            ("a secret", "helper.exe"),
            ("two", "notepad.exe"),
            ("two", "notepad.exe"),
        ];
        for (text, program) in steps {
            copy_from(&app, text, program);
            app.wait();
        }
        until(&app, "the copy there", || !other.texts().is_empty());
        long_after(&app);
        assert_eq!(other.texts(), ["two"]);
    }

    #[test]
    fn no_clip_of_the_next_history_goes_in_the_place_of_one_from_the_last() {
        let app = on_with(&["one"]);
        let silent = Silent::new();
        add(&app, "Laptop", [7; 32], silent.port(), true);
        copy(&app, "two");
        app.view.send(Job::Reopen(alone(|| {
            let mut other = Store::in_memory().unwrap();
            for text in ["not this", "nor this"] {
                other.add(&desk::capture(text)).unwrap();
            }
            let nothing: Call = Box::new(|_| {});
            (Some(other), nothing)
        })));
        app.until("the other history", |app| {
            app.lines() == ["nor this", "not this"]
        });
        long_after(&app);
        assert!(silent.0.accept().is_err());
        assert!(app.view.sync.lines.borrow().is_empty());
    }

    /// What takes the clips, without the thread of the history behind it.
    fn taker(dir: &TempDir) -> (Taker, PeerId, Receiver<Job>) {
        let peers = Peers::load(dir.path(), Some(&[])).unwrap();
        let (name, public) = ("Laptop".to_string(), [7; 32]);
        let from = peers.add(Peer { name, public }, here(1));
        let mut all = Switches::default();
        all.receive = ALL;
        peers.set_switches(&from, all);
        let loaded = Settings::load(Path::new("no such folder"));
        let lang = Arc::new(Lang::new("en", &[]));
        let recording = Arc::new(Recording::new(&loaded, lang));
        let door = Arc::new(Door::new(Rules::new(recording, &loaded.settings)));
        let (jobs, queue) = mpsc::channel();
        let taker = Taker {
            turn: door.turn(true),
            door,
            peers,
            jobs,
            post: Arc::new(|_| {}),
        };
        (taker, from, queue)
    }

    fn a_file(dir: &TempDir, from: PeerId) -> (PathBuf, Received) {
        let file = dir.path().join("a.txt");
        fs::write(&file, "a").unwrap();
        let clip = Capture {
            formats: vec![desk::format("text/uri-list", &to_uri(&file))],
            ..desk::capture("")
        };
        let what = What::Clip(clip, Some(1));
        (file, Received { from, what })
    }

    type Change = dyn Fn(&Taker, PeerId);

    #[test]
    fn what_came_before_sync_or_its_kind_was_turned_off_is_not_saved() {
        let turn_off = |taker: &Taker, _: PeerId| {
            taker.door.turn(false);
        };
        let no_files = |taker: &Taker, from: PeerId| {
            let mut switches = taker.peers.switches(&from);
            switches.receive.files = false;
            taker.peers.set_switches(&from, switches);
        };
        let forget = |taker: &Taker, from: PeerId| taker.peers.remove(&from);
        let changes: [&Change; 4] = [&|_, _| {}, &turn_off, &no_files, &forget];
        for (at, change) in changes.into_iter().enumerate() {
            let dir = tempfile::tempdir().unwrap();
            let (taker, from, queue) = taker(&dir);
            let (file, received) = a_file(&dir, from);
            assert!(taker.take(received));
            let Ok(Job::Received(arrived)) = queue.try_recv() else {
                panic!("nothing was handed over");
            };
            change(&taker, from);
            let mut store = Store::in_memory().unwrap();
            drop(arrived.settle(&mut store).unwrap());
            let is_kept = at == 0;
            assert_eq!(store.clips().unwrap() == 1, is_kept, "{at}");
            assert_eq!(file.exists(), is_kept, "{at}");
        }
    }

    #[test]
    fn the_files_of_a_clip_that_is_not_taken_are_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let (taker, from, queue) = taker(&dir);
        taker.door.inside().is_locked = true;
        let (file, received) = a_file(&dir, from);
        assert!(!taker.take(received));
        assert!(!file.exists());
        taker.door.inside().is_locked = false;
        // The thread of the history has ended.
        drop(queue);
        let (file, received) = a_file(&dir, from);
        assert!(!taker.take(received));
        assert!(!file.exists());
    }

    #[test]
    fn a_change_on_the_screen_is_kept_for_the_next_start() {
        let app = on_with(&["one"]);
        let other = Other::of(&app, "Laptop", false);
        app.view.go(Screen::Sync, "");
        let window = page(&app, SyncPage::List);
        app.press(Key::Return);
        page(&app, SyncPage::Computer);
        let (data, id) = (window.global::<Syncing>(), other.id);
        assert!(data.get_computer().send_text);
        data.invoke_switched(id.to_string().into(), SyncSwitch::SendText, false);
        data.invoke_rename(id.to_string().into(), "Mira".into());
        let saved = || Peers::load(app.dir.path(), Some(&[])).unwrap().find(&id);
        until(&app, "the file", || {
            saved().is_some_and(|saved| saved.name == "Mira" && !saved.switches.send.text)
        });
        until(&app, "the change on the screen", || {
            let computer = data.get_computer();
            !computer.send_text && computer.name == "Mira"
        });

        data.invoke_ask_forget(id.to_string().into());
        page(&app, SyncPage::Forget);
        assert!(data.get_forget_question().contains("Mira"));
        app.press(Key::Tab);
        app.press(Key::Return);
        page(&app, SyncPage::List);
        until(&app, "the empty list", || {
            data.get_computers().row_count() == 0
        });
        assert!(saved().is_none());
        assert!(other.send("two", 1).is_err());
    }

    #[test]
    fn the_mark_is_still_on_a_computer_after_its_page() {
        let app = on_with(&["one"]);
        add(&app, "Laptop", [7; 32], 1, false);
        let second = add(&app, "Study", [8; 32], 1, false).to_string();
        app.view.go(Screen::Sync, "");
        let window = page(&app, SyncPage::List);
        let data = window.global::<Syncing>();
        app.press(Key::DownArrow);
        for _ in 0..2 {
            app.press(Key::Return);
            page(&app, SyncPage::Computer);
            assert_eq!(data.get_computer().id, second.as_str());
            app.press(Key::Escape);
            page(&app, SyncPage::List);
            assert_eq!(data.get_marked(), second.as_str());
        }
    }

    fn show_a_code(app: &Hoardling) -> (MainWindow, u16, String) {
        assert!(app.view.run_on("pair", &Here::default()));
        page(app, SyncPage::Role);
        app.press(Key::Return);
        let window = page(app, SyncPage::Offering);
        let data = window.global::<Syncing>();
        let port = data.get_port_shown().parse().unwrap();
        let code = data.get_code_shown().replace(' ', "");
        (window, port, code)
    }

    #[test]
    fn a_code_pairs_another_computer_and_its_page_follows() {
        let app = on_with(&["one"]);
        let (window, port, code) = show_a_code(&app);
        let dir = tempfile::tempdir().unwrap();
        let theirs = Peers::load(dir.path(), Some(&[])).unwrap();
        let (tell, told) = mpsc::channel();
        sync_net::join_pair(
            &theirs,
            "Laptop",
            &code,
            here(port),
            Arc::default(),
            move |result| {
                let _ = tell.send(result.is_ok());
            },
        );
        until(&app, "the end of pairing", || {
            let data = window.global::<Syncing>();
            data.get_page() == SyncPage::Message && !data.get_busy()
        });
        assert_eq!(told.recv_timeout(PATIENCE), Ok(true));
        let data = window.global::<Syncing>();
        assert!(message(&app).starts_with("Laptop is paired."));
        assert_eq!(data.get_code_shown(), "");
        until(&app, "the file", || {
            Peers::load(app.dir.path(), Some(&[])).unwrap().list().len() == 1
        });
        app.press(Key::Return);
        page(&app, SyncPage::Computer);
        assert_eq!(data.get_computer().name, "Laptop");
        // Nothing goes there before the person wants it.
        assert!(!data.get_computer().every_copy_on);
    }

    #[test]
    fn a_code_ends_with_esc_and_after_some_minutes() {
        let app = on_with(&["one"]);
        let (window, port, _) = show_a_code(&app);
        let data = window.global::<Syncing>();
        app.press(Key::Escape);
        page(&app, SyncPage::Role);
        assert_eq!(data.get_code_shown(), "");
        until(&app, "the closed port", || is_free(port));

        app.press(Key::Return);
        page(&app, SyncPage::Offering);
        let port: u16 = data.get_port_shown().parse().unwrap();
        mock_elapsed_time(Duration::from_secs(5 * 60));
        assert!(message(&app).starts_with("Nobody used the code in time."));
        assert_ne!(data.get_again_help().label, "");
        until(&app, "the closed port", || is_free(port));
    }

    #[test]
    fn nobody_pairs_while_the_history_is_locked() {
        let app = on_with(&["one"]);
        let (window, port, _) = show_a_code(&app);
        app.view.set_no_history(true);
        until(&app, "the closed port", || is_free(port));
        app.press(Key::Escape);
        page(&app, SyncPage::Role);
        app.press(Key::Return);
        let locked = "Nobody can pair while the history is locked.";
        assert!(message(&app).starts_with(locked), "{}", message(&app));
        let data = window.global::<Syncing>();
        assert_eq!(data.get_code_shown(), "");

        let to = Silent::new();
        join(
            &app.view,
            here(to.port()),
            "12345678".into(),
            Arc::default(),
        );
        app.catch_up();
        app.wait();
        assert!(to.0.accept().is_err());
    }

    /// The other one has the same key, so it could send here and nobody would see it in the list.
    #[test]
    fn a_copy_of_this_data_folder_is_not_paired() {
        let app = on_with(&["one"]);
        let us = app.view.sync.peers().unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::copy(app.dir.path().join("sync.key"), dir.path().join("sync.key")).unwrap();
        let theirs = Peers::load(dir.path(), Some(&[])).unwrap();
        let me = Peer {
            name: "Copy".into(),
            public: us.identity().public(),
        };
        let id = us.add(me, here(1));
        paired(&app.view, &us, 0, true, Ok(id));
        app.wait();
        let saved = Peers::load(app.dir.path(), Some(&[])).unwrap();
        assert!(us.list().is_empty() && saved.list().is_empty());
        let port = app.view.sync.listens().unwrap();
        let sent = hoardling_sync::send(
            TcpStream::connect(here(port)).unwrap(),
            theirs.identity(),
            &Peer {
                name: "Copy".into(),
                public: us.identity().public(),
            },
            &[desk::format("text/plain", "from the copy")],
        );
        assert!(sent.is_err());
    }

    #[test]
    fn a_code_ends_when_the_screen_is_left() {
        let app = on_with(&["one"]);
        let (window, port, _) = show_a_code(&app);
        app.view.close();
        until(&app, "the closed port", || is_free(port));
        assert_eq!(window.global::<Syncing>().get_code_shown(), "");
    }

    #[test]
    fn what_is_typed_is_looked_at_and_esc_ends_the_wait() {
        let app = on_with(&["one"]);
        assert!(app.view.run_on("pair", &Here::default()));
        let window = page(&app, SyncPage::Role);
        let data = window.global::<Syncing>();
        data.invoke_enter_code();
        page(&app, SyncPage::Typing);
        let write = |field, text: &str| {
            match field {
                SyncField::Address => data.set_address(text.into()),
                SyncField::Port => data.set_port(text.into()),
                SyncField::Code => data.set_code(text.into()),
            }
            data.invoke_typed(field, text.into());
        };
        write(SyncField::Address, "127.0.0.1");
        assert_ne!(data.get_address_wrong(), "");
        write(SyncField::Address, "10.255.255.1");
        assert_eq!(data.get_address_wrong(), "");
        write(SyncField::Port, "50000");
        assert!(data.get_join_locked());
        write(SyncField::Code, "1234 5678");
        assert!(!data.get_join_locked());
        data.invoke_join();
        assert_eq!(data.get_page(), SyncPage::Message);
        assert!(data.get_busy());
        assert!(window.global::<Syncing>().invoke_escape());
        assert_eq!(data.get_page(), SyncPage::Typing);
        assert_eq!(data.get_address(), "10.255.255.1");
        assert_eq!(data.get_code(), "");
        // What comes of it now is not for this page.
        long_after(&app);
        assert_eq!(data.get_page(), SyncPage::Typing);
    }

    #[test]
    fn an_administrator_hears_why_there_is_no_sync() {
        let app = Hoardling::open_with(&["one"]);
        let run = &app.view.sync;
        run.state.set(State::Starting);
        not_started(&app.view, run.door.turn(true), Trouble::Elevated);
        assert_eq!(run.state(), State::Elevated);
        let find = |id| commands::find(id).unwrap();
        for id in ["unpair", "send-to"] {
            let applies = (find(id).applies)(&app.view, &app.view.marked());
            assert_eq!(applies, Applies::Because("note.admin-sync"), "{id}");
        }
        app.view.go(Screen::Sync, "");
        let window = page(&app, SyncPage::Off);
        let words = window.global::<Syncing>().get_off_words();
        assert!(words.contains("administrator"), "{words}");
    }

    #[test]
    fn a_port_that_is_taken_is_told_and_sending_still_works() {
        let taken = TcpListener::bind(("0.0.0.0", 0)).unwrap();
        let app = Hoardling::open_with(&["one"]);
        app.view.sync.port.set(taken.local_addr().unwrap().port());
        turn(&app.view, true);
        app.until("the notice", |app| !footer(app).is_empty());
        assert_eq!(app.view.sync.listens(), None);
        assert_eq!(app.view.sync.state(), State::Runs);
        let health = app.view.health.borrow().status().clone();
        assert_eq!(health.sync, Some(Problem::SyncPort));
        app.view.go(Screen::Sync, "");
        let window = page(&app, SyncPage::List);
        let notice = window.global::<Syncing>().get_notice();
        assert_eq!(notice, app.view.sync.trouble().as_str());
    }
}
