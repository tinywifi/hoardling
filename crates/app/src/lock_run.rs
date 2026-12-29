//! The lock of the history on the thread of the window: which page it shows, and what follows from a
//! click or an answer. `lock_work` does what takes long.

use crate::keeper::{Ask, Keeper, System};
use crate::lock_work::{Known, LockWork, Present, Tried, Went, With};
use crate::notice_queue::Cause;
use crate::screens::commands::answer;
use crate::screens::{editor, status::recovery, unlock};
use crate::transfer_view::{BackupFile, Failure};
use crate::unlock_view::{
    self, Facts, Failed, Left, OpenedBy, Other, Questions, Reader, Refused, State, left_copy,
};
use crate::view::{Call, View};
use crate::worker::Job;
use crate::{Screen, UnlockPage, backups, lock_work, log, opening, transfer_work};
use hoardling_core::Store;
use hoardling_core::lock::{self, LockError};
use hoardling_sys::presence::PresenceError;
use hoardling_sys::{notice, open};
use std::cell::{Cell, RefCell};
use std::mem;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::SystemTime;
use zeroize::Zeroizing;

pub struct LockRun {
    keeper: RefCell<Arc<dyn Keeper>>,
    /// The page, and `None` while there is none to show. It outlives the window: whoever opens that the
    /// next time sees what became of their click.
    shown: RefCell<Option<Shown>>,
    /// The history is open, and it has a key.
    is_encrypted: Cell<bool>,
    /// Whether the login and the reader open it, as the key file said last.
    login_on: Cell<bool>,
    reader_on: Cell<bool>,
    /// A click is on its way to the history, and no other one may overtake it.
    at_work: Cell<bool>,
    /// From the moment the person wants the history locked until that is done or has failed.
    locking: RefCell<Option<Locking>>,
    opened_by: Cell<OpenedBy>,
    questions: RefCell<Questions>,
    /// Waits until the reader has seen the person.
    new_password: RefCell<Option<Zeroizing<String>>>,
    /// What this computer has, and whether only the PIN protects it. `None` until the system has said so.
    reader: Cell<Option<(Option<Reader>, bool)>>,
    tried: RefCell<Tried>,
    backups: RefCell<Found>,
    /// Hoardling ends once the change is made.
    then: Cell<Option<Then>>,
    /// Who has asked Hoardling to end, for the reason why it does not do so yet.
    asked_to_end: RefCell<Option<Sender<String>>>,
    /// Another file whose password the page asks for.
    other: RefCell<Option<OtherFile>>,
}

type Then = fn(&Rc<View>);

struct Locking {
    /// The number of the clipboard when the lock stopped the recording. `None` if nothing was recorded.
    since: Option<i64>,
    /// The history has been told. Until then other work on the lock can be in the way.
    has_begun: bool,
    /// What it has cut off, for its notice.
    stopped: Vec<String>,
}

struct OtherFile {
    path: PathBuf,
    then: WithPassword,
}

/// Gets the password that opens the file, or why none does.
type WithPassword = Box<dyn FnOnce(&Rc<View>, Result<Zeroizing<String>, Failure>)>;

struct Shown {
    state: State,
    known: Known,
    refused: Option<Refused>,
    copy_failed: bool,
    /// The password was, and the page has not said so yet.
    wrong: bool,
    /// Where "Back" leads from a question or a choice.
    from: Option<State>,
}

/// The backups in the folder of the regular ones.
#[derive(Default)]
struct Found {
    readable: Vec<PathBuf>,
    has_encrypted: bool,
}

impl Default for LockRun {
    fn default() -> LockRun {
        LockRun {
            keeper: RefCell::new(Arc::new(System)),
            shown: RefCell::default(),
            is_encrypted: Cell::default(),
            login_on: Cell::default(),
            reader_on: Cell::default(),
            at_work: Cell::default(),
            locking: RefCell::default(),
            opened_by: Cell::new(OpenedBy::Password),
            questions: RefCell::default(),
            new_password: RefCell::default(),
            reader: Cell::default(),
            tried: RefCell::default(),
            backups: RefCell::default(),
            then: Cell::default(),
            asked_to_end: RefCell::default(),
            other: RefCell::default(),
        }
    }
}

impl LockRun {
    /// Whether the window opens on this page and not on the clips.
    pub(crate) fn has_page(&self) -> bool {
        self.shown.borrow().is_some()
    }

    fn state(&self) -> Option<State> {
        self.shown.borrow().as_ref().map(|shown| shown.state)
    }

    /// Its password opens it.
    pub(crate) fn is_locked(&self) -> bool {
        self.state() == Some(State::Locked)
    }

    /// The history is there and waits for its password, whatever else the page asks at the moment.
    pub(crate) fn waits_for_password(&self) -> bool {
        let shown = self.shown.borrow();
        let is_it = |state| state == Some(State::Locked);
        shown
            .as_ref()
            .is_some_and(|shown| is_it(Some(shown.state)) || is_it(shown.from))
    }

    /// The history is open and encrypted.
    pub fn is_encrypted(&self) -> bool {
        self.is_encrypted.get()
    }

