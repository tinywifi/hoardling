//! Clips that the mouse takes out of the window, and what other programs let go of over it.

use super::{Call, View, note_window};
use crate::clipboard::{Aim, Carried, What};
use crate::commands::{Here, paste};
use crate::direction::is_rtl;
use crate::notice_queue::Cause;
use crate::opening;
use crate::recording::Recording;
use crate::screens::News;
use crate::shape;
use crate::worker::{Job, now_ms};
use crate::{Clips, MainWindow, Sight};
use hoardling_core::{Added, App, Capture, ClipId, GroupId, Source, Store};
use hoardling_sys::drag::{Dropped, Ended, Load, Over, Picture};
use hoardling_sys::{Error, source_app};
use slint::platform::{Key, WindowEvent};
use slint::{
    ComponentHandle, LogicalPosition, Model, Rgba8Pixel, SharedPixelBuffer, SharedString, Timer,
};
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// A wider row would hide the place where the clip is to go.
const MOST_WIDE: f32 = 300.0;
/// The space between two words is smaller, and that between the text of a row and what follows is not.
const COLUMNS: f32 = 10.0;
/// The window is drawn first.
const SOON: Duration = Duration::from_millis(50);

#[derive(Default)]
pub(super) struct Drags {
    /// The press whose clips are still being read.
    waits: RefCell<Option<Waits>>,
    /// The system has the mouse.
    goes_on: Cell<bool>,
    /// The window lost the focus meanwhile.
    was_left: Cell<bool>,
    /// The files that were made for that drag.
    pictures: RefCell<Vec<PathBuf>>,
    /// The window still believes that the button of the last drag is down. While it does, it is not
    /// told that the mouse leaves it.
    seems_down: Cell<bool>,
    /// The window that is there now takes what is dropped on it.
    takes_drops: Cell<bool>,
}

struct Waits {
    is_down: Arc<AtomicBool>,
    clips: Vec<ClipId>,
    aim: Aim,
    seen: Sight,
    from_right: bool,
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
        let row = window.global::<Clips>().get_rows().row_data(index as usize);
        self.drags.waits.replace(Some(Waits {
            is_down,
            clips,
            aim: aim.clone(),
            seen,
            from_right: row.is_some_and(|row| is_rtl(&row.line)),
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
            picture: picture_of(&window, &waits, count),
        };
        self.drags.pictures.replace(carried.pictures);
        let carried = Carried {
            formats: Vec::new(),
            instead: Vec::new(),
            file_name: None,
            pictures: Vec::new(),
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
        self.drags.was_left.set(false);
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
                self.end_pictures();
                let why = self
                    .lang()
                    .say("paste.not-dragged", &[("why", &e.to_string())]);
                self.tell(Cause::NotDone, &why);
            }
        }
    }

