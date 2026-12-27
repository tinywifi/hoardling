//! The lock of the history on the thread of the window: which page it shows, and what follows from an
//! answer. `lock_work` does what takes long.

use crate::Screen;
use crate::lock_work::{Known, Went};
use crate::screens::{status::recovery, unlock};
use crate::unlock_view::{self, Facts, OpenedBy, Refused, State};
use crate::view::View;
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::SystemTime;

#[derive(Default)]
pub struct LockRun {
    /// The page, and `None` while there is none to show. It outlives the window: whoever opens that the
    /// next time sees what became of their click.
    shown: RefCell<Option<Shown>>,
}

struct Shown {
    state: State,
    known: Known,
    refused: Option<Refused>,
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
}

/// What the page says now, or nothing if there is none.
pub(crate) fn view_of(view: &View) -> Option<unlock_view::View> {
    let shown = view.lock.shown.borrow();
    let shown = shown.as_ref()?;
    let history = view.history();
    let known = &shown.known;
    let facts = Facts {
        history: &history,
        plain_copy: known.plain_copy.as_deref(),
        complete_copy: known.complete_copy,
        copy_failed: false,
        backups: 0,
        backup_folder: Path::new(""),
        damaged: known.damaged.len() as u64,
        opened_by: OpenedBy::Password,
        password_damaged: known.password_damaged,
        login_on: known.login_on,
        reader: None,
        reader_on: false,
        no_tpm: false,
        refused: shown.refused,
    };
    Some(unlock_view::view(&view.lang(), shown.state, &facts))
}

/// Goes by what some work on the lock has led to. `began` is when it went to the history.
pub fn came(view: &Rc<View>, went: Went, began: SystemTime) {
    match went.is_open {
        true => view.on_history_back(),
        false => view.stay_closed(),
    }
    view.lock.shown.replace(went.page.map(|state| Shown {
        state,
        known: went.known,
        refused: None,
    }));
    if let Some(old) = went.beside.and_then(|beside| beside.recovered_from) {
        recovery::at_start(view, old, began);
    }
    let is_there = view.is_open() && view.shown() == Screen::Unlock;
    match view.lock.has_page() {
        true if is_there => unlock::refresh(view),
        true if view.is_open() && !went.is_open => view.go(Screen::Unlock, ""),
        false if is_there => view.go(Screen::Clips, ""),
        _ => {}
    }
}
