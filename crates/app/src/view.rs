use crate::cli::Command;
use crate::clipboard::{self, Done, Requests, is_late};
use crate::cues;
use crate::direction::is_rtl;
use crate::health::{self, Health, HotkeyFault, Unlogged};
use crate::instance::{Answer, wait_for_the_end};
use crate::lang::Lang;
use crate::preview::{Content, Preview};
use crate::recording::Recording;
use crate::settings::{self, Loaded, Settings};
use crate::startup::{LoginEntry, WIN_V_GIVEN_BACK, check_login_entry, win_v_failed};
use crate::worker::{self, Job, Reply, now_ms};
use crate::{ClipRow, MainWindow, PreviewData, PreviewFile, PreviewKind, Theme};
use hoardling_core::{ClipId, Kind, Row, Store};
use hoardling_sys::language::ui_languages;
use hoardling_sys::{
    Blocked, Error, Event, Pasted, Platform, session_end, utc_offset_minutes, wake,
};
use slint::language::{ColorScheme, KeyboardModifiers};
use slint::platform::Key;
use slint::{
    CloseRequestResponse, Color, ComponentHandle, Image, ModelRc, PhysicalSize, PlatformError,
    SharedString, Timer, TimerMode, VecModel,
};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use std::{io, mem};

/// The hotkeys that open and close the window.
const WINDOW_KEY: u32 = 1;
const WIN_V: u32 = 2;
const MOST_ROWS: u32 = 1000;
/// These go on while their key is held.
const MOVES: [&str; 12] = [
    "up",
    "down",
    "page-up",
    "page-down",
    "first",
    "last",
    "extend-up",
    "extend-down",
    "scroll-up",
    "scroll-down",
    "scroll-page-up",
    "scroll-page-down",
];
const CUT_SHORT: &str = "Not everything was searched, so a clip may be missing.";
const TOO_LATE: &str = "The last clip was ready too late, so it was not pasted.";
const TOO_LATE_TO_PASTE: &str =
    "The last clip was ready too late to be pasted, so it was only copied.";
/// An import or a program that holds the clipboard does not keep Hoardling from ending.
const QUIT_WAIT: Duration = Duration::from_secs(5);
/// Windows ends a program that keeps the end of the session waiting for 5 seconds, and `finish`
/// waits up to twice as long as this.
const FINISH_WAIT: Duration = Duration::from_secs(2);

/// Less than the client on the other side waits for its answer.
const OBEY_WAIT: Duration = Duration::from_secs(5);

/// A screen reader hears the number of matches this long after the last rows of a search. Sooner it
/// would break off after every key.
const SAY_MATCHES: Duration = Duration::from_millis(500);

/// Until then a window that was closed opens again at once. After it the memory counts for more.
const PUT_AWAY: Duration = Duration::from_secs(60);

/// Something to do on the UI thread, in turn with everything else there.
pub type Call = Box<dyn FnOnce(&Rc<View>) + Send>;

thread_local! {
    static VIEW: RefCell<Option<Rc<View>>> = const { RefCell::new(None) };
}

/// Works from any thread. Does nothing when the app is not running.
pub fn post(call: Call) {
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(view) = VIEW.with_borrow(Clone::clone) {
            call(&view);
        }
    });
}

/// Hands a command from the command line to `post`. Runs on the thread of the channel, which must not
/// panic and answers nobody else in the meantime, so long work belongs to the worker. Does not come
/// back from `quit`, nor from anything else once Hoardling is ending: a start that hears the end of
/// it takes the place itself.
pub fn obey(command: Command, gate: &Gate, post: impl FnOnce(Call)) -> Answer {
    if gate.ending.load(Ordering::SeqCst) {
        wait_for_the_end();
    }
    let quits = command == Command::Quit;
    let call: Call = match command {
        Command::Start { hidden: true } => return Ok(Vec::new()),
        Command::Start { hidden: false } | Command::Show => Box::new(|view| view.open()),
        Command::Hide => Box::new(|view| view.close()),
        Command::Pause => {
            return obey_in_turn(post, |view, tell| {
                view.pause(true);
                let _ = tell.send(Ok(Vec::new()));
            });
        }
        Command::Resume => {
            return obey_in_turn(post, |view, tell| {
                view.pause(false);
                // Behind the call that ends the pause.
                (view.post)(Box::new(move |view| {
                    let _ = tell.send(if view.is_paused() {
                        Err("Hoardling still records nothing, and its window says why".into())
                    } else {
                        Ok(Vec::new())
                    });
                }));
            });
        }
        Command::Quit => Box::new(|view| view.quit()),
        _ => return Err("this version of Hoardling cannot do that yet".into()),
    };
    post(call);
    if quits {
        wait_for_the_end();
    }
    Ok(Vec::new())
}

/// For what somebody relies on as soon as they hear "ok".
fn obey_in_turn(
    post: impl FnOnce(Call),
    work: impl FnOnce(&Rc<View>, Sender<Answer>) + Send + 'static,
) -> Answer {
    let (tell, told) = mpsc::channel();
    post(Box::new(move |view| work(view, tell)));
    told.recv_timeout(OBEY_WAIT).unwrap_or_else(|_| {
        Err("Hoardling has not done this yet, because it is busy or about to end".into())
    })
}

/// Says why Hoardling cannot run. Closing that window or Esc calls `quit`, and leaving it for another
/// one does nothing, since there is no icon in the tray to come back with.
pub fn give_up(why: &str, quit: impl Fn() + Clone + 'static) -> Option<MainWindow> {
    let Ok(window) = MainWindow::new() else {
        quit();
        return None;
    };
    window.set_loading(true);
    window.set_notice(sentence(why).into());
    let on_escape = quit.clone();
    window.on_key(move |text, _, _| {
        let is_escape = text == SharedString::from(Key::Escape);
        if is_escape {
            on_escape();
        }
        is_escape
    });
    let on_close = quit.clone();
    window.window().on_close_requested(move || {
        on_close();
        CloseRequestResponse::HideWindow
    });
    if window.show().is_err() {
        quit();
    }
    Some(window)
}