    /// The window has lost the focus. Whether a drag goes on, whose end says what becomes of the window.
    pub(super) fn is_left_in_a_drag(&self) -> bool {
        let goes_on = self.drags.goes_on.get();
        self.drags.was_left.set(goes_on);
        goes_on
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

    /// Nobody gets the files of the drag, or nobody could take them back later because Hoardling ends.
    pub(super) fn end_pictures(&self) {
        self.not_taken(self.drags.pictures.take());
    }

    fn on_drag_ended(self: &Rc<Self>, how: Ended, waits: Waits, carried: Carried) {
        self.drags.goes_on.set(false);
        if let Some(window) = self.window() {
            release_keys(&window);
        }
        let Ended::Taken { .. } = how else {
            self.end_pictures();
            if self.drags.was_left.get() && self.behind.get() {
                self.on_left();
            }
            return;
        };
        self.drags.pictures.take();
        self.end_notice(Cause::NotPasted);
        // In another history the numbers belong to other clips.
        let is_same_history = self.clipboard.gone_on(&waits.aim) != Some("other-history");
        let is_whole = carried.is_whole;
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

    /// Comes with every opening, a moment after the window can be seen.
    pub(super) fn take_drops_soon(self: &Rc<Self>) {
        if self.drags.takes_drops.get() {
            return;
        }
        let view = Rc::downgrade(self);
        Timer::single_shot(SOON, move || {
            if let Some(view) = view.upgrade() {
                view.take_drops();
            }
        });
    }

    /// The window is a new one.
    pub(super) fn takes_no_drops(&self) {
        self.drags.takes_drops.set(false);
    }

    fn take_drops(self: &Rc<Self>) {
        let window = self.window.borrow().as_ref().map(MainWindow::clone_strong);
        let Some(window) = window.filter(|_| !self.drags.takes_drops.replace(true)) else {
            return;
        };
        let view = Rc::downgrade(self);
        let on_over = Rc::new(move |over| {
            if let Some(view) = view.upgrade() {
                view.on_over(over);
            }
        });
        note_window(opening::with_handle(&window, |handle| {
            self.platform.take_drops(handle, on_over)
        }));
    }

    fn on_over(self: &Rc<Self>, over: Over) {
        // Before its settings are chosen, Hoardling keeps nothing.
        if self.first.get() {
            return;
        }
        match over {
            Over::Comes if self.why_no_drop().is_none() => {
                if let Some(window) = self.window() {
                    window.global::<Clips>().set_drop_comes(true);
                    self.tell(Cause::DropComes, &self.lang().say("drop.let-go", &[]));
                }
            }
            Over::Comes => {}
            Over::Gone => self.end_drop(),
            Over::Dropped(dropped) => {
                self.end_drop();
                self.on_dropped(dropped);
            }
            Over::Failed => {
                self.end_drop();
                let failed = || self.lang().say("drop.failed", &[]);
                let why = self.why_no_drop().unwrap_or_else(failed);
                self.tell(Cause::NotDone, &why);
            }
        }
    }

    pub(super) fn end_drop(&self) {
        if let Some(window) = self.window() {
            window.global::<Clips>().set_drop_comes(false);
        }
        self.end_notice(Cause::DropComes);
    }

    fn why_no_drop(&self) -> Option<String> {
        if self.no_history.get() || self.lock.is_locking() {
            Some(self.why_not_recording())
        } else if self.is_paused() {
            Some(self.lang().say("drop.paused", &[]))
        } else {
            None
        }
    }

    fn on_dropped(self: &Rc<Self>, dropped: Dropped) {
        let private = || self.lang().say("drop.private", &[]);
        let why = self.why_no_drop().or_else(|| dropped.private.then(private));
        if let Some(why) = why {
            return self.tell(Cause::NotDone, &why);
        }
        let recording = Recording::new(&self.loaded.borrow(), self.lang());
        let (lang, group) = (self.lang(), self.open_group());
        self.send(Job::With(Box::new(move |store| {
            let added = add(store, &recording, dropped, group);
            Box::new(move |view: &Rc<View>| {
                match added {
                    Ok(()) => view.tell(Cause::Done, &lang.say("drop.added", &[])),
                    Err(Refused::Because(why)) => view.tell(Cause::NotDone, &why),
                    Err(Refused::Key(key)) => view.tell(Cause::NotDone, &lang.say(key, &[])),
                }
                view.follow(News::Clips);
            }) as Call
        })));
    }
}

enum Refused {
    Because(String),
    /// Of a sentence.
    Key(&'static str),
}

/// As `hoardling add` does it.
fn add(
    store: &mut Store,
    recording: &Recording,
    dropped: Dropped,
    group: Option<GroupId>,
) -> Result<(), Refused> {
    let from = dropped.from.unwrap_or_default();
    let clip = Capture {
        formats: dropped.formats,
        source_app: stored_name(&from),
        at: now_ms(),
        origin: Default::default(),
    };
    if let Err(why) = recording.judge_made(&clip, &from) {
        return Err(why.map_or(Refused::Key("drop.not-checked"), Refused::Because));
    }
    let not_saved =
        |e: hoardling_core::Error| Refused::Because(recording.not_saved(&e.to_string()));
    let id = match store.add_made(&clip).map_err(not_saved)? {
        Added::New(id) | Added::Moved(id) | Added::Restored(id) => id,
        Added::TooLarge => return Err(Refused::Key("drop.too-large")),
    };
    if let (Some(app), Some(name)) = (&clip.source_app, &from.program)
        && app != name
    {
        // The next copy from there brings the name again.
        let _ = store.set_app_name(app, name);
    }
    if group.is_some() {
        match store.set_group(&[id], group) {
            // It was deleted a moment ago.
            Err(hoardling_core::Error::Missing) => {}
            moved => {
                moved.map_err(not_saved)?;
            }
        }
    }
    Ok(())
}

fn stored_name(from: &App) -> Option<String> {
    let source = Source {
        program: from.program.clone(),
        path: from.path.clone(),
        ..Source::default()
    };
    source_app(&source, cfg!(target_os = "macos"))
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

/// The row as it looks now, from its left end or, for a text from the right, from where that begins.
/// `None` where the window cannot be drawn into a picture.
fn picture_of(window: &MainWindow, waits: &Waits, count: Option<String>) -> Option<Picture> {
    let seen = &waits.seen;
    let mut drawn = window.window().take_snapshot().ok()?;
    let scale = window.window().scale_factor();
    let pixels = |length: f32, most: u32| ((length * scale).round() as u32).min(most) as usize;
    let (wide, high) = (drawn.width(), drawn.height());
    let mut left = pixels(seen.x, wide);
    let right = pixels(seen.x + seen.width.min(MOST_WIDE), wide);
    let (top, bottom) = (pixels(seen.y, high), pixels(seen.y + seen.height, high));
    let mut width = right.checked_sub(left).filter(|width| *width > 0)?;
    let height = bottom.checked_sub(top).filter(|height| *height > 0)?;
    if seen.width > MOST_WIDE {
        // The row can have a border.
        let border = pixels(4.0, high).min(height / 2);
        let row = left..pixels(seen.x + seen.width, wide);
        let lines = part(&drawn, row.clone(), top + border..bottom - border);
        let is_empty = |at| is_empty(&lines, at);
        let goes_on = before_a_cut_word(is_empty, width, pixels(COLUMNS, wide)).is_none();
        let from_right = (waits.from_right && goes_on)
            .then(|| end_of_text(is_empty, width..row.len(), pixels(COLUMNS, wide)));
        let before = |gap| match from_right {
            Some(end) => before_a_cut_word(|at| is_empty(end - 1 - at), width, pixels(gap, wide)),
            None => before_a_cut_word(is_empty, width, pixels(gap, wide)),
        };
        // The number does not cover a word if there is a gap for it.
        let for_number = count.as_ref().and_then(|_| before(30.0));
        width = for_number.or_else(|| before(4.0)).unwrap_or(width);
        left += from_right.map_or(0, |end| end - width);
    }
    if let Some(count) = count {
        let clips = window.global::<Clips>();
        // Never over the beginning of the text.
        let end = if waits.from_right {
            left as f32 / scale + 36.0
        } else {
            (left + width) as f32 / scale
        };
        clips.set_carried_to(LogicalPosition::new(end, seen.y));
        clips.set_carried(count.into());
        let again = window.window().take_snapshot();
        clips.set_carried(SharedString::new());
        drawn = again.ok()?;
    }
    let inside = |at: f32, size: usize| (at as i32).clamp(0, size as i32 - 1);
    Some(Picture {
        width: width as u32,
        height: height as u32,
        rgba: part(&drawn, left..left + width, top..bottom).concat(),
        pointer: (
            inside((seen.x + seen.pointer.x) * scale - left as f32, width),
            inside(seen.pointer.y * scale, height),
        ),
    })
}

/// The bytes of these columns, line by line.
fn part(
    drawn: &SharedPixelBuffer<Rgba8Pixel>,
    columns: Range<usize>,
    lines: Range<usize>,
) -> Vec<&[u8]> {
    let all = drawn.as_bytes().chunks_exact(4 * drawn.width() as usize);
    let some = all.skip(lines.start).take(lines.len());
    some.map(|line| &line[4 * columns.start..4 * columns.end])
        .collect()
}

/// Whether nothing is drawn in this column.
fn is_empty(lines: &[&[u8]], at: usize) -> bool {
    let mut below = lines.windows(2).flat_map(|two| {
        let pixel = 4 * at..4 * at + 4;
        two[0][pixel.clone()].iter().zip(&two[1][pixel])
    });
    // The ground of a round row is not the same to the last bit in all of its lines.
    below.all(|(one, other)| one.abs_diff(*other) <= 2)
}

/// Behind a text that goes on at the start of `rest`, with the first gap of this size after it.
fn end_of_text(is_empty: impl Fn(usize) -> bool, rest: Range<usize>, gap: usize) -> usize {
    let mut end = rest.start;
    for at in rest.clone() {
        if !is_empty(at) {
            end = at + 1;
        } else if at + 1 - end >= gap {
            return at + 1;
        }
    }
    rest.end
}

/// So much of `width` ends with a whole word. Empty columns are between words if there are as many as
/// `gap`. `None` if there is no such gap in the second half.
fn before_a_cut_word(is_empty: impl Fn(usize) -> bool, width: usize, gap: usize) -> Option<usize> {
    let mut end = width;
    for at in (width / 2..width).rev() {
        if !is_empty(at) {
            end = at;
        } else if end - at >= gap {
            return Some(end);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_ends_before_a_word_that_would_be_cut() {
        for (line, end) in [
            ("aa a   bbb   cc", Some(13)),
            ("aa a   bbb   c ", Some(13)),
            ("aa a   bb cc   ", Some(15)),
            ("aa   bbb ccc dd", None),
            ("               ", Some(15)),
        ] {
            let ink = line.bytes().flat_map(|letter| [letter; 4]);
            let (ink, ground) = (ink.collect::<Vec<u8>>(), [b' ' + 1; 60]);
            let lines = [&ground[..], &ink, &ground];
            let is_empty = |at| is_empty(&lines, at);
            assert_eq!(before_a_cut_word(is_empty, 15, 3), end, "{line:?}");
        }
    }

    #[test]
    fn a_text_ends_with_the_first_gap_that_is_wider_than_one_between_words() {
        for (line, end) in [
            ("aaaa bb cc    12 m", 14),
            ("aaaa          12 m", 10),
            ("aaaa bb cc dd ee  ", 18),
            ("aaaa bb cc dd ee f", 18),
        ] {
            let is_empty = |at| line.as_bytes()[at] == b' ';
            assert_eq!(end_of_text(is_empty, 6..line.len(), 4), end, "{line:?}");
        }
    }
}
