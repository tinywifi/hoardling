//! Gets the clips of a damaged history back. The person decides whether that happens, and what becomes
//! of the old file.

use crate::health::{Event, NotSaved};
use crate::lang::Lang;
use crate::lock_run;
use crate::lock_work::{LockWork, Tried};
use crate::notice_queue::Cause;
use crate::screens::News;
use crate::screens::commands::{answer, fitting};
use crate::status_view::{Act, is_update_copy};
use crate::unlock_view::{Other, is_aside};
use crate::view::{Call, View};
use crate::worker::Job;
use crate::{PickRow, Screen};
use hoardling_core::{Error, Rescue, Store, lock};
use slint::Timer;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

/// Between two steps, so that copies and searches get their turn.
const PAUSE: Duration = Duration::from_millis(5);
/// Until the same is tried again after an error that may pass.
const TRY_AGAIN: Duration = Duration::from_millis(250);
const PATIENCE: Duration = Duration::from_secs(5);

/// The old file can go now, if the person wants that. Only the end of a copy makes one.
pub(crate) struct Rescued {
    old: PathBuf,
    copied: u64,
    unreadable: u64,
    /// A clip that should not be there any more was still in the old history.
    private: bool,
}

/// There is only one at a time. It ends when this is dropped, in whatever way.
struct Running {
    post: Arc<dyn Fn(Call) + Send + Sync>,
}

impl Running {
    fn begin(view: &View) -> Option<Running> {
        let mut held = view.held.borrow_mut();
        let runs = std::mem::replace(&mut held.recovers, true);
        (!runs).then(|| Running {
            post: view.post.clone(),
        })
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        (self.post)(Box::new(|view| {
            view.held.borrow_mut().recovers = false;
            view.follow(News::Clips);
        }));
    }
}

struct Copying {
    old: PathBuf,
    rescue: Option<Rescue>,
    /// Of the old one, if the person had to type it.
    password: Option<Zeroizing<String>>,
    lock: LockWork,
    /// Since when nothing but errors came.
    fails_since: Option<Instant>,
    running: Running,
}

enum Went {
    On(Box<Copying>, Duration),
    /// With the history that still waits behind this one.
    Done(Rescued, Option<PathBuf>),
    Unreadable(PathBuf, Option<PathBuf>),
    NeedsPassword(PathBuf),
    Failed(String),
}

fn name(path: &Path) -> String {
    let file = path.file_name().unwrap_or_default();
    file.to_string_lossy().into_owned()
}

fn reason(error: &impl ToString) -> String {
    error.to_string().trim_end_matches('.').into()
}

fn say(lang: &Lang, key: &str, values: &[(&str, &str)]) -> String {
    lang.say(&format!("status.old.{key}"), values)
}

fn tell(view: &View, key: &str, values: &[(&str, &str)]) {
    let cause = match key {
        "running" | "deleted" => Cause::Done,
        _ => Cause::NotDone,
    };
    view.tell(cause, &say(&view.lang(), key, values));
}

/// For the history that the start has found set aside. `began` is when it went to look.
pub(crate) fn at_start(view: &Rc<View>, old: PathBuf, began: SystemTime) {
    let file = name(&old);
    let began = began.duration_since(UNIX_EPOCH).unwrap_or_default();
    let set_aside = file.rsplit_once(".damaged-");
    let set_aside = set_aside.and_then(|(_, ms)| ms.parse::<u128>().ok());
    {
        let mut held = view.held.borrow_mut();
        held.damaged_now = set_aside.is_some_and(|ms| ms >= began.as_millis());
        held.old_history = Some(old.clone());
    }
    // Such a one was set aside because the person wanted its clips in a new one.
    if !file.contains(".kept-") {
        return tell_of(view);
    }
    if_filled(view, move |view, is_filled| {
        let running = is_filled.then(|| Running::begin(view)).flatten();
        match running {
            Some(running) => Copying::of(view, old, running).go_on(view),
            None => tell_of(view),
        }
    });
}

fn tell_of(view: &View) {
    let old = view.held.borrow().old_history.clone();
    let said = why_new(&view.lang(), &old.unwrap_or_default());
    view.tell(Cause::NewHistory, &said);
}