/// What the thread of the command line has to know of the view.
#[derive(Default)]
pub struct Gate {
    /// Whether the command line may do more than open the window.
    pub control_on: AtomicBool,
    /// Hoardling is about to end, whoever asked for it.
    ending: AtomicBool,
}

/// Connects the window, the worker and the system. It belongs to the UI thread, and nothing in
/// it waits: long work goes to one of the other two threads and comes back through a `Call`.
pub struct View {
    platform: Box<dyn Platform>,
    post: Rc<dyn Fn(Call)>,
    /// Where the settings are saved.
    dir: PathBuf,
    loaded: RefCell<Loaded>,
    lang: RefCell<Arc<Lang>>,
    gate: Arc<Gate>,
    jobs: Sender<Job>,
    clipboard: Requests,
    /// Gets something once the history is closed.
    ended: Receiver<()>,
    watches: RefCell<Option<(session_end::Watch, wake::Watch)>>,
    /// It stays for a while after it was closed.
    window: RefCell<Option<MainWindow>>,
    put_away: Timer,
    size: Cell<Option<PhysicalSize>>,
    /// The clips in the window, without their text.
    rows: RefCell<Vec<Row>>,
    model: RefCell<Rc<VecModel<ClipRow>>>,
    /// With the time that its preview tells.
    previewed: Cell<Option<(ClipId, i64)>>,
    /// The last list that was asked for. Answers with another number are too late.
    ticket: Cell<u64>,
    search: Cell<Search>,
    /// The moves and the paste since the search began. They are meant for its rows, not for the
    /// ones that happen to be there still.
    waiting: RefCell<Vec<SharedString>>,
    /// The person has clicked a row since the search began, so the keys are for the rows they see.
    clicked: Cell<bool>,
    saying: Timer,
    /// What to say when the window opens.
    notice: RefCell<String>,
    health: RefCell<Health>,
    /// The hotkeys that are not there, for example because another program has them.
    missing_keys: RefCell<Vec<u32>>,
    /// What the person knows about them.
    told_of_keys: RefCell<Vec<String>>,
    paused: Cell<bool>,
    /// What was said about the rule that cannot be used, if nothing but that rule keeps the recording
    /// from going on.
    broken_rule: RefCell<Option<String>>,
    /// The end of the pause is on its way.
    resuming: Cell<bool>,
    permission: Cell<Permission>,
}

/// How far the search is that is in the field. Until it is done the window has the rows of an
/// earlier one, and the next rows start at the top.
#[derive(Clone, Copy, Default, PartialEq)]
enum Search {
    #[default]
    UnderWay,
    Failed,
    Done,
}

#[derive(Clone, Copy, PartialEq)]
enum Permission {
    NotNeeded,
    /// Our own sentence is in the window. The system's question follows when that closes, since
    /// it would take the focus away and close it at once.
    AskNext,
    Asked,
}

impl View {
    /// `dir` is where `loaded` comes from. `post` gets the answers of the other threads to the UI
    /// thread.
    pub fn new(
        dir: &Path,
        store: Store,
        loaded: Loaded,
        platform: Box<dyn Platform>,
        post: impl Fn(Call) + Clone + Send + 'static,
    ) -> io::Result<Rc<View>> {
        let lang = language(&loaded.settings);
        let recording = Arc::new(Recording::new(&loaded, lang.clone()));
        let problem = recording.problem();
        let (answer, later) = (post.clone(), post.clone());
        let (end, ended) = mpsc::channel();
        let jobs = worker::spawn(store, &loaded.settings, move |reply| {
            if matches!(reply, Reply::Stopped) {
                let _ = end.send(());
            }
            answer(Box::new(move |view| view.on_reply(reply)));
        })?;
        let done = move |done| post(Box::new(move |view| view.on_clipboard(done)));
        let clipboard = clipboard::spawn(platform.clipboard(), recording, jobs.clone(), done)?;
        let view = Rc::new(View {
            platform,
            post: Rc::new(later),
            dir: dir.to_path_buf(),
            gate: Arc::new(Gate {
                control_on: AtomicBool::new(loaded.settings.command_line),
                ending: AtomicBool::default(),
            }),
            loaded: RefCell::new(loaded),
            lang: RefCell::new(lang),
            jobs,
            clipboard,
            ended,
            watches: RefCell::default(),
            window: RefCell::default(),
            put_away: Timer::default(),
            size: Cell::default(),
            rows: RefCell::default(),
            model: RefCell::default(),
            previewed: Cell::default(),
            ticket: Cell::default(),
            search: Cell::default(),
            waiting: RefCell::default(),
            clicked: Cell::default(),
            saying: Timer::default(),
            notice: RefCell::default(),
            health: RefCell::default(),
            missing_keys: RefCell::default(),
            told_of_keys: RefCell::default(),
            paused: Cell::default(),
            broken_rule: RefCell::default(),
            resuming: Cell::default(),
            permission: Cell::new(Permission::NotNeeded),
        });
        view.start(problem);
        Ok(view)
    }

    /// From now on `post` finds this view.
    pub fn install(self: &Rc<Self>) {
        VIEW.set(Some(self.clone()));
    }

    /// Lets go of the tray icon and the hotkeys. Comes after the event loop has ended.
    pub fn uninstall() {
        VIEW.take();
    }

