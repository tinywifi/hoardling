//! Clips that the mouse takes out of the window.

use super::View;
use crate::clipboard::{Aim, Carried, What};
use crate::commands::{Here, paste};
use crate::notice_queue::Cause;
use crate::opening;
use crate::shape;
use crate::worker::Job;
use crate::{Clips, MainWindow, Sight};
use hoardling_core::ClipId;
use hoardling_sys::Error;
use hoardling_sys::drag::{Ended, Load, Picture};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, SharedString};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// A wider row would hide the place where the clip is to go.
const MOST_WIDE: f32 = 300.0;

#[derive(Default)]
pub(super) struct Drags {
    /// The press whose clips are still being read.
    waits: RefCell<Option<Waits>>,
    /// The system has the mouse.
    goes_on: Cell<bool>,
    /// The window still believes that the button of the last drag is down. While it does, it is not
    /// told that the mouse leaves it.
    seems_down: Cell<bool>,
}

struct Waits {
    is_down: Arc<AtomicBool>,
    clips: Vec<ClipId>,
    aim: Aim,
    seen: Sight,
}

impl View {
    /// The button is down on a row, and the mouse has moved on from there. Whether that becomes a drag.
    pub(super) fn on_drag(&self, index: i32, seen: Sight) -> bool {
        let Some(window) = self.window() else {
            return false;
        };
        let is_closed = self.first.get() || self.no_history.get() || self.lock.is_locking();
        let is_asked = self.page().is_some() || window.global::<Clips>().get_question();
        let is_busy = self.drags.goes_on.get() || self.clipboard.is_pasting();
        let Here { clips, .. } = self.with_picked(index);
        if is_closed || is_asked || is_busy || clips.is_empty() {
            return false;
        }
        let title = match &clips[..] {
            [only] => only.title.clone(),
            _ => None,
        };
        let is_down = Arc::new(AtomicBool::new(true));
        let what = What::Drag {
            is_down: is_down.clone(),
            title,
        };
        let clips: Vec<ClipId> = clips.iter().map(|row| row.id).collect();
        let order = paste::order_for_drag(self, clips.clone(), what);
        let aim = self.clipboard.aim(None, true, 0);
        self.drags.waits.replace(Some(Waits {
            is_down,
            clips,
            aim: aim.clone(),
            seen,
        }));
        self.clipboard.paste(order, aim);
        true
    }

    /// The button is up, so nobody waits for the clips any more.
    pub(super) fn on_let_go(&self) {
        if let Some(waits) = self.drags.waits.take() {
            waits.is_down.store(false, Ordering::SeqCst);
        }
    }

    /// The clips are there for the press with this `is_down`.
    pub(crate) fn begin_drag(self: &Rc<Self>, is_down: &Arc<AtomicBool>, carried: Carried) {
        let is_same = |waits: &mut Waits| Arc::ptr_eq(&waits.is_down, is_down);
        let waits = self.drags.waits.borrow_mut().take_if(is_same);
        let window = self.window().filter(|_| !self.clipboard.is_pasting());
        let (Some(waits), Some(window)) = (waits, window) else {
            return self.not_taken(carried.pictures);
        };
        let count = (waits.clips.len() > 1).then(|| self.lang().number(waits.clips.len() as u64));
        let load = Load {
            formats: carried.formats,
            instead: carried.instead,
            file_name: carried.file_name,
            picture: picture_of(&window, &waits.seen, count),
        };
        let pictures = carried.pictures.clone();
        let carried = Carried {
            formats: Vec::new(),
            instead: Vec::new(),
            file_name: None,
            ..carried
        };
        let view = Rc::downgrade(self);
        let then = Box::new(move |how| {
            if let Some(view) = view.upgrade() {
                view.on_drag_ended(how, waits, carried);
            }
        });
        // Before the system takes the mouse, which can take the front as well.
        self.drags.goes_on.set(true);
        let began = opening::with_handle(&window, |handle| self.platform.drag(handle, load, then));
        let gone = || Err(Error::Os("the window is gone".into()));
        match began.unwrap_or_else(gone) {
            // The window would wait for a button that goes up elsewhere.
            Ok(()) => {
                self.drags.seems_down.set(true);
                shape::let_go(&window);
            }
            Err(e) => {
                self.drags.goes_on.set(false);
                self.not_taken(pictures);
                let why = self
                    .lang()
                    .say("paste.not-dragged", &[("why", &e.to_string())]);
                self.tell(Cause::NotDone, &why);
            }
        }
    }