/// Why there is a new history beside this old one.
pub(crate) fn why_new(lang: &Lang, old: &Path) -> String {
    let key = match old {
        old if is_update_copy(old) => "screens.lost-history",
        old if is_aside(old) => "screens.locked-out",
        _ => "screens.old-history",
    };
    lang.say(key, &[])
}

/// An empty history can be the wish of the person, who has deleted everything since.
fn if_filled(view: &View, then: impl FnOnce(&Rc<View>, bool) + Send + 'static) {
    view.send(Job::With(Box::new(move |store| {
        let clips = store.clips();
        Box::new(move |view| match clips {
            Ok(clips) => then(view, clips > 0),
            Err(e) => tell(view, "failed", &[("reason", &reason(&e))]),
        })
    })));
}

/// "Get my clips back".
pub(super) fn get_back(view: &Rc<View>) {
    let (old, sure) = {
        let held = view.held.borrow();
        (held.old_history.clone(), held.damaged_now)
    };
    let Some(old) = old else { return };
    if sure {
        return start(view, old, None);
    }
    if_filled(view, move |view, is_filled| {
        if is_filled {
            start(view, old, None);
        } else {
            ask_if_wanted(view, old);
        }
    });
}

fn start(view: &Rc<View>, old: PathBuf, password: Option<Zeroizing<String>>) {
    // Also of what ran before this click.
    tell(view, "running", &[]);
    if let Some(running) = Running::begin(view) {
        let copying = Copying::of(view, old, running);
        Copying {
            password,
            ..copying
        }
        .go_on(view);
    }
}

/// The old history has another password than this one, or this one has none.
fn ask_for_password(view: &Rc<View>, old: PathBuf) {
    if !view.rests_on(Screen::Status) {
        // Nobody may be waiting for the clips, and the button stays.
        return tell_of(view);
    }
    view.end_notice(Cause::Done);
    lock_run::ask_other(
        view,
        Other::Old,
        old.clone(),
        move |view, password| match password {
            Ok(password) => start(view, old, Some(password)),
            Err(why) => view.tell(Cause::NotDone, &why.sentence(&view.lang())),
        },
    );
}

pub(crate) fn ask(
    view: &Rc<View>,
    hint: &str,
    rows: Vec<PickRow>,
    then: impl Fn(&Rc<View>, &str) + 'static,
) {
    view.choose(
        hint,
        move |typed| fitting(&rows, typed),
        move |view, chosen, _| {
            then(view, chosen);
            Ok(())
        },
    );
}

fn ask_if_wanted(view: &Rc<View>, old: PathBuf) {
    if !view.rests_on(Screen::Status) {
        return;
    }
    if view.held.borrow().recovers {
        return tell(view, "running", &[]);
    }
    let (hint, rows) = {
        let lang = view.lang();
        let copy = Act::Rescue.words(&lang);
        let leave_text = match is_update_copy(&old) {
            true => "leave-copy-text",
            false => "leave-text",
        };
        let rows = vec![
            answer("copy", &copy.label, &copy.text),
            answer(
                "leave",
                &say(&lang, "leave", &[]),
                &say(&lang, leave_text, &[]),
            ),
        ];
        (say(&lang, "ask-empty", &[]), rows)
    };
    ask(view, &hint, rows, move |view, chosen| {
        let old = old.clone();
        // Behind the way back to the screen, which clears what was told.
        (view.post)(match chosen {
            "copy" => Box::new(move |view| start(view, old, None)),
            _ => Box::new(leave),
        });
    });
}

/// The person does not want the clips. The file stays.
fn leave(view: &Rc<View>) {
    view.send(Job::With(Box::new(|store| {
        let next = forget(store);
        Box::new(move |view| match next {
            Ok(next) => {
                view.held.borrow_mut().old_history = next;
                view.show_status();
            }
            Err(e) => view.tell(Cause::NotDone, &format!("{}.", reason(&e))),
        })
    })));
}