    /// With what keeps the recording from starting.
    fn start(&self, rule_problem: Option<String>) {
        let loaded = self.loaded.borrow();
        if let Some(problem) = &loaded.problem {
            self.tell(&sentence(&format!("About the settings: {problem}")));
        }
        if loaded.pause_recording {
            self.tell("To record again, switch off \"Pause recording\" in the tray menu.");
        }
        if let Some(problem) = &rule_problem {
            self.tell(problem);
        }
        if loaded.pause_recording || rule_problem.is_some() {
            self.pause(true);
        }
        if !loaded.pause_recording {
            self.broken_rule.replace(rule_problem);
        }
        let mut keys = vec![WINDOW_KEY];
        if loaded.settings.win_v {
            keys.push(WIN_V);
        }
        drop(loaded);
        self.missing_keys.replace(keys);
        self.set_missing_keys();
    }

    /// The way in for every change that the person makes to the settings. It is saved, and
    /// everything that has read them at the start goes by the new ones from now on.
    pub fn change_settings(self: &Rc<Self>, settings: Settings) {
        let (old, saved) = {
            let mut loaded = self.loaded.borrow_mut();
            let old = mem::replace(&mut loaded.settings, settings.clone());
            (old, loaded.save(&self.dir))
        };
        if let Err(e) = saved {
            self.tell(&sentence(&format!(
                "The settings could not be saved, so the change is gone after the next start: {e}"
            )));
        }
        if settings.language != old.language {
            self.lang.replace(language(&settings));
        }
        self.gate
            .control_on
            .store(settings.command_line, Ordering::SeqCst);
        self.follow_rules();
        self.follow_keys(&old, &settings);
        if settings.autostart != old.autostart {
            // The person has decided, so it does not matter what is there.
            self.on_login_entry(Ok(if settings.autostart {
                LoginEntry::Missing
            } else {
                LoginEntry::Current
            }));
        }
        if let Some(window) = &*self.window.borrow() {
            dress(window, &settings);
        }
        if let Some(window) = self.window() {
            self.show_keys(&window);
            self.previewed.take();
            self.preview();
        }
        self.send(Job::Settings(Box::new(settings)));
    }

    /// A rule that was mended ends the pause that it caused, and no other one.
    fn follow_rules(&self) {
        let recording = Recording::new(&self.loaded.borrow(), self.lang.borrow().clone());
        let problem = recording.problem();
        self.clipboard.set_recording(Arc::new(recording));
        let old = self.broken_rule.take();
        if let Some(old) = &old {
            self.take_back(old);
        }
        match problem {
            Some(problem) if old.is_some() || !self.paused.get() => {
                self.stop_recording();
                self.tell(&problem);
                self.broken_rule.replace(Some(problem));
            }
            None if old.is_some() => self.pause(false),
            _ => {}
        }
    }

    fn follow_keys(&self, old: &Settings, new: &Settings) {
        let mut missing = self.missing_keys.take();
        missing.retain(|id| *id != WIN_V || new.win_v);
        if new.hotkey != old.hotkey && !missing.contains(&WINDOW_KEY) {
            missing.push(WINDOW_KEY);
        }
        if new.win_v && !old.win_v {
            missing.push(WIN_V);
        }
        self.missing_keys.replace(missing);
        if old.win_v && !new.win_v {
            let cleared = self.platform.clear_hotkey(WIN_V);
            match self.platform.give_back_win_v().and(cleared) {
                Ok(()) => self.tell(WIN_V_GIVEN_BACK),
                Err(e) => self.tell(&win_v_failed(&e)),
            }
        }
        self.look_after_keys();
    }

    /// Gives the sentences about those that are still missing.
    fn set_missing_keys(&self) -> Vec<String> {
        let mut refused = Vec::new();
        self.missing_keys.borrow_mut().retain(|id| {
            let (command, keys, set) = match *id {
                WINDOW_KEY => {
                    let keys = self.loaded.borrow().settings.hotkey.clone();
                    let set = self.platform.set_hotkey(WINDOW_KEY, &keys);
                    ("hotkey", keys, set)
                }
                _ => ("win-v", "Win+V".into(), self.take_win_v()),
            };
            let Err(why) = set else { return false };
            refused.push(HotkeyFault {
                command: command.into(),
                keys: Unlogged(keys),
                why: why.into(),
            });
            true
        });
        let mut health = self.health.borrow_mut();
        health.handle(health::Event::Hotkeys(refused));
        let lang = self.lang.borrow();
        let problems = health.status().hotkeys.iter();
        problems
            .map(|p| format!("{} {}", p.sentence(&lang), p.todo(&lang)))
            .collect()
    }

    /// The program that had a hotkey may have ended since. Says nothing twice.
    fn look_after_keys(&self) {
        let problems = self.set_missing_keys();
        let told = self.told_of_keys.replace(problems.clone());
        for problem in problems.iter().filter(|p| !told.contains(p)) {
            self.tell(problem);
        }
    }

    /// The system may have dropped the hotkeys while the computer slept, and on a Mac the worker did
    /// not see the time go by in which clips had to leave.
    pub fn on_woke(&self) {
        self.send(Job::Purge);
        let lost = self.platform.register_again();
        let mut missing = self.missing_keys.borrow_mut();
        for (id, _) in lost {
            if !missing.contains(&id) {
                missing.push(id);
            }
        }
        drop(missing);
        self.set_missing_keys();
    }

    /// Asks the system to tell when the session ends and when the computer wakes up. Belongs to the main thread, and nothing is
    /// told any more once the view is gone.
    pub fn watch_the_session(self: &Rc<Self>) {
        let view = Rc::downgrade(self);
        let finish = move || {
            if let Some(view) = view.upgrade() {
                view.finish();
            }
        };
        let woken = Rc::downgrade(self);
        let woke = move || {
            // It runs in the middle of a system call.
            if let Some(view) = woken.upgrade() {
                (view.post)(Box::new(|view| view.on_woke()));
            }
        };
        let watches = wake::watch(Box::new(woke)).and_then(|wake| {
            let end = session_end::watch(&wake, Box::new(finish))?;
            Ok((end, wake))
        });
        match watches {
            Ok(watches) => drop(self.watches.replace(Some(watches))),
            Err(e) => self.tell(&sentence(&format!(
                "Hoardling cannot tell when the computer sleeps or shuts down, so hotkeys may stop working after sleep, and a copy made right before the end can be lost: {e}"
            ))),
        }
    }