    pub(super) fn is_dragging(&self) -> bool {
        self.drags.goes_on.get()
    }

    pub(crate) fn on_mouse_button(&self) {
        self.drags.seems_down.set(false);
    }

    /// Without this the row under the mouse stays lit after it.
    pub(crate) fn on_mouse_gone(&self) {
        if let Some(window) = self.window().filter(|_| self.drags.seems_down.get()) {
            shape::let_go(&window);
        }
    }

    fn not_taken(&self, pictures: Vec<PathBuf>) {
        if !pictures.is_empty() {
            self.send(Job::NotTaken(pictures));
        }
    }

    fn on_drag_ended(self: &Rc<Self>, how: Ended, waits: Waits, carried: Carried) {
        self.drags.goes_on.set(false);
        if let Some(window) = self.window() {
            release_keys(&window);
        }
        let Ended::Taken { instead } = how else {
            return self.not_taken(carried.pictures);
        };
        self.end_notice(Cause::NotPasted);
        // In another history the numbers belong to other clips.
        let is_same_history = self.clipboard.gone_on(&waits.aim) != Some("other-history");
        let is_whole = match instead {
            true => carried.is_whole_instead,
            false => carried.is_whole,
        };
        let has_wipes = !carried.wipes.is_empty();
        if is_same_history {
            if let Some(last) = waits.clips.last() {
                self.history.used(*last);
            }
            self.send(Job::Used(waits.clips));
            for wipe in carried.wipes.into_iter().filter(|_| is_whole) {
                self.send(Job::Pasted(wipe));
            }
        }
        if !self.settings().stay_open {
            self.close();
        }
        if has_wipes && !(is_same_history && is_whole) {
            self.remark(&self.lang().say("privacy.stays", &[]));
        }
    }
}

/// The other program can have got the release of a key that was held for the path.
fn release_keys(window: &MainWindow) {
    use Key::{Control, ControlR, Meta, MetaR, Shift, ShiftR};
    for key in [Control, ControlR, Meta, MetaR, Shift, ShiftR] {
        let text = SharedString::from(key);
        window
            .window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    }
}

/// The row as it looks now, from its left end. `None` where the window cannot be drawn into a picture.
fn picture_of(window: &MainWindow, seen: &Sight, count: Option<String>) -> Option<Picture> {
    let clips = window.global::<Clips>();
    let right = seen.x + seen.width.min(MOST_WIDE);
    clips.set_carried_to(LogicalPosition::new(right, seen.y));
    clips.set_carried(count.unwrap_or_default().into());
    let drawn = window.window().take_snapshot();
    clips.set_carried(SharedString::new());
    let drawn = drawn.ok()?;

    let scale = window.window().scale_factor();
    let pixels = |length: f32, most: u32| ((length * scale).round() as u32).min(most);
    let (left, right) = (pixels(seen.x, drawn.width()), pixels(right, drawn.width()));
    let top = pixels(seen.y, drawn.height());
    let bottom = pixels(seen.y + seen.height, drawn.height());
    let width = right.checked_sub(left).filter(|width| *width > 0)?;
    let height = bottom.checked_sub(top).filter(|height| *height > 0)?;
    let lines = drawn.as_bytes().chunks_exact(4 * drawn.width() as usize);
    let lines = lines.skip(top as usize).take(height as usize);
    let part = 4 * left as usize..4 * right as usize;
    let rgba = lines
        .flat_map(|line| &line[part.clone()])
        .copied()
        .collect();
    let inside = |at: f32, size: u32| ((at * scale) as i32).clamp(0, size as i32 - 1);
    Some(Picture {
        width,
        height,
        rgba,
        pointer: (
            inside(seen.pointer.x, width),
            inside(seen.pointer.y, height),
        ),
    })
}