/// Gives the one that has waited behind it.
fn forget(store: &Store) -> Result<Option<PathBuf>, Error> {
    store.forget_recovered()?;
    store.recovered_from()
}

impl Copying {
    fn of(view: &View, old: PathBuf, running: Running) -> Copying {
        Copying::with(&lock_run::work_of(view), old, running)
    }

    fn with(lock: &LockWork, old: PathBuf, running: Running) -> Copying {
        let lock = LockWork {
            history: old.clone(),
            keeper: lock.keeper.clone(),
            tried: Tried::default(),
        };
        Copying {
            old,
            rescue: None,
            password: None,
            lock,
            fails_since: None,
            running,
        }
    }

    fn go_on(self, view: &View) {
        view.send(Job::With(Box::new(move |store| {
            let went = self.step(store);
            Box::new(move |view| went.follow(view))
        })));
    }

    fn open(&self, store: &Store) -> Result<Rescue, Error> {
        let opened = Rescue::open(&self.old, store);
        if !matches!(opened, Err(Error::NeedsPassword { .. })) {
            return opened;
        }
        let key = match &self.password {
            Some(password) => lock::unlock(&self.old, password)?,
            // The login opened it before it was set aside.
            None => match self.lock.key_from_login() {
                Ok(key) => key,
                Err(_) => return opened,
            },
        };
        Rescue::open_with(&self.old, &key, store)
    }

    fn step(mut self, store: &mut Store) -> Went {
        let step = match &mut self.rescue {
            Some(rescue) => rescue.step(store),
            None => self.open(store).map(|rescue| {
                self.rescue = Some(rescue);
                true
            }),
        };
        match step {
            Ok(true) => {
                self.fails_since = None;
                Went::On(Box::new(self), PAUSE)
            }
            Ok(false) => {
                let rescue = self.rescue.take();
                let rescued = Rescued {
                    old: self.old,
                    copied: rescue.as_ref().map_or(0, |rescue| rescue.copied),
                    unreadable: rescue.as_ref().map_or(0, |rescue| rescue.unreadable),
                    private: rescue.is_some_and(|rescue| rescue.holds_private()),
                };
                // Without an answer the next start names it.
                Went::Done(rescued, store.recovered_from().ok().flatten())
            }
            Err(e) if e.may_pass() => {
                let since = *self.fails_since.get_or_insert_with(Instant::now);
                if since.elapsed() < PATIENCE {
                    return Went::On(Box::new(self), TRY_AGAIN);
                }
                Went::Failed(reason(&e))
            }
            Err(Error::NeedsPassword { .. }) => Went::NeedsPassword(self.old),
            Err(e) if self.rescue.is_none() && is_unreadable(&e) => match forget(store) {
                Ok(next) => Went::Unreadable(self.old, next),
                Err(e) => Went::Failed(reason(&e)),
            },
            Err(e) => Went::Failed(reason(&e)),
        }
    }
}

fn is_unreadable(error: &Error) -> bool {
    matches!(error, Error::NotPlain) || NotSaved::from(error) == NotSaved::Damaged
}

impl Went {
    fn follow(self, view: &Rc<View>) {
        match self {
            Went::On(copying, pause) => {
                let post = copying.running.post.clone();
                Timer::single_shot(pause, move || {
                    post(Box::new(move |view| copying.go_on(view)));
                });
            }
            Went::Done(rescued, next) => {
                let stuck = view.held.borrow().private_stuck || rescued.private;
                let said = told(&view.lang(), &rescued, stuck);
                {
                    let mut held = view.held.borrow_mut();
                    held.old_history = next;
                    held.rescued = Some(rescued);
                }
                view.show_status();
                ask_to_delete(view);
                view.tell(Cause::Done, &said);
            }
            Went::Unreadable(old, next) => {
                view.held.borrow_mut().old_history = next;
                view.show_status();
                let key = match is_update_copy(&old) {
                    true => "unreadable-copy",
                    false => "unreadable",
                };
                tell(view, key, &[("file", &name(&old))]);
            }
            Went::NeedsPassword(old) => ask_for_password(view, old),
            // What was copied stays, and the same button goes on with the rest.
            Went::Failed(why) => tell(view, "failed", &[("reason", &why)]),
        }
    }
}