    /// Puts the entry for the start at login right, once at each start. `found` is what
    /// `autostart::current` answers, which can take long and so is asked on another thread. Not for
    /// settings that could not be read.
    pub fn on_login_entry(&self, found: Result<LoginEntry, Error>) {
        let wanted = self.loaded.borrow().settings.autostart;
        let checked = check_login_entry(wanted, found, |on| self.platform.set_autostart(on));
        if let Some((what, why)) = checked.failed {
            self.tell(&format!("{what} {}", sentence(&why)));
        }
    }

    fn take_win_v(&self) -> Result<(), Error> {
        if self.platform.take_win_v()? {
            return self.platform.set_hotkey(WIN_V, "Win+V");
        }
        self.tell("Win+V opens Hoardling once you have signed in to Windows again.");
        Ok(())
    }

    pub fn on_event(self: &Rc<Self>, event: Event) {
        match event {
            Event::ClipboardChanged if self.paused.get() => {}
            Event::ClipboardChanged => self.clipboard.read(),
            Event::Hotkey(WINDOW_KEY | WIN_V) if self.is_open() => self.close(),
            Event::Hotkey(WINDOW_KEY | WIN_V) | Event::TrayOpen => self.open(),
            Event::Hotkey(_) => {}
            Event::TrayPause => self.pause(!self.paused.get() || self.resuming.get()),
            Event::TrayQuit => self.quit(),
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused.get()
    }

    pub fn gate(&self) -> Arc<Gate> {
        self.gate.clone()
    }

    pub fn is_open(&self) -> bool {
        self.window().is_some()
    }

    /// The window, if it is open.
    pub fn window(&self) -> Option<MainWindow> {
        let window = self.window.borrow();
        let open = window.as_ref().filter(|w| w.window().is_visible());
        open.map(MainWindow::clone_strong)
    }

    pub fn open(self: &Rc<Self>) {
        if !self.is_open() {
            self.platform.remember_target();
        }
        self.show();
    }

    fn show(self: &Rc<Self>) {
        if !self.is_open() {
            self.clipboard.opened();
            self.look_after_keys();
            // The search runs while the window is being built.
            self.search.set(Search::UnderWay);
            self.clicked.set(false);
            self.list("");
            if self.window.borrow().is_none() {
                // Without a window there is nothing to say it in.
                let Ok(window) = self.build() else { return };
                self.window.replace(Some(window));
            }
        }
        let window = self.window.borrow().as_ref().map(MainWindow::clone_strong);
        if let Some(window) = window {
            if !window.window().is_visible() {
                window.set_loading(true);
                window.set_notice(self.notice.take().into());
            }
            let _ = window.show();
            self.platform.come_forward();
        }
    }

    fn build(self: &Rc<Self>) -> Result<MainWindow, PlatformError> {
        let window = MainWindow::new()?;
        dress(&window, &self.loaded.borrow().settings);
        // Without an answer a preview of code stays empty.
        window.on_wrap_code(cues::wrap_code);
        if let Some(size) = self.size.get() {
            window.window().set_size(size);
        }
        let view = Rc::downgrade(self);
        let with = move |f: &dyn Fn(&Rc<View>)| {
            if let Some(view) = view.upgrade() {
                f(&view);
            }
        };
        let keyed = Rc::downgrade(self);
        window.on_key(move |text, held, repeated| {
            let view = keyed.upgrade();
            view.is_some_and(|view| view.on_key(&text, &held, repeated))
        });
        let view = with.clone();
        window.on_search(move |_| view(&|view| view.on_search()));
        let view = with.clone();
        window.on_moved(move |_, _| view(&|view| view.on_moved()));
        let view = with.clone();
        window.on_preview_resized(move || view(&|view| view.on_resized()));
        let view = with.clone();
        window.on_chosen(move |index, plain| view(&|view| view.on_chosen(index, plain)));
        let view = with.clone();
        window.on_removed(move |index| view(&|view| view.on_removed(index)));
        let view = with.clone();
        window.on_dismissed(move || view(&|view| view.close()));
        window.window().on_close_requested(move || {
            with(&|view| view.close());
            CloseRequestResponse::KeepWindowShown
        });
        Ok(window)
    }

    /// Lets go of everything the window showed. If it opens again soon, nobody can tell it from a new
    /// one.
    pub fn close(&self) {
        let Some(window) = self.window() else {
            return;
        };
        self.size.set(Some(window.window().size()));
        let _ = window.hide();
        // Also makes the list follow the selection again, if the person has scrolled it.
        window.invoke_run("first".into());
        window.set_rows(ModelRc::default());
        window.set_preview(PreviewData::default());
        window.set_keys(ModelRc::default());
        window.set_query("".into());
        window.set_count("".into());
        window.set_status("".into());
        self.saying.stop();
        // It can name a rule, and that can be a password.
        window.set_notice("".into());
        let post = self.post.clone();
        self.put_away
            .start(TimerMode::SingleShot, PUT_AWAY, move || {
                post(Box::new(|view| view.put_window_away()));
            });
        self.ticket.set(self.ticket.get() + 1);
        self.rows.take();
        self.model.take();
        self.previewed.take();
        self.waiting.take();
        self.platform.give_way();
        if self.permission.get() == Permission::AskNext {
            self.permission.set(Permission::Asked);
            self.platform.ask_to_paste();
        }
    }

    fn put_window_away(&self) {
        if !self.is_open() && self.window.take().is_some() {
            self.platform.release_memory();
        }
    }

    /// What the person wants.
    pub fn pause(&self, on: bool) {
        self.resuming.set(!on);
        if !on {
            // Changes from before or during the pause may still be on their way here. None can
            // come behind this, since the listener is gone.
            return (self.post)(Box::new(|view| view.end_pause()));
        }
        self.broken_rule.take();
        self.stop_recording();
    }

    fn stop_recording(&self) {
        if self.paused.replace(true) {
            return;
        }
        self.clipboard.pause();
        // It always works: there is only something to stop.
        let _ = self.platform.set_paused(true);
    }

    fn end_pause(&self) {
        if !self.resuming.take() || !self.paused.get() {
            return;
        }
        if let Err(why) = self.record_again() {
            self.tell(&why);
            // The menu may have changed its mark by itself.
            let _ = self.platform.set_paused(true);
        }
    }

    fn record_again(&self) -> Result<(), String> {
        let mut loaded = self.loaded.borrow_mut();
        // The person has decided to go on with the settings as they are.
        let was_unread = mem::replace(&mut loaded.pause_recording, false);
        let recording = Recording::new(&loaded, self.lang.borrow().clone());
        // Taken after the start it could be that of a copy whose event is on its way.
        let number = self.platform.clipboard().number();
        let started = match recording.problem() {
            Some(problem) => {
                self.broken_rule.replace(Some(problem.clone()));
                Err(problem)
            }
            None => self
                .platform
                .set_paused(false)
                .map_err(|e| sentence(&format!("Copies are still not recorded: {e}"))),
        };
        if started.is_err() {
            loaded.pause_recording = was_unread;
        } else {
            self.clipboard.resume(number, Arc::new(recording));
            self.paused.set(false);
        }
        started
    }

    /// Copies that are already on their way are still saved.
    pub fn quit(&self) {
        self.gate.ending.store(true, Ordering::SeqCst);
        self.close();
        self.clipboard.stop(false);
        Timer::single_shot(QUIT_WAIT, || {
            let _ = slint::quit_event_loop();
        });
    }

    /// `quit` for the end of the session, when the event loop does not go on and the system waits
    /// for this to return. It can come in the middle of anything else here, so it borrows nothing.
    pub fn finish(&self) {
        self.gate.ending.store(true, Ordering::SeqCst);
        self.clipboard.stop(true);
        if self.ended.recv_timeout(FINISH_WAIT).is_err() {
            // The program that the last copy comes from may be slow. The ones before it are safe.
            self.send(Job::Stop);
            let _ = self.ended.recv_timeout(FINISH_WAIT);
        }
        // An installer that wants to replace us waits until we end by ourselves.
        let _ = slint::quit_event_loop();
    }

    /// Says one sentence in the footer, now or when the window opens the next time.
    pub fn tell(&self, text: &str) {
        match self.window() {
            Some(window) => window.set_notice(text.into()),
            None => {
                let mut notice = self.notice.borrow_mut();
                if notice.contains(text) {
                    return;
                }
                if !notice.is_empty() {
                    notice.push(' ');
                }
                notice.push_str(text);
            }
        }
    }

    /// For something that was told and is not so any more.
    fn take_back(&self, text: &str) {
        let without = |said: &str| {
            let left = said.replace(text, "");
            left.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        if let Some(window) = self.window() {
            window.set_notice(without(&window.get_notice()).into());
        }
        let left = without(&self.notice.borrow());
        self.notice.replace(left);
    }

    fn on_reply(self: &Rc<Self>, reply: Reply) {
        match reply {
            Reply::Rows {
                ticket,
                rows,
                cut_short,
                clips,
            } => self.on_rows(ticket, rows, cut_short, clips),
            Reply::NoRows { ticket, why } => self.on_no_rows(ticket, &why),
            Reply::Preview(id, preview) => self.on_preview(id, preview),
            Reply::Ready(formats, aim) => self.clipboard.paste(formats, aim),
            Reply::Changed => self.refresh(),
            Reply::Then(call) => call(self),
            Reply::NotPasted(why, chosen) => self.explain(&why, chosen, false),
            Reply::Problem(text) => self.tell(&sentence(&text)),
            Reply::Stopped => {
                let _ = slint::quit_event_loop();
            }
        }
    }

    fn on_clipboard(self: &Rc<Self>, done: Done) {
        match done {
            Done::Pasted(Pasted::Sent, _) => {}
            Done::Pasted(Pasted::OnlyCopied(why), chosen) => {
                if why == Blocked::NeedsPermission && self.permission.get() != Permission::Asked {
                    self.permission.set(Permission::AskNext);
                }
                self.explain(only_copied(why), chosen, why == Blocked::NotInFront);
            }
            Done::TooLate => self.tell(TOO_LATE),
            Done::TooLateToPaste => self.tell(TOO_LATE_TO_PASTE),
            Done::NotPasted(e, chosen) => self.explain(&format!("Not pasted: {e}"), chosen, false),
            Done::NotRead(e) => self.tell(&not_read(&e)),
            Done::LeftOut(why) => self.tell(&why),
        }
    }

    // A paste that did not work is told at once. The window was hidden for it, so it comes back,
    // except when the person may already be typing somewhere else. The app that was meant can be gone
    // by now, so the next paste is for the one in front, unless it is only the wrong one.
    fn explain(self: &Rc<Self>, text: &str, chosen: Instant, same_target: bool) {
        self.tell(&sentence(text));
        match (is_late(chosen), same_target) {
            (true, _) => {}
            (false, true) => self.show(),
            (false, false) => self.open(),
        }
    }

    fn on_key(&self, text: &str, held: &KeyboardModifiers, repeated: bool) -> bool {
        let command = {
            let loaded = self.loaded.borrow();
            loaded.settings.keys.pressed(text, held).map(str::to_string)
        };
        command.is_some_and(|id| repeated && !MOVES.contains(&id.as_str()) || self.run(&id))
    }

    /// Does what a command id stands for. `false` when it means nothing here.
    pub fn run(&self, id: &str) -> bool {
        let Some(window) = self.window() else {
            return false;
        };
        let pastes = matches!(id, "paste" | "paste-plain");
        // They count from the row on top, and that is still an old one when `waiting` runs.
        let row = id.starts_with("paste-row:");
        let clicked = self.clicked.get();
        let waits = pastes || MOVES.contains(&id) && !id.starts_with("scroll");
        if waits && !clicked && self.search.get() == Search::UnderWay {
            self.waiting.borrow_mut().push(id.into());
        }
        // What removes or changes clips is for the rows that the person sees, so it never waits.
        if (pastes || row) && !clicked && self.search.get() != Search::Done {
            return true;
        }
        let known = window.invoke_run(id.into());
        // The window reports a move by key like a click.
        self.clicked.set(clicked);
        known
    }

    fn on_moved(&self) {
        self.clicked.set(true);
        self.saying.stop();
        self.preview();
    }

    fn show_keys(&self, window: &MainWindow) {
        window.set_keys(cues::hints(window, &self.loaded.borrow().settings.keys));
    }

    fn on_search(&self) {
        self.search.set(Search::UnderWay);
        self.clicked.set(false);
        self.waiting.take();
        self.saying.stop();
        self.refresh();
        if let Some(window) = self.window() {
            window.set_notice("".into());
            self.show_keys(&window);
        }
    }

    fn refresh(&self) {
        if let Some(window) = self.window() {
            self.list(&window.get_query());
        }
    }

    fn list(&self, input: &str) {
        let ticket = self.ticket.get() + 1;
        self.ticket.set(ticket);
        self.send(Job::List {
            input: input.to_string(),
            limit: MOST_ROWS,
            ticket,
        });
    }

    fn on_rows(&self, ticket: u64, mut rows: Vec<Row>, cut_short: bool, clips: u64) {
        let Some(window) = self.window().filter(|_| ticket == self.ticket.get()) else {
            return;
        };
        let now = now_ms();
        let shown: Vec<ClipRow> = rows.iter_mut().map(|row| clip_row(row, now)).collect();

        let old = selected(&window);
        let searched = self.search.replace(Search::Done) != Search::Done;
        let index = if searched {
            0
        } else {
            let kept = self.rows.borrow().get(old).map(|row| row.id);
            let found = kept.and_then(|id| rows.iter().position(|row| row.id == id));
            found.unwrap_or(old.min(rows.len().saturating_sub(1)))
        };
        let more = cut_short || rows.len() == MOST_ROWS as usize;
        self.show_count(&window, rows.len() as u64, more, clips, searched);
        self.rows.replace(rows);
        window.set_loading(false);
        // Any other sentence is about something the person did since, so it stays.
        match (cut_short, window.get_notice().as_str()) {
            (true, "") => window.set_notice(CUT_SHORT.into()),
            (false, CUT_SHORT) => window.set_notice("".into()),
            _ => {}
        }
        window.set_selected(index as i32);
        if searched {
            // A new model takes the list back to its top.
            let model = Rc::new(VecModel::from(shown));
            self.model.replace(model.clone());
            window.set_rows(ModelRc::from(model));
        } else {
            self.model.borrow().set_vec(shown);
        }
        self.show_keys(&window);
        self.preview();
        for id in self.waiting.take() {
            window.invoke_run(id);
        }
    }

    fn show_count(&self, window: &MainWindow, found: u64, more: bool, clips: u64, searched: bool) {
        let lang = self.lang.borrow();
        let searches = !window.get_query().is_empty();
        window.set_count(count(&lang, searches.then_some((found, more)), clips).into());
        // The window says by itself that there are none.
        if !searched || !searches || found == 0 {
            return;
        }
        let key = if more { "matches-at-least" } else { "matches" };
        let said = SharedString::from(lang.count(key, found, &[]));
        let window = window.as_weak();
        self.saying
            .start(TimerMode::SingleShot, SAY_MATCHES, move || {
                if let Some(window) = window.upgrade() {
                    window.set_status(said.clone());
                }
            });
    }

    fn on_no_rows(&self, ticket: u64, why: &str) {
        if ticket != self.ticket.get() {
            return;
        }
        if self.search.get() == Search::UnderWay {
            self.search.set(Search::Failed);
        }
        self.waiting.take();
        self.tell(&sentence(why));
    }

    fn preview(&self) {
        let Some(window) = self.window() else { return };
        let wanted = {
            let rows = self.rows.borrow();
            rows.get(selected(&window)).map(|row| (row.id, row.used_at))
        };
        if wanted == self.previewed.replace(wanted) {
            return;
        }
        match wanted {
            Some((id, _)) => self.look_up(&window, id),
            None => window.set_preview(PreviewData::default()),
        }
    }

    fn look_up(&self, window: &MainWindow, id: ClipId) {
        let room = (window.get_preview_width(), window.get_preview_height());
        self.send(Job::Preview {
            id,
            room: (room.0 as u32, room.1 as u32),
        });
    }

    // An image is only as large as it was shown. Text finds its own way into the new size.
    fn on_resized(&self) {
        let Some(window) = self.window() else { return };
        let rows = self.rows.borrow();
        let row = rows.iter().find(|row| self.is_previewed(row.id));
        if let Some(row) = row.filter(|row| row.kind == Kind::Image) {
            self.look_up(&window, row.id);
        }
    }

    fn is_previewed(&self, id: ClipId) -> bool {
        self.previewed.get().is_some_and(|(shown, _)| shown == id)
    }

    fn on_preview(&self, id: ClipId, preview: Preview) {
        let Some(window) = self.window().filter(|_| self.is_previewed(id)) else {
            return;
        };
        let rows = self.rows.borrow();
        let Some(row) = rows.iter().find(|row| row.id == id) else {
            return;
        };
        window.set_preview(preview_data(
            row,
            preview,
            self.loaded.borrow().settings.fixed_width,
        ));
        self.show_keys(&window);
    }

    fn on_chosen(&self, index: i32, plain: bool) {
        let Some(id) = self.id_at(index as usize) else {
            return;
        };
        let aim = self.clipboard.aim(self.platform.target());
        self.close();
        self.send(Job::Paste { id, plain, aim });
    }

    // The row goes at once, so that the next Delete is for the clip that took its place.
    fn on_removed(&self, index: i32) {
        let at = index as usize;
        let (Some(window), Some(id)) = (self.window(), self.id_at(at)) else {
            return;
        };
        let left = {
            let mut rows = self.rows.borrow_mut();
            rows.remove(at);
            rows.len()
        };
        self.model.borrow().remove(at);
        // A list that is under way still has the clip. The deletion asks for a new one.
        self.ticket.set(self.ticket.get() + 1);
        self.saying.stop();
        window.set_selected(at.min(left.saturating_sub(1)) as i32);
        window.set_notice("".into());
        self.show_keys(&window);
        self.send(Job::Delete(vec![id]));
        self.preview();
    }

    fn id_at(&self, index: usize) -> Option<ClipId> {
        self.rows.borrow().get(index).map(|row| row.id)
    }

    // The worker outlives the window, and at the very end nobody waits for an answer.
    fn send(&self, job: Job) {
        let _ = self.jobs.send(job);
    }
}

fn language(settings: &Settings) -> Arc<Lang> {
    Arc::new(Lang::new(&settings.language, &ui_languages()))
}

/// What the window shows of the settings whatever is in it.
fn dress(window: &MainWindow, settings: &Settings) {
    window.global::<Theme>().set_wanted(match settings.theme {
        settings::Theme::System => ColorScheme::Unknown,
        settings::Theme::Light => ColorScheme::Light,
        settings::Theme::Dark => ColorScheme::Dark,
    });
    window.set_settings(cues::key_hint("settings", "", &settings.keys));
    window.set_row_keys(cues::row_keys(&settings.keys));
}

/// How many clips there are, with those that a search has found in front, and whether there are more.
fn count(lang: &Lang, found: Option<(u64, bool)>, clips: u64) -> String {
    let all = lang.number(clips);
    match found {
        _ if clips == 0 => String::new(),
        None => all,
        Some((found, more)) => {
            let more = if more { "+" } else { "" };
            format!("{}{more} / {all}", lang.number(found))
        }
    }
}

fn selected(window: &MainWindow) -> usize {
    usize::try_from(window.get_selected()).unwrap_or(0)
}

fn sentence(text: &str) -> String {
    format!("{}.", text.trim_end_matches('.'))
}

fn not_read(e: &Error) -> String {
    let why = e.to_string();
    // Most of them say it themselves, in words that fit the copy.
    if !why.ends_with("not saved") {
        return sentence(&format!("The last copy was not saved: {why}"));
    }
    let mut letters = why.chars();
    let first = letters.next().map(|c| c.to_uppercase().to_string());
    sentence(&(first.unwrap_or_default() + letters.as_str()))
}

fn only_copied(why: Blocked) -> &'static str {
    match why {
        Blocked::NeedsPermission => {
            "Copied, but Hoardling may not press Cmd+V for you until it has the Accessibility permission"
        }
        Blocked::ElevatedTarget => {
            "Copied, but that window runs as administrator, so press Ctrl+V there yourself"
        }
        Blocked::NoTarget => "Copied, but there is no window to paste into, so paste it yourself",
        Blocked::NotInFront => {
            "Copied, but the system did not bring that window to the front, so paste it yourself"
        }
    }
}

// Moves the text out of the row, so that it is there only once.
fn clip_row(row: &mut Row, now: i64) -> ClipRow {
    let (age, unit) = age(now - row.used_at);
    let line = mem::take(&mut row.preview);
    ClipRow {
        age: age.into(),
        age_unit: unit.into(),
        line: if line.is_empty() {
            "(blank)".into()
        } else {
            line.into()
        },
        ..Default::default()
    }
}

fn age(ms: i64) -> (String, &'static str) {
    let minutes = ms / 60_000;
    let (hours, days) = (minutes / 60, minutes / 1440);
    match minutes {
        ..1 => ("now".into(), ""),
        1..60 => (minutes.to_string(), "m"),
        60..1440 => (hours.to_string(), "h"),
        _ if days < 7 => (days.to_string(), "d"),
        _ if days < 365 => ((days / 7).to_string(), "w"),
        _ => ((days / 365).to_string(), "y"),
    }
}

fn preview_data(row: &Row, preview: Preview, fixed_width: bool) -> PreviewData {
    let when = when(row.used_at, now_ms(), utc_offset_minutes);
    let mut data = PreviewData {
        source: row
            .source_app
            .as_deref()
            .map(app_name)
            .unwrap_or_default()
            .into(),
        detail: if preview.size.is_empty() {
            when.into()
        } else {
            format!("{}, {when}", preview.size).into()
        },
        ..Default::default()
    };
    match preview.content {
        Content::Nothing => data.kind = PreviewKind::Nothing,
        Content::Text(text) => {
            data.kind = if fixed_width {
                PreviewKind::Code
            } else {
                PreviewKind::Prose
            };
            data.rtl = is_rtl(&text);
            data.text = text.into();
        }
        Content::Colour(text, [r, g, b, a]) => {
            data.kind = PreviewKind::Colour;
            data.text = text.into();
            data.colour = Color::from_argb_u8(a, r, g, b);
        }
        Content::Image(pixels) => {
            data.kind = PreviewKind::Image;
            data.image = Image::from_rgba8(pixels);
        }
        Content::Files(files) => {
            data.kind = PreviewKind::Files;
            let files = files.into_iter().map(|file| PreviewFile {
                name: file.name.into(),
                folder: file.folder.into(),
                ..Default::default()
            });
            data.files = ModelRc::new(files.collect::<VecModel<_>>());
        }
    }
    data
}

// "notepad.exe" on Windows, "com.apple.Notes" on macOS.
fn app_name(source: &str) -> &str {
    match source.strip_suffix(".exe") {
        Some(name) => name,
        None if source.matches('.').count() >= 2 => source.rsplit('.').next().unwrap_or(source),
        None => source,
    }
}

// The time alone for today, otherwise with the date in front.
fn when(at: i64, now: i64, offset: impl Fn(i64) -> i32) -> String {
    let local = |ms: i64| ms.saturating_add(i64::from(offset(ms)) * 60_000);
    let day = |ms: i64| ms.div_euclid(86_400_000);
    let minutes = local(at).rem_euclid(86_400_000) / 60_000;
    let time = format!("{:02}:{:02}", minutes / 60, minutes % 60);
    if day(local(at)) == day(local(now)) {
        return time;
    }
    let (year, month, date) = date(day(local(at)));
    format!("{year}-{month:02}-{date:02} {time}")
}

// Counts in years from March, so that a leap day comes last.
fn date(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day = days.rem_euclid(146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    (era * 400 + year + i64::from(month <= 2), month, date)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use hoardling_sys::fake::Fake;

    #[test]
    fn a_late_paste_that_fails_leaves_the_window_closed() {
        i_slint_backend_testing::init_no_event_loop();
        let loaded = Settings::load(Path::new("no such folder"));
        let store = Store::in_memory().unwrap();
        let platform = Box::new(Fake::default());
        let view = View::new(Path::new(""), store, loaded, platform, |_| {}).unwrap();
        let answers: [fn(&Rc<View>, Instant); 3] = [
            |view, at| view.on_clipboard(Done::NotPasted(Error::Busy, at)),
            |view, at| {
                let how = Pasted::OnlyCopied(Blocked::NoTarget);
                view.on_clipboard(Done::Pasted(how, at));
            },
            |view, at| view.on_reply(Reply::NotPasted("it is gone".into(), at)),
        ];
        for answer in answers {
            answer(&view, Instant::now() - Duration::from_secs(3));
            assert!(!view.is_open());
            assert!(!view.notice.take().is_empty());
            answer(&view, Instant::now());
            assert!(view.is_open());
            view.close();
        }
    }

    #[test]
    fn a_key_waits_for_the_present_search_and_not_after_it_failed() {
        i_slint_backend_testing::init_no_event_loop();
        let loaded = Settings::load(Path::new("no such folder"));
        let store = Store::in_memory().unwrap();
        let platform = Box::new(Fake::default());
        let view = View::new(Path::new(""), store, loaded, platform, |_| {}).unwrap();
        view.open();
        let waits = || {
            view.run("paste");
            !view.waiting.borrow().is_empty()
        };
        let fail = |ticket| {
            let why = "it took too long".into();
            view.on_reply(Reply::NoRows { ticket, why });
        };
        assert!(waits());
        fail(view.ticket.get() - 1);
        assert!(!view.waiting.borrow().is_empty());
        fail(view.ticket.get());
        assert!(view.waiting.borrow().is_empty());
        assert!(!waits());
    }

    #[test]
    fn a_window_that_was_closed_keeps_no_rows() {
        i_slint_backend_testing::init_no_event_loop();
        let loaded = Settings::load(Path::new("no such folder"));
        let store = Store::in_memory().unwrap();
        let platform = Box::new(Fake::default());
        let view = View::new(Path::new(""), store, loaded, platform, |_| {}).unwrap();
        view.open();
        view.on_rows(view.ticket.get(), Vec::new(), false, 0);
        let rows = Rc::downgrade(&view.model.borrow());
        assert!(rows.upgrade().is_some());
        view.close();
        assert!(rows.upgrade().is_none());
    }

    #[test]
    fn a_command_that_nobody_carries_out_is_no_success() {
        let gate = Gate::default();
        for command in [Command::Pause, Command::Resume] {
            assert!(obey(command, &gate, drop).is_err());
        }
    }

    #[test]
    fn a_search_tells_how_many_it_found_of_all() {
        let lang = Lang::new("en", &[]);
        assert_eq!(count(&lang, None, 0), "");
        assert_eq!(count(&lang, None, 14_000), "14,000");
        assert_eq!(count(&lang, Some((12, false)), 140), "12 / 140");
        assert_eq!(count(&lang, Some((1000, true)), 14_000), "1,000+ / 14,000");
    }

    #[test]
    fn ages_are_short() {
        const HOUR: i64 = 3_600_000;
        for (ms, want) in [
            (-5, ("now", "")),
            (59_999, ("now", "")),
            (60_000, ("1", "m")),
            (HOUR, ("1", "h")),
            (47 * HOUR, ("1", "d")),
            (24 * 7 * HOUR, ("1", "w")),
            (24 * 365 * HOUR, ("1", "y")),
        ] {
            let (number, unit) = age(ms);
            assert_eq!((number.as_str(), unit), want, "{ms}");
        }
    }

    #[test]
    fn times_are_local() {
        const NOON: i64 = 1_709_208_000_000; // 2024-02-29 12:00 UTC
        const HOUR: i64 = 3_600_000;
        assert_eq!(when(NOON, NOON + HOUR, |_| 60), "13:00");
        assert_eq!(when(NOON, NOON + 24 * HOUR, |_| 0), "2024-02-29 12:00");
        assert_eq!(when(NOON, NOON + 11 * HOUR, |_| 60), "2024-02-29 13:00");
        assert_eq!(when(NOON + 24 * HOUR, 0, |_| -720), "2024-03-01 00:00");
        assert_eq!(when(-1, NOON, |_| 0), "1969-12-31 23:59");
        assert_eq!(when(0, NOON, |_| 0), "1970-01-01 00:00");
    }

    #[test]
    fn sources_read_like_names() {
        for (source, name) in [
            ("notepad.exe", "notepad"),
            ("com.apple.Notes", "Notes"),
            ("bash", "bash"),
        ] {
            assert_eq!(app_name(source), name);
        }
    }
}