    /// How the settings stand that are kept with the history.
    pub(crate) fn ways(&self) -> [(&'static str, bool); 3] {
        let is_encrypted = self.is_encrypted.get() || self.waits_for_password();
        [
            ("encrypted-database", is_encrypted),
            ("login-unlock", is_encrypted && self.login_on.get()),
            (
                "presence-unlock",
                is_encrypted && self.reader_on.get() && !self.is_reader_gone(),
            ),
        ]
    }

    pub(crate) fn is_at_work(&self) -> bool {
        self.at_work.get()
    }

    /// The history is about to be locked, and nobody has heard yet that it is.
    pub(crate) fn is_locking(&self) -> bool {
        self.locking.borrow().is_some()
    }

    /// The recording is to go on, which it does only if the history is not locked after all. What was copied
    /// in a pause of the person stays out.
    pub(crate) fn resume(&self, number: i64, was_paused: bool) {
        if let Some(locking) = &mut *self.locking.borrow_mut()
            && (was_paused || locking.since.is_none())
        {
            locking.since = Some(number);
        }
    }

    /// An import, an export, a backup or a restore has ended early.
    pub(crate) fn has_stopped(&self, said: String) {
        if let Some(locking) = &mut *self.locking.borrow_mut() {
            locking.stopped.push(said);
        }
    }

    fn waits_to_lock(&self) -> bool {
        let locking = self.locking.borrow();
        locking.as_ref().is_some_and(|locking| !locking.has_begun)
    }

    /// The system asks for the person, in a window that takes the keyboard from ours.
    pub(crate) fn is_asking(&self) -> bool {
        self.questions.borrow().is_open()
    }

    /// The password was, and the page has not said so yet.
    pub(crate) fn was_wrong(&self) -> bool {
        self.shown
            .borrow()
            .as_ref()
            .is_some_and(|shown| shown.wrong)
    }

    /// Gets a sentence if Hoardling cannot end at once. If it can, the other end hears nothing.
    pub(crate) fn tell_if_it_waits(&self, tell: Sender<String>) {
        self.asked_to_end.replace(Some(tell));
    }

    fn waits(&self, why: &str) {
        if let Some(tell) = self.asked_to_end.take() {
            let _ = tell.send(format!("Hoardling does not end yet: {why}"));
        }
    }

    fn with(&self, change: impl FnOnce(&mut Shown)) {
        if let Some(shown) = &mut *self.shown.borrow_mut() {
            change(shown);
        }
    }

    fn reader_is_on(&self) -> bool {
        let is_on = |shown: &Shown| shown.known.reader_on;
        !self.is_reader_gone() && self.shown.borrow().as_ref().is_some_and(is_on)
    }

    fn is_reader_gone(&self) -> bool {
        self.tried.borrow().reader_gone
    }

    /// Whether the reader has given the key back for this line, or cannot any more.
    fn reader_gives(&self, line: Option<Vec<u8>>) {
        let mut tried = self.tried.borrow_mut();
        tried.reader_gone = line.is_none();
        tried.reader_line = line;
    }
}

/// Another one in place of the system, for tests.
pub fn set_keeper(view: &View, keeper: Arc<dyn Keeper>) {
    view.lock.keeper.replace(keeper);
}

/// What the page says now, or nothing if there is none.
pub(crate) fn view_of(view: &View) -> Option<unlock_view::View> {
    let lock = &view.lock;
    let shown = lock.shown.borrow();
    let shown = shown.as_ref()?;
    let history = view.history();
    let known = &shown.known;
    let (reader, no_tpm) = lock.reader.get().unwrap_or_default();
    // What it kept can still be there although it cannot be used now.
    let own = match cfg!(target_os = "macos") {
        true => Reader::TouchId,
        false => Reader::WindowsHello,
    };
    let backups = lock.backups.borrow();
    let folder = view.settings().scheduled_backup.folder;
    // `known` has it only while the history is closed.
    let beside = view.held.borrow().readable_copy.clone();
    let facts = Facts {
        history: &history,
        plain_copy: known.plain_copy.as_deref().or(beside.as_deref()),
        complete_copy: known.complete_copy,
        copy_failed: shown.copy_failed,
        backups: backups.readable.len() as u64,
        backup_folder: Path::new(&folder),
        damaged: known.damaged.len() as u64,
        opened_by: lock.opened_by.get(),
        password_damaged: known.password_damaged,
        login_on: known.login_on,
        reader: reader.or(known.reader_on.then_some(own)),
        reader_on: known.reader_on && !lock.is_reader_gone(),
        no_tpm,
        refused: shown.refused,
    };
    let mut says = unlock_view::view(&view.lang(), shown.state, &facts);
    if is_ending(view) {
        says.lines
            .push(view.lang().say("unlock.running.quits", &[]));
    }
    Some(says)
}

pub(crate) fn work_of(view: &View) -> LockWork {
    LockWork {
        history: view.history(),
        keeper: view.lock.keeper.borrow().clone(),
        tried: view.lock.tried.borrow().clone(),
    }
}

/// Goes by what some work on the lock has led to. `began` is when it went to the history.
pub fn came(view: &Rc<View>, went: Went, began: SystemTime) {
    let lock = &view.lock;
    // An import that ends on the way to the lock comes here as well.
    lock.at_work.set(lock.is_locking() && !lock.waits_to_lock());
    if !went.is_open && went.page.is_none() {
        unlock::end_check(view, "");
        return work_ended(view);
    }
    let was_closed = view.no_history.get();
    lock.is_encrypted.set(went.has_key);
    lock.login_on.set(went.known.login_on);
    lock.reader_on.set(went.known.reader_on);
    match went.is_open {
        true => view.on_history_back(),
        false => {
            if !was_closed {
                // What the history had answered before it closed came only now.
                view.forget_clips();
            }
            view.stay_closed();
        }
    }
    view.show_lock();
    if let Some(by) = went.opened_by {
        lock.opened_by.set(by);
        // Nobody waits for the reader any more.
        end_question(view);
    }
    match went.refused {
        Some(Refused::ReaderGone) => lock.reader_gives(None),
        // While the history is open, this says that it was not turned on.
        Some(Refused::Login) if !went.is_open => lock.tried.borrow_mut().login_failed = true,
        _ => {}
    }
    let left = went.known.damaged.first().cloned();
    let wrong = went.wrong;
    lock.shown.replace(went.page.map(|state| Shown {
        state,
        known: went.known,
        refused: went.refused,
        copy_failed: went.copy_failed,
        wrong,
        from: None,
    }));
    if let Some(beside) = went.beside {
        if let Some(copy) = beside.plain_copy.as_deref().filter(|_| went.page.is_none()) {
            view.tell(Cause::HistoryTrouble, &left_copy(&view.lang(), copy));
        }
        view.held.borrow_mut().readable_copy = beside.plain_copy;
        if let Some(old) = beside.recovered_from {
            recovery::at_start(view, old, began);
        }
    }
    if let Some(old) = went.old {
        recovery::at_start(view, old, began);
    }
    if went.page == Some(State::Encrypted) {
        if let Some(left) = left {
            let file = left.to_string_lossy();
            let said = view.lang().say("unlock.damaged-left", &[("file", &file)]);
            view.tell(Cause::HistoryTrouble, &said);
        }
        view.held.borrow_mut().old_history.take();
    }
    if matches!(went.page, Some(State::Encrypted | State::Decrypted { .. })) {
        count_backups(view);
    }
    show_page(view, was_closed && went.is_open);
    if was_closed && went.is_open {
        // Nothing could be copied out of it until now.
        backups::look(view);
    }
    work_ended(view);
}

/// Does what the person has asked for while something was at work on the lock.
fn work_ended(view: &Rc<View>) {
    if view.lock.waits_to_lock() {
        if view.lock.is_encrypted.get() && !view.no_history.get() {
            return lock(view);
        }
        // There is nothing to lock any more.
        let locking = view.lock.locking.take();
        if !view.no_history.get() {
            stay_open(view, locking);
        }
    }
    if let Some(then) = view.lock.then.take() {
        unless_last_key(view, then);
    }
}

/// `is_new`: the history was opened just now.
fn show_page(view: &Rc<View>, is_new: bool) {
    let is_there = view.is_open() && view.shown() == Screen::Unlock;
    match view.lock.has_page() {
        true if is_there => {
            unlock::refresh(view);
            say_wrong(view);
        }
        true if view.is_open() && view.no_history.get() => view.go(Screen::Unlock, ""),
        false if is_there => {
            unlock::end_check(view, "");
            match is_new {
                true => view.go(view.home(), ""),
                false => view.go_back(),
            }
        }
        _ => {}
    }
}

/// Ends what the page waits for, with the reason why the password was not taken.
pub(crate) fn say_wrong(view: &View) {
    let mut wrong = false;
    view.lock.with(|shown| wrong = mem::take(&mut shown.wrong));
    let said = match wrong {
        true => view.lang().say("unlock.wrong", &[]),
        false => String::new(),
    };
    unlock::end_check(view, &said);
}

/// Another page, with what is known of the one before.
fn turn_to(view: &Rc<View>, state: State, from: Option<State>) {
    let mut shown = view.lock.shown.borrow_mut();
    let known = shown.take().map(|shown| shown.known).unwrap_or_default();
    shown.replace(Shown {
        state,
        known,
        refused: None,
        copy_failed: false,
        wrong: false,
        from,
    });
    drop(shown);
    unlock::refresh(view);
}

/// The page opens. `at` is what the person came for, or empty.
pub(crate) fn opens(view: &Rc<View>, at: &str) {
    let lock = &view.lock;
    if lock.reader.get().is_none() {
        look_for_reader(view);
    }
    if view.no_history.get() {
        if lock.is_locked() && lock.reader_is_on() && !lock.at_work.get() {
            // Once the window is there, because the question belongs to it.
            view.later(|view| {
                if view.rests_on(Screen::Unlock) && view.lock.is_locked() {
                    ask(view);
                }
            });
        }
    } else if !lock.has_page() || (!at.is_empty() && !lock.at_work.get()) {
        count_backups(view);
        match (lock.is_encrypted.get(), at) {
            (true, "change-password") => open_page(view, UnlockPage::Change),
            (true, _) => {
                turn_to(view, State::Home, None);
                look(view, LockWork::home);
            }
            (false, _) => {
                turn_to(view, State::On, None);
                look(view, |lock, store| lock.page_for_encrypting(store));
            }
        }
    }
}

/// The page goes, with the window or for another screen.
pub(crate) fn left(view: &Rc<View>) {
    let lock = &view.lock;
    let state = lock.state();
    if !matches!(state, Some(State::Locked)) {
        end_question(view);
    }
    lock.new_password.take();
    if lock.other.take().is_some() {
        let mut from = None;
        lock.with(|shown| from = shown.from.take());
        match from {
            Some(from) => lock.with(|shown| shown.state = from),
            None => drop(lock.shown.take()),
        }
        return;
    }
    if lock.at_work.get() {
        return;
    }
    let (from, does_not_fit) = {
        let shown = lock.shown.borrow();
        let from = shown.as_ref().and_then(|shown| shown.from);
        let page = from.or(state);
        let shut = State::Shut(unlock_view::Shut::KeyDoesNotFit);
        (from, page == Some(shut))
    };
    if !view.no_history.get() {
        lock.shown.take();
    } else if does_not_fit {
        // Its key does not stay in memory for a page that nobody sees.
        work(view, |lock, vault| {
            vault.spare = None;
            lock.open(vault)
        });
    } else if let Some(from) = from {
        // Nobody finds a question that they have left.
        lock.with(|shown| (shown.state, shown.from) = (from, None));
    }
}

fn begin(view: &View) {
    view.lock.at_work.set(true);
    unlock::start_check(view);
}

/// Work that opens, closes or changes the history.
fn work(
    view: &Rc<View>,
    work: impl FnOnce(&LockWork, &mut crate::vault::Vault) -> Went + Send + 'static,
) {
    begin(view);
    let (lock, began) = (work_of(view), SystemTime::now());
    let work = Job::Vault(Box::new(move |mut vault| {
        let went = work(&lock, &mut vault);
        let then: Call = Box::new(move |view: &Rc<View>| came(view, went, began));
        (vault, then)
    }));
    view.send(Job::OrElse(Box::new(work), Box::new(not_begun)));
}

/// The system had no thread for the work, so the history is as it was. The worker has said that.
fn not_begun(view: &Rc<View>) {
    let is_changing = matches!(
        view.lock.state(),
        Some(State::Encrypting | State::Decrypting)
    );
    if is_changing {
        let left = Left {
            is_open: !view.no_history.get(),
            last_key: false,
            is_away: false,
        };
        turn_to(view, State::Failed(Failed::Unexpected, left), None);
    }
    let begun = |locking: &mut Locking| locking.has_begun;
    let locking = view.lock.locking.borrow_mut().take_if(begun);
    let was_locking = locking.is_some();
    came(view, Went::default(), SystemTime::now());
    if was_locking {
        stay_open(view, locking);
    }
}

/// Work with the open history, which goes on.
fn look(view: &Rc<View>, work: impl FnOnce(&LockWork, &Store) -> Went + Send + 'static) {
    look_first(view, move |lock, store| Some(work(lock, store)), |_| {});
}

/// `look`, and `then` if that finds nothing in the way.
fn look_first(
    view: &Rc<View>,
    work: impl FnOnce(&LockWork, &Store) -> Option<Went> + Send + 'static,
    then: impl FnOnce(&Rc<View>) + Send + 'static,
) {
    begin(view);
    let (lock, began) = (work_of(view), SystemTime::now());
    let work = Job::With(Box::new(move |store| {
        let went = work(&lock, store);
        Box::new(move |view: &Rc<View>| match went {
            None => then(view),
            Some(went) => came(view, went, began),
        }) as Call
    }));
    let refused: Call = Box::new(|view| {
        view.lock.at_work.set(false);
        unlock::end_check(view, "");
        work_ended(view);
    });
    view.send(Job::OrElse(Box::new(work), refused));
}

/// The end of a pasted line is a space in the field.
fn trimmed(password: &str) -> Zeroizing<String> {
    Zeroizing::new(password.trim().into())
}

pub(crate) fn unlock(view: &Rc<View>, password: &str) {
    let Some(state) = view.lock.state() else {
        return;
    };
    let password = With::Password(trimmed(password));
    work(view, move |lock, vault| lock.unlock(vault, state, password));
}

pub(crate) fn again(view: &Rc<View>) {
    if let Some(state) = view.lock.state() {
        work(view, move |lock, vault| lock.again(vault, state));
    }
}

pub(crate) fn use_copy(view: &Rc<View>) {
    if let Some(state) = view.lock.state() {
        work(view, move |lock, vault| lock.use_copy(vault, state));
    }
}

/// Shows the history in its folder, or the folder if the history is gone.
pub(crate) fn open_folder(view: &View) {
    if open::mark(&view.history()).is_err() {
        view.tell(Cause::NotDone, &view.lang().say("status.not-done", &[]));
    }
}

/// The list of the backups. The way back leads here.
pub(crate) fn choose_backup(view: &Rc<View>) {
    view.go_and_back(Screen::Transfer, "restore-backup", "");
}

pub(crate) fn go_on(view: &Rc<View>) {
    work(view, |lock, vault| lock.go_on(vault));
}

pub(crate) fn ask_aside(view: &Rc<View>) {
    if let Some(state) = view.lock.state() {
        end_question(view);
        turn_to(view, state.question(), Some(state));
    }
}

pub(crate) fn start_new(view: &Rc<View>) {
    let from = {
        let shown = view.lock.shown.borrow();
        let Some(shown) = shown.as_ref() else { return };
        shown.from.unwrap_or(shown.state)
    };
    work(view, move |lock, vault| lock.start_new(vault, from));
}

pub(crate) fn open_page(view: &Rc<View>, page: UnlockPage) {
    let state = match page {
        UnlockPage::On => return turn_to(view, State::On, view.lock.state()),
        UnlockPage::Change => State::Change,
        UnlockPage::Off => State::Off,
        _ => return,
    };
    if !view.lock.has_page() {
        turn_to(view, state, None);
    }
    // What stands in the key file can have changed since home was opened.
    look(view, move |lock, store| {
        let went = lock.home(store);
        match went.page {
            Some(State::Home) => Went {
                page: Some(state),
                ..went
            },
            _ => went,
        }
    });
}

/// Why this cannot be the new password, or nothing if the work begins.
pub(crate) fn encrypt(view: &Rc<View>, password: &str) -> String {
    let password = trimmed(password);
    if password.is_empty() {
        return view.lang().say("unlock.empty", &[]);
    }
    let mut damaged = Vec::new();
    view.lock
        .with(|shown| damaged = mem::take(&mut shown.known.damaged));
    turn_to(view, State::Encrypting, None);
    work(view, move |lock, vault| {
        lock.encrypt(vault, &password, &damaged)
    });
    String::new()
}

/// Who the page asks for the person: nobody, the password or the reader.
enum Asks {
    Nobody,
    Password,
    Reader,
}

fn who_asks(view: &View, login_is_enough: bool) -> Asks {
    let shown = view.lock.shown.borrow();
    let is_damaged = shown
        .as_ref()
        .is_some_and(|shown| shown.known.password_damaged);
    drop(shown);
    match view.lock.opened_by.get() {
        _ if is_damaged => Asks::Nobody,
        OpenedBy::Login if login_is_enough => Asks::Nobody,
        OpenedBy::Reader if view.lock.reader_is_on() => Asks::Reader,
        _ => Asks::Password,
    }
}

pub(crate) fn change(view: &Rc<View>, present: &str, new: &str) -> String {
    let new = trimmed(new);
    if new.is_empty() {
        return view.lang().say("unlock.empty", &[]);
    }
    match who_asks(view, true) {
        Asks::Nobody => change_password(view, Present::NotNeeded, new),
        Asks::Password => change_password(view, Present::Password(trimmed(present)), new),
        Asks::Reader => {
            view.lock.new_password.replace(Some(new));
            ask(view);
        }
    }
    String::new()
}

fn change_password(view: &Rc<View>, present: Present, new: Zeroizing<String>) {
    look(view, move |lock, store| {
        lock.change_password(store, &present, &new)
    });
}

pub(crate) fn decrypt(view: &Rc<View>, present: &str) {
    let Some(state) = view.lock.state() else {
        return;
    };
    if matches!(state, State::Other(_)) {
        return try_other(view, trimmed(present));
    }
    match who_asks(view, false) {
        _ if state == State::KeyLost => begin_decrypting(view, Present::NotNeeded),
        Asks::Nobody => begin_decrypting(view, Present::NotNeeded),
        Asks::Password => begin_decrypting(view, Present::Password(trimmed(present))),
        Asks::Reader => ask(view),
    }
}

fn begin_decrypting(view: &Rc<View>, present: Present) {
    let Some(on) = view.lock.state() else { return };
    look_first(
        view,
        move |lock, store| lock.before_decrypting(store, on, &present),
        |view| {
            let has_backups = view.lock.backups.borrow().has_encrypted;
            turn_to(view, State::Decrypting, None);
            work(view, move |lock, vault| lock.decrypt(vault, has_backups));
        },
    );
}

/// Asks for the password of this file, and comes back to the screen that is open now. Nothing comes of it
/// if the person leaves the page.
pub(crate) fn ask_other(
    view: &Rc<View>,
    what: Other,
    path: PathBuf,
    then: impl FnOnce(&Rc<View>, Result<Zeroizing<String>, Failure>) + 'static,
) {
    if view.lock.at_work.get() {
        return;
    }
    let from = view.lock.state();
    turn_to(view, State::Other(what), from);
    view.lock.other.replace(Some(OtherFile {
        path,
        then: Box::new(then),
    }));
    view.go_and_back(Screen::Unlock, "", "");
}

fn try_other(view: &Rc<View>, password: Zeroizing<String>) {
    let path = match &*view.lock.other.borrow() {
        Some(other) => other.path.clone(),
        None => return,
    };
    unlock::start_check(view);
    let has_begun = aside(view, move || {
        let tried = lock::unlock(&path, &password);
        Box::new(move |view| {
            let is_same = |other: &mut OtherFile| other.path == path;
            if matches!(tried, Err(LockError::WrongPassword)) {
                return unlock::end_check(view, &view.lang().say("unlock.wrong", &[]));
            }
            unlock::end_check(view, "");
            let other = view.lock.other.borrow_mut().take_if(is_same);
            // Without one the person has left the page.
            let Some(other) = other else { return };
            let from = view
                .lock
                .shown
                .take()
                .and_then(|shown| Some((shown.from?, shown.known)));
            if let Some((state, known)) = from {
                turn_to(view, state, None);
                view.lock.with(|shown| shown.known = known);
            }
            view.go_back();
            let password = tried.map(|_| password);
            (other.then)(view, password.map_err(|e| Failure::from_store(&e.into())));
        })
    });
    if !has_begun {
        unlock::end_check(view, "");
    }
}

pub(crate) fn set_login(view: &Rc<View>, on: bool) {
    look(view, move |lock, store| lock.set_login(store, on));
}

pub(crate) fn set_reader(view: &Rc<View>, on: bool) {
    match on {
        true => ask(view),
        false => look(view, |lock, store| lock.set_reader(store, None)),
    }
}

pub(crate) fn more(view: &Rc<View>) {
    match view.lock.state() {
        Some(State::Encrypted | State::BackupsKept(_)) => delete_backups(view),
        Some(State::Failed(..)) => ask_aside(view),
        _ => {}
    }
}

/// "Back" and "Done".
pub(crate) fn back(view: &Rc<View>) {
    end_question(view);
    view.lock.new_password.take();
    let (state, from) = {
        let shown = view.lock.shown.borrow();
        let Some(shown) = shown.as_ref() else {
            return view.go_back();
        };
        (shown.state, shown.from)
    };
    match (state, from) {
        // `left` puts the page back that was there before.
        (State::Other(_), _) => view.go_back(),
        (_, Some(from)) => turn_to(view, from, None),
        (State::Failed(why, left), _) if !left.is_open => {
            work(view, move |lock, vault| lock.back(vault, why));
        }
        (State::AsideFailed { open: false }, _) => work(view, |lock, vault| lock.open(vault)),
        (State::On | State::Decrypted { .. }, _) => leave(view),
        _ if view.lock.is_encrypted.get() => look(view, LockWork::home),
        _ => leave(view),
    }
}

fn leave(view: &Rc<View>) {
    view.lock.shown.take();
    view.go_back();
}

// The backups

/// On a thread of its own, since their drive can be slow.
fn count_backups(view: &View) {
    let folder = view.settings().scheduled_backup.folder;
    if folder.is_empty() {
        view.lock.backups.take();
        return;
    }
    aside(view, move || {
        let files = transfer_work::backups_in(Path::new(&folder), None).unwrap_or_default();
        let ours: Vec<BackupFile> = files.into_iter().filter(|file| !file.foreign).collect();
        let has_encrypted = ours.iter().any(|file| file.encrypted);
        let readable = ours.into_iter().filter(|file| !file.encrypted);
        let readable = readable.map(|file| file.path).collect();
        Box::new(move |view| {
            view.lock.backups.replace(Found {
                readable,
                has_encrypted,
            });
            unlock::refresh(view);
        })
    });
}

fn delete_backups(view: &Rc<View>) {
    begin(view);
    let files = mem::take(&mut view.lock.backups.borrow_mut().readable);
    let all = files.clone();
    let has_begun = aside(view, move || {
        let left = lock_work::delete(files);
        Box::new(move |view| {
            view.lock.at_work.set(false);
            let state = match left.len() {
                0 => State::BackupsDeleted,
                n => State::BackupsKept(n as u64),
            };
            view.lock.backups.borrow_mut().readable = left;
            turn_to(view, state, None);
            unlock::end_check(view, "");
            work_ended(view);
        })
    });
    if !has_begun {
        view.lock.backups.borrow_mut().readable = all;
        not_begun(view);
    }
}

/// Whether the work has begun. If not, whoever waits for it has to be told.
fn aside(view: &View, work: impl FnOnce() -> Call + Send + 'static) -> bool {
    let post = view.post.clone();
    let thread = thread::Builder::new().name("lock".into());
    let begun = thread.spawn(move || post(work()));
    if let Err(e) = &begun {
        log::note("history", &format!("no thread for the lock: {e}"));
    }
    begun.is_ok()
}

// The reader

fn look_for_reader(view: &View) {
    let keeper = view.lock.keeper.borrow().clone();
    aside(view, move || {
        let found = keeper.reader();
        Box::new(move |view| {
            view.lock.reader.set(Some(found));
            unlock::refresh(view);
        })
    });
}

enum Answer {
    /// What opens the history.
    Key(Result<Zeroizing<Vec<u8>>, PresenceError>),
    /// What the key file has to keep, for a reader that was turned on.
    Line(Result<Vec<u8>, PresenceError>),
}

/// Has the system ask for the person. What a yes is for follows from the page.
pub(crate) fn ask(view: &Rc<View>) {
    let asks_now = view.lock.questions.borrow_mut().ask();
    unlock::show_asking(view);
    if !asks_now {
        return;
    }
    let ask = Ask {
        reason: view.lang().say("unlock.presence.reason", &[]),
        window: view.window().and_then(|window| {
            opening::with_handle(&window, |handle| {
                handle.and_then(hoardling_sys::window::number)
            })?
        }),
    };
    let lock = work_of(view);
    let no_thread = || PresenceError::Other("it was not asked".into());
    if view.lock.state() != Some(State::Home) {
        let has_begun = aside(view, move || {
            let line = lock::presence_blob(&lock.history).ok().flatten();
            let missing = || PresenceError::Gone("it is not in the key file".into());
            let key = line.as_deref().ok_or_else(missing);
            let key = key.and_then(|line| lock.keeper.reader_key(line, &ask));
            let fits =
                |key: &Zeroizing<Vec<u8>>| lock::unlock_with_login(&lock.history, key).is_ok();
            let gave = line.filter(|_| key.as_ref().is_ok_and(fits));
            Box::new(move |view| {
                if gave.is_some() {
                    view.lock.reader_gives(gave);
                }
                answered(view, Answer::Key(key));
            })
        });
        if !has_begun {
            answered(view, Answer::Key(Err(no_thread())));
        }
        return;
    }
    view.send(Job::Read(Box::new(move |store| {
        let key = store.and_then(Store::key);
        let key = key.map(|key| Zeroizing::new(key.bytes().to_vec()));
        Box::new(move |view| {
            let has_begun = aside(view, move || {
                let line = match key {
                    Some(key) => keep(&lock, &key, &ask),
                    None => Err(PresenceError::Other("the history is not open".into())),
                };
                Box::new(move |view| answered(view, Answer::Line(line)))
            });
            if !has_begun {
                answered(view, Answer::Line(Err(no_thread())));
            }
        })
    })));
}

/// Only what has given the key back once is certain to do so.
fn keep(lock: &LockWork, key: &[u8], ask: &Ask) -> Result<Vec<u8>, PresenceError> {
    let line = lock.keeper.keep_for_reader(key, ask)?;
    let back = lock.keeper.reader_key(&line, ask);
    let is_right = back.as_ref().map(|back| back.as_slice() == key);
    let failed = match is_right {
        Ok(true) => return Ok(line),
        Ok(false) => PresenceError::Other("it gave another key back".into()),
        Err(e) => e.clone(),
    };
    lock.forget_reader(&line);
    Err(failed)
}

fn answered(view: &Rc<View>, answer: Answer) {
    let counts = view.lock.questions.borrow_mut().answer();
    let state = view.lock.state();
    let is_for_this = matches!(answer, Answer::Line(_)) == (state == Some(State::Home));
    if !counts || !is_for_this {
        if let Answer::Line(Ok(line)) = answer {
            let lock = work_of(view);
            aside(view, move || {
                lock.forget_reader(&line);
                Box::new(|_| {})
            });
        }
        if counts {
            // The older question has made room for the one that is meant.
            ask(view);
        }
        return;
    }
    let failed = match answer {
        Answer::Key(Err(e)) | Answer::Line(Err(e)) => e,
        Answer::Key(Ok(key)) => {
            match state {
                Some(State::Locked) => {
                    let key = With::Reader(key);
                    work(view, |lock, vault| lock.unlock(vault, State::Locked, key));
                }
                Some(State::Change) => {
                    if let Some(new) = view.lock.new_password.take() {
                        change_password(view, Present::Reader(key), new);
                    }
                }
                Some(State::Off) => begin_decrypting(view, Present::Reader(key)),
                _ => {}
            }
            return unlock::show_asking(view);
        }
        Answer::Line(Ok(line)) => {
            view.lock.reader_gives(Some(line.clone()));
            look(view, |lock, store| lock.set_reader(store, Some(line)));
            return unlock::show_asking(view);
        }
    };
    let refused = match failed {
        PresenceError::Cancelled => None,
        PresenceError::NotNow(_) => Some(Refused::ReaderNotNow),
        PresenceError::Gone(_) => Some(Refused::ReaderGone),
        PresenceError::Other(_) => Some(Refused::Reader),
    };
    if refused.is_some() {
        log::note("history", &format!("the reader: {failed}"));
    }
    if refused == Some(Refused::ReaderGone) {
        view.lock.reader_gives(None);
    }
    if matches!(state, Some(State::Change | State::Off)) {
        // From here on the password tells who it is.
        view.lock.opened_by.set(OpenedBy::Password);
        view.lock.new_password.take();
    }
    let mut login_on = false;
    view.lock.with(|shown| {
        shown.refused = refused;
        login_on = shown.known.login_on;
    });
    unlock::refresh(view);
    unlock::show_asking(view);
    if state == Some(State::Locked) && refused == Some(Refused::ReaderGone) && login_on {
        work(view, |lock, vault| {
            lock.unlock(vault, State::Locked, With::Login)
        });
    }
}

/// Nobody waits for the answer any more.
fn end_question(view: &View) {
    view.lock.questions.borrow_mut().end();
    unlock::show_asking(view);
}

// Locking and quitting

/// "Lock the history now". If something is at work on the lock, that ends first and nothing is recorded
/// meanwhile.
pub(crate) fn lock(view: &Rc<View>) {
    if !view.lock.is_encrypted.get() || view.no_history.get() {
        return;
    }
    if !view.lock.is_locking() {
        let number = view.platform.clipboard().number();
        view.lock.locking.replace(Some(Locking {
            since: (!view.is_paused()).then_some(number),
            has_begun: false,
            stopped: Vec::new(),
        }));
    }
    view.stop_recording();
    // An import or a backup would let the lock wait for its end.
    view.end_pages();
    // What the open page saves when it is left goes to the history before that is closed.
    view.close();
    view.once_left_for_sure(close_history);
}

fn close_history(view: &Rc<View>) {
    // `work_ended` comes back here.
    if view.lock.at_work.get() {
        return;
    }
    match &mut *view.lock.locking.borrow_mut() {
        Some(locking) => locking.has_begun = true,
        None => return,
    }
    view.put_window_away();
    view.lock.at_work.set(true);
    before_lock(view);
    let (lock, began) = (work_of(view), SystemTime::now());
    let work = Job::Vault(Box::new(move |mut vault| {
        let went = lock.lock(&mut vault);
        let then = move |view: &Rc<View>| {
            let locking = view.lock.locking.take();
            let is_locked = !went.is_open;
            came(view, went, began);
            match is_locked {
                true => after_lock(view, locking),
                false => stay_open(view, locking),
            }
        };
        (vault, Box::new(then) as Call)
    }));
    view.send(Job::OrElse(Box::new(work), Box::new(not_begun)));
}

/// The history was not locked, and the page says why.
fn stay_open(view: &Rc<View>, locking: Option<Locking>) {
    // The person can have paused it since.
    if let Some(since) = locking.and_then(|locking| locking.since)
        && !view.held.borrow().paused
    {
        view.record_since(Some(since));
    }
    view.open();
}

/// What lies outside the history and still goes into it. A new way for a clip to leave the history gets a
/// line here or in `after_lock`. What a copy buffer waits for is forgotten in `View::forget_clips`, before
/// the history is closed.
fn before_lock(view: &Rc<View>) {
    editor::before_lock(view);
}

/// What anybody could still read outside the history goes away, and the person hears of the lock.
fn after_lock(view: &Rc<View>, locking: Option<Locking>) {
    let left = editor::end_outside(view);
    if !left.is_empty() {
        view.tell(Cause::EditedFile, &left.join(" "));
    }
    let mut said = vec![view.lang().say("screens.locked", &[])];
    said.extend(left);
    said.extend(locking.into_iter().flat_map(|locking| locking.stopped));
    let _ = notice::show(&said.join(" "));
}

/// Does this at once, or after a change of the encryption, but not if nobody could open the history again
/// after it. The person is asked then.
pub(crate) fn before_quitting(view: &Rc<View>, then: Then) {
    let is_changing = matches!(
        view.lock.state(),
        Some(State::Encrypting | State::Decrypting)
    );
    if view.lock.at_work.get() && is_changing {
        view.lock.then.set(Some(then));
        view.lock
            .waits("it changes the encryption of the history and ends after that");
        view.open();
        return unlock::refresh(view);
    }
    unless_last_key(view, then);
}

/// Hoardling waits for a change of the encryption and ends after it.
fn is_ending(view: &View) -> bool {
    let then = view.lock.then.take();
    view.lock.then.set(then);
    then.is_some()
}

fn unless_last_key(view: &Rc<View>, then: Then) {
    let answer = move |view: &Rc<View>, is_last| match is_last {
        false => then(view),
        true => {
            view.lock.waits("it asks something in its window first");
            ask_to_quit(view, then);
        }
    };
    let ask = move |is_last| -> Call { Box::new(move |view| answer(view, is_last)) };
    let lock = work_of(view);
    if view.lock.is_encrypted.get() {
        // An import would let the question wait.
        view.end_pages();
        return view.send(Job::Back(Box::new(move |store| {
            let is_last = store.map(|store| lock.has_last_key(store, true));
            Box::new(move |view| match is_last {
                // It did not open again after other work, and its page says so by now.
                None if !view.lock.is_encrypted.get() => unless_last_key(view, then),
                // Nobody can tell while other work has it.
                _ => answer(view, is_last.unwrap_or(true)),
            })
        })));
    }
    match view.lock.state() {
        Some(State::Failed(_, left)) if !left.is_open => {
            let look = Job::Vault(Box::new(move |vault| {
                let shut = vault.shut.as_ref();
                let is_last = shut.is_some_and(|store| lock.has_last_key(store, false));
                (vault, ask(is_last))
            }));
            view.send(Job::OrElse(Box::new(look), ask(true)));
        }
        _ => then(view),
    }
}

fn ask_to_quit(view: &Rc<View>, then: Then) {
    let lang = view.lang();
    let say = |key: &str| lang.say(&format!("unlock.quit.{key}"), &[]);
    let rows = vec![
        answer("stay", &say("stay"), &say("stay-text")),
        answer("quit", &say("quit"), &say("quit-text")),
    ];
    let hint = say("question");
    recovery::ask(view, &hint, rows, move |view, chosen| match chosen {
        "quit" => then(view),
        // It says what can be done about it.
        _ => view.go(Screen::Unlock, ""),
    });
}

/// Each time the window opens: the key file can have been lost since the history was opened, and there may
/// not be much time left to do something about it.
pub(crate) fn look_after_key(view: &Rc<View>) {
    if !view.lock.is_encrypted.get() || view.lock.has_page() {
        return;
    }
    let (lock, began) = (work_of(view), SystemTime::now());
    view.send(Job::Read(Box::new(move |store| {
        let went = store.and_then(|store| lock.if_last_key(store));
        Box::new(move |view| {
            if let Some(went) = went
                && !view.lock.has_page()
            {
                came(view, went, began);
                if view.is_open() {
                    view.go(Screen::Unlock, "");
                }
            }
        })
    })));
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::desk::{App, HOTKEY};

    /// The settings and the status show it as the page does.
    #[test]
    fn a_reader_that_is_gone_is_off_in_the_settings_too() {
        let lock = LockRun::default();
        lock.is_encrypted.set(true);
        lock.reader_on.set(true);
        assert_eq!(lock.ways()[2], ("presence-unlock", true));
        lock.reader_gives(None);
        assert_eq!(lock.ways()[2], ("presence-unlock", false));
    }

    #[test]
    fn work_for_which_the_system_has_no_thread_lets_the_lock_go_on() {
        let app = App::new();
        app.view.on_event(HOTKEY);
        app.view.go(Screen::Unlock, "");
        app.wait();
        let lock = &app.view.lock;
        for state in [State::Encrypting, State::Decrypting] {
            begin(&app.view);
            turn_to(&app.view, state, None);
            not_begun(&app.view);
            assert!(!lock.is_at_work());
            let said = view_of(&app.view).unwrap();
            let unchanged = app.view.lang().say("unlock.fail.unchanged", &[]);
            assert!(said.failed && said.lines.contains(&unchanged));
        }

        // The person wants it locked, and copies are not recorded from then on.
        let since = Some(app.view.platform.clipboard().number());
        lock.locking.replace(Some(Locking {
            since,
            has_begun: true,
            stopped: Vec::new(),
        }));
        begin(&app.view);
        not_begun(&app.view);
        assert!(!lock.is_at_work() && !lock.is_locking());
        assert!(app.view.is_open());
    }

    /// As the page does it.
    pub(crate) fn unlock(view: &Rc<View>, password: &str) {
        let with = With::Password(password.to_string().into());
        work(view, |lock, vault| {
            // A test begins with a history that is only in memory.
            vault.store = None;
            lock.unlock(vault, State::Locked, with)
        });
    }
}