fn told(lang: &Lang, rescued: &Rescued, private_stuck: bool) -> String {
    let mut said = vec![lang.count("status.old.done", rescued.copied, &[])];
    if rescued.unreadable > 0 {
        said.push(lang.count("status.old.lost", rescued.unreadable, &[]));
    }
    said.push(say(lang, "not-along", &[]));
    if private_stuck {
        said.push(say(lang, "private", &[]));
    }
    said.join(" ")
}

/// Once for each copy that has ended, on the status screen or when it opens the next time.
pub(super) fn ask_to_delete(view: &Rc<View>) {
    if !view.rests_on(Screen::Status) {
        return;
    }
    let Some(rescued) = view.held.borrow_mut().rescued.take() else {
        return;
    };
    let file = name(&rescued.old);
    let (hint, rows) = {
        let lang = view.lang();
        let delete = match rescued.unreadable {
            0 => say(&lang, "delete", &[]),
            lost => lang.count("status.old.delete-lost", lost, &[]),
        };
        let key = match is_update_copy(&rescued.old) {
            true => "keep-copy-text",
            false => "keep-text",
        };
        let keep_text = say(&lang, key, &[("file", &file)]);
        let rows = vec![
            answer("keep", &say(&lang, "keep", &[]), &keep_text),
            answer("delete", &delete, &say(&lang, "delete-text", &[])),
        ];
        (say(&lang, "ask-delete", &[]), rows)
    };
    let old = rescued.old;
    ask(view, &hint, rows, move |view, chosen| {
        if chosen == "delete" {
            delete(view, old.clone());
        }
    });
}

fn delete(view: &View, old: PathBuf) {
    view.send(Job::With(Box::new(move |_| {
        let deleted = Store::delete_set_aside(&old);
        Box::new(move |view| match deleted {
            Ok(()) => tell(view, "deleted", &[]),
            Err(e) => {
                let (file, why) = (name(&old), reason(&e));
                tell(view, "not-deleted", &[("file", &file), ("reason", &why)]);
            }
        })
    })));
}

/// "Begin a new history".
pub(super) fn begin_anew(view: &Rc<View>) {
    tell(view, "running", &[]);
    let Some(running) = Running::begin(view) else {
        return;
    };
    let lock = lock_run::work_of(view);
    let work = Job::Reopen(Box::new(move |mut vault| {
        let began = SystemTime::now();
        let (mut went, aside) = lock.begin_anew(&mut vault);
        // Opening the same file again can set it aside as well.
        let next = went.beside.as_mut().and_then(|it| it.recovered_from.take());
        let (old, why) = match aside {
            Ok(old) => (Some(old), String::new()),
            Err(why) => (None, why),
        };
        let mut copying = old.map(|old| Copying::with(&lock, old, running));
        if let (Some(store), Some(copying)) = (&vault.store, &mut copying) {
            // From here on the next start knows the old one too. An error comes again in the first step.
            copying.rescue = copying.open(store).ok();
        }
        let call: Call = Box::new(move |view| {
            let is_open = went.is_open;
            lock_run::came(view, went, began);
            {
                let mut held = view.held.borrow_mut();
                held.damaged_now |= next.is_some();
                let old = copying.as_ref().map(|copying| copying.old.clone());
                held.old_history = old.or(next).or(held.old_history.take());
            }
            match copying {
                Some(copying) if is_open => {
                    view.heard(Event::Saved);
                    copying.go_on(view);
                }
                Some(copying) => tell(view, "closed", &[("file", &name(&copying.old))]),
                None => {
                    // The old one goes on unless another Hoardling has it.
                    let key = match is_open {
                        true => "not-begun",
                        false => "not-begun-closed",
                    };
                    tell(view, key, &[("reason", &why)]);
                }
            }
        });
        (vault, call)
    }));
    // A refusal answers a click, so it goes before the notice of the damage.
    view.send(Job::OrElse(
        Box::new(work),
        Box::new(|view| view.bring_notice(Cause::HistoryTrouble)),
    ));
}
