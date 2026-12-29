//! In-memory platform for tests and for working on the interface under Linux.

#[cfg(any(windows, target_os = "macos"))]
use crate::Target;
use crate::clipboard::{
    NotSaved, Taken, assemble, of_private, reads_for_all, tell_private, too_much_text,
};
use crate::drag::{self, Load, OnOver, Over};
use crate::keep::{self, Content, Whole};
use crate::keystroke::{self, Keystroke};
use crate::place::{Monitor, Native, Point, Rect};
use crate::rights::Ended;
use crate::type_text::{Keys, Piece, Typed, drive};
use crate::{
    Blocked, Chosen, Clipboard, Copied, Error, Event, Fields, HotkeyProblem, Pasted, Platform,
    TooLarge,
};
use hoardling_core::{App, Capture, Format, Seen, Source, Wanted};
use raw_window_handle::WindowHandle;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::mem;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

type OnEnd = Box<dyn FnOnce(drag::Ended)>;

thread_local! {
    // Both belong to the UI thread, and the clipboard goes to another one with the rest.
    static DRAG: RefCell<Option<OnEnd>> = const { RefCell::new(None) };
    static ON_OVER: RefCell<Option<OnOver>> = const { RefCell::new(None) };
}

/// What was in front, as a number.
#[cfg(not(any(windows, target_os = "macos")))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target(u32);

#[cfg(not(any(windows, target_os = "macos")))]
impl Target {
    fn made_up(number: u32) -> Target {
        Target(number)
    }
}

/// Keys that arrived, with what the clipboard held at that moment.
#[derive(Clone)]
pub struct Sent {
    pub to: Target,
    pub keys: Vec<Keystroke>,
    pub clipboard: Vec<Format>,
}

/// A copy, with the apps that can have made it.
type Copy = (Capture, Vec<Source>);

/// What the fake clipboard keeps of itself.
struct Kept {
    copied: Option<Copy>,
    written: Vec<Format>,
    is_marked: bool,
}

/// Clones share one clipboard.
#[derive(Clone)]
pub struct Fake {
    state: Arc<Mutex<State>>,
    reading: Arc<Mutex<()>>,
}

impl Default for Fake {
    fn default() -> Self {
        let state = State {
            front: Some(Target::made_up(1)),
            ..State::default()
        };
        Fake {
            state: Arc::new(Mutex::new(state)),
            reading: Arc::default(),
        }
    }
}

#[derive(Default)]
struct State {
    copied: Option<Copy>,
    /// What the app in front copies when it gets the keys for that, and whether it marks it as
    /// private.
    selected: Option<(Copy, bool)>,
    /// A program that copies for the one in front.
    helper: Option<String>,
    /// The apps that can have made a copy that is marked private.
    private: Vec<Source>,
    written: Vec<Format>,
    /// What we wrote last has the marks of a private copy.
    is_marked: bool,
    tray_words: Vec<String>,
    tray_lock: Option<String>,
    number: i64,
    /// The number after our own last write.
    own: Option<i64>,
    front: Option<Target>,
    app: Option<App>,
    keys_held: bool,
    sent: Vec<Sent>,
    typed: String,
    target: Option<Target>,
    reads: u32,
    mark_looks: u32,
    asked: Option<Fields>,
    unfinished: bool,
    delivered: Option<(i64, i64)>,
    /// The first number of the copy that is there, and the last.
    same: (i64, i64),
    /// The names of formats that do not come.
    lost: Vec<String>,
    blocked: Option<Blocked>,
    may_use_apps: Option<bool>,
    win_v_waits: bool,
    busy: u32,
    refused: Option<&'static str>,
    hotkeys: BTreeMap<u32, String>,
    chosen: Option<PathBuf>,
    calls: Vec<&'static str>,
    monitors: Vec<Monitor<Native>>,
    pointer: Option<Point<Native>>,
    caret: Option<Rect<Native>>,
    on_top: Option<bool>,
    /// The answer to the question for administrator rights, if this account can have them.
    accepts: Option<bool>,
    new_copy_ended: bool,
    dragged: Option<Load>,
    takes_drops: u32,
}

impl State {
    fn write(&mut self, formats: &[Format]) -> Result<(), Error> {
        self.calls.push("write");
        if self.busy > 0 {
            self.busy -= 1;
            return Err(Error::Busy);
        }
        self.written = formats.to_vec();
        self.is_marked = false;
        self.copied = None;
        self.private.clear();
        self.number += 1;
        self.own = (!formats.is_empty()).then_some(self.number);
        Ok(())
    }

    fn same_since(&self) -> i64 {
        let (first, last) = self.same;
        if last == self.number {
            first
        } else {
            self.number
        }
    }
}

/// Nothing ever happens on this one, but the window can be tried.
pub fn start(_on_event: impl Fn(Event) + 'static) -> Result<Box<dyn Platform>, Error> {
    Ok(Box::new(Fake::default()))
}

impl Fake {
    /// Stands in for the user copying something in one of these apps, the likeliest
    /// first. Without any, the read fails: that nobody has said where a copy came
    /// from must not pass for a source that the system does not know.
    pub fn copy(&self, capture: Capture, sources: Vec<Source>) {
        let mut state = self.state();
        state.copied = Some((capture, sources));
        state.private.clear();
        state.number += 1;
    }

    /// Stands in for one of these apps marking what is there as private, or copying something that
    /// is marked from the start.
    pub fn mark_private(&self, sources: Vec<Source>) {
        let mut state = self.state();
        state.copied = None;
        state.private = sources;
        state.number += 1;
    }

    /// The same for a mark that is only added, on macOS, where the number stays.
    pub fn add_mark(&self, sources: Vec<Source>) {
        self.mark_private(sources);
        self.state().number -= 1;
    }

    /// `copy` of something that is marked as private from the start.
    pub fn copy_private(&self, capture: Capture, sources: Vec<Source>) {
        let mut state = self.state();
        state.copied = Some((capture, sources.clone()));
        state.private = sources;
        state.number += 1;
    }

    /// Stands in for the person selecting something in one of these apps. An app that answers late
    /// is one where nothing is selected, and a `copy` that comes later.
    pub fn select(&self, capture: Capture, sources: Vec<Source>) {
        self.state().selected = Some(((capture, sources), false));
    }

    /// The same for something that the app marks as private when it copies it.
    pub fn select_private(&self, capture: Capture, sources: Vec<Source>) {
        self.state().selected = Some(((capture, sources), true));
    }

    /// Stands in for an app in front that has started this program, and has it do the copying.
    pub fn copies_through(&self, helper: &str) {
        self.state().helper = Some(helper.into());
    }

    /// Stands in for changes that nobody has told us about.
    pub fn set_clipboard_number(&self, number: i64) {
        self.state().number = number;
    }

    pub fn written(&self) -> Vec<Format> {
        self.state().written.clone()
    }

    /// Whether that was marked as private.
    pub fn is_marked(&self) -> bool {
        self.state().is_marked
    }

    /// Puts this app in front, or none, as when only the desktop is there.
    pub fn put_in_front(&self, app: Option<u32>) {
        self.state().front = app.map(Target::made_up);
    }

    /// Stands in for a program that is slow to hand over its copy. A read ends once this is
    /// dropped.
    pub fn hold_reads(&self) -> MutexGuard<'_, ()> {
        self.reading.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// How many reads have begun.
    pub fn reads(&self) -> u32 {
        self.state().reads
    }

    /// How often somebody has only asked for a mark.
    pub fn mark_looks(&self) -> u32 {
        self.state().mark_looks
    }

    /// What the last read asked for.
    pub fn asked(&self) -> Option<Fields> {
        self.state().asked
    }

    /// The program that every target belongs to.
    pub fn set_app(&self, app: App) {
        self.state().app = Some(app);
    }

    /// Stands in for somebody who does not let go of Shift, Ctrl, Alt or the system key.
    pub fn hold_modifiers(&self, held: bool) {
        self.state().keys_held = held;
    }

    /// What the apps in front got as keys, in order.
    pub fn sent(&self) -> Vec<Sent> {
        self.state().sent.clone()
    }

    pub fn typed(&self) -> String {
        self.state().typed.clone()
    }

    /// Stands in for a program that has not put its whole copy there yet.
    pub fn set_unfinished(&self, on: bool) {
        self.state().unfinished = on;
    }

    /// Stands in for a program that delivers what it had only promised of its copy.
    pub fn deliver(&self) {
        let mut state = self.state();
        let before = state.number;
        state.same = (state.same_since(), before + 2);
        state.number += 2;
        state.delivered = Some((before, state.number));
    }

    /// Stands in for a program that does so once more, with nothing left to deliver.
    pub fn deliver_again(&self) {
        let mut state = self.state();
        state.same = (state.same_since(), state.number + 1);
        state.number += 1;
    }

    /// Stands in for a program that is too slow with this format from now on.
    pub fn lose(&self, format: &str) {
        self.state().lost.push(format.into());
    }

    /// Makes every paste end like this.
    pub fn block(&self, why: Blocked) {
        self.state().blocked = Some(why);
    }

    /// Stands in for a system that asks for a permission, and for the person's answer.
    pub fn let_use_apps(&self, may: bool) {
        self.state().may_use_apps = Some(may);
    }

    /// Windows keeps Win+V until the next sign-in.
    pub fn hold_win_v(&self) {
        self.state().win_v_waits = true;
    }

    /// Makes that many writes find the clipboard in use.
    pub fn keep_busy(&self, writes: u32) {
        self.state().busy = writes;
    }

    /// Makes this an account that can get administrator rights. This is what the person answers when
    /// they are asked for them.
    pub fn offer_rights(&self, accept: bool) {
        self.state().accepts = Some(accept);
    }

    /// Stands in for the end of the copy that was started with these rights.
    pub fn end_new_copy(&self) {
        self.state().new_copy_ended = true;
    }

    /// Makes every call with this name fail.
    pub fn refuse(&self, call: &'static str) {
        self.state().refused = Some(call);
    }

    /// Makes every call work again.
    pub fn refuse_nothing(&self) {
        self.state().refused = None;
    }

    /// Without any, the window opens wherever the toolkit puts it.
    pub fn plug_in(&self, monitors: Vec<Monitor<Native>>) {
        self.state().monitors = monitors;
    }

    pub fn point_at(&self, pointer: Point<Native>) {
        self.state().pointer = Some(pointer);
    }

    pub fn type_at(&self, caret: Option<Rect<Native>>) {
        self.state().caret = caret;
    }

    /// What the window was told last. `None` before it was open.
    pub fn is_on_top(&self) -> Option<bool> {
        self.state().on_top
    }

    /// Makes the person pick this file or folder, or none.
    pub fn choose(&self, file: Option<PathBuf>) {
        self.state().chosen = file;
    }

    pub fn hotkeys(&self) -> BTreeMap<u32, String> {
        self.state().hotkeys.clone()
    }

    /// What the last drag offers. Gives it only once.
    pub fn dragged(&self) -> Option<Load> {
        self.state().dragged.take()
    }

    /// Stands in for the end of the drag that goes on. Belongs to the thread that has begun it.
    pub fn end_drag(&self, how: drag::Ended) {
        let then = DRAG.take().expect("a drag goes on");
        then(how);
    }

    /// Stands in for another program that drags something over the window that asked last. Belongs to
    /// the thread of the window.
    pub fn drag_over(&self, what: Over) {
        let on_over = ON_OVER.with_borrow(Clone::clone);
        on_over.expect("a window takes drops")(what);
    }

    /// How many windows have asked for drops.
    pub fn takes_drops(&self) -> u32 {
        self.state().takes_drops
    }

    /// The calls so far that change something outside, in order.
    pub fn calls(&self) -> Vec<&'static str> {
        self.state().calls.clone()
    }

    pub fn tray_words(&self) -> Vec<String> {
        self.state().tray_words.clone()
    }

    pub fn tray_lock(&self) -> Option<String> {
        self.state().tray_lock.clone()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn note(&self, call: &'static str) {
        self.state().calls.push(call);
    }

    fn try_to(&self, call: &'static str) -> Result<(), Error> {
        self.note(call);
        if self.state().refused == Some(call) {
            return Err(Error::Os("refused for a test".into()));
        }
        Ok(())
    }

    fn assembled(
        &self,
        want: &dyn Fn(&Source) -> Wanted,
        with: Fields,
    ) -> Result<Option<Copied>, NotSaved> {
        let _slow = self.hold_reads();
        let state = self.state();
        if state.refused == Some("read") {
            return Err(Error::Os("refused for a test".into()).into());
        }
        let (copied, number) = (state.copied.clone(), state.number);
        let private = state.private.clone();
        let lost = state.lost.clone();
        // `want` may ask us something.
        drop(state);
        if !with.private && !private.is_empty() {
            for source in private {
                tell_private(want, source);
            }
            return Ok(None);
        }
        let Some((capture, mut sources)) = copied else {
            return Ok(None);
        };
        if sources.is_empty() {
            return Err(Error::Os("nobody said where this copy came from".into()).into());
        }
        let formats = capture.formats.iter();
        let offered: Vec<&str> = formats.map(|format| &*format.name).collect();
        let mut wants = Vec::new();
        let mut addresses = Vec::new();
        for source in &mut sources {
            if !with.title {
                source.window_title = Seen::Missing;
            }
            addresses.push(mem::replace(&mut source.page_address, Seen::Missing));
            let wanted = want(source);
            if matches!(wanted, Wanted::Nothing { .. }) {
                return Ok(None);
            }
            wants.push(wanted);
        }
        let reads = reads_for_all(&wants, &offered, with.judged);
        if with.address {
            for (source, address) in sources.iter_mut().zip(addresses) {
                source.page_address = address;
            }
        }
        let mut formats = capture.formats;
        formats.retain(|format| !lost.contains(&format.name));
        let mut left = with.max_bytes;
        let mut too_large = Vec::new();
        formats.retain(|format| {
            let bytes = format.data.len();
            let is_wanted = reads.contains(&format.name);
            let is_kept = is_wanted && bytes <= left;
            if is_kept {
                left -= bytes;
            } else if is_wanted {
                too_large.push(TooLarge {
                    format: format.name.clone(),
                    bytes: Some(bytes),
                });
            }
            is_kept
        });
        let taken = Taken {
            formats,
            reads,
            wants,
            too_large,
            number,
        };
        let source = sources.remove(0);
        let mut copied = assemble(taken, with, source, sources)?;
        if let Some(copied) = &mut copied {
            copied.capture.at = capture.at;
        }
        Ok(copied)
    }

    /// Why no keys get to this window.
    fn blocked(&self, target: &Target) -> Option<Blocked> {
        let state = self.state();
        let away = (state.front.as_ref() != Some(target)).then_some(Blocked::NotInFront);
        state.blocked.or(away)
    }

    fn send(&self, target: &Target, keys: &[Keystroke]) {
        let mut state = self.state();
        let sent = Sent {
            to: target.clone(),
            keys: keys.to_vec(),
            clipboard: state.written.clone(),
        };
        state.sent.push(sent);
    }
}

impl Platform for Fake {
    fn clipboard(&self) -> Box<dyn Clipboard> {
        Box::new(self.clone())
    }

    fn remember_target(&self) {
        let mut state = self.state();
        state.target = state.front.clone();
        state.calls.push("remember_target");
    }

    fn target(&self) -> Option<Target> {
        self.state().target.clone()
    }

    fn give_way(&self, _: bool) {
        self.note("give_way");
    }

    fn monitors(&self) -> Vec<Monitor<Native>> {
        self.state().monitors.clone()
    }

    fn pointer(&self) -> Option<Point<Native>> {
        self.state().pointer
    }

    fn caret(&self, _: &[Monitor<Native>]) -> Option<Rect<Native>> {
        self.state().caret
    }

    fn come_forward(&self, _: Option<WindowHandle<'_>>, on_top: bool) -> Result<(), Error> {
        self.state().on_top = Some(on_top);
        self.try_to("come_forward")
    }

    fn stay_on_top(&self, _: Option<WindowHandle<'_>>, on: bool) -> Result<(), Error> {
        self.state().on_top = Some(on);
        self.try_to("stay_on_top")
    }

    fn ask_to_paste(&self) {
        self.note("ask_to_paste");
    }

    fn may_use_apps(&self) -> Option<bool> {
        self.state().may_use_apps
    }

    fn take_win_v(&self) -> Result<bool, Error> {
        self.try_to("take_win_v")?;
        Ok(!self.state().win_v_waits)
    }

    fn give_back_win_v(&self) -> Result<(), Error> {
        self.try_to("give_back_win_v")
    }

    fn set_hotkey(&self, id: u32, keys: &str) -> Result<(), Error> {
        let taken = |_| Error::Hotkey(keys.into(), HotkeyProblem::Taken);
        self.try_to("set_hotkey").map_err(taken)?;
        self.state().hotkeys.insert(id, keys.into());
        Ok(())
    }

    fn clear_hotkey(&self, id: u32) -> Result<(), Error> {
        self.try_to("clear_hotkey")?;
        self.state().hotkeys.remove(&id);
        Ok(())
    }

    fn register_again(&self) -> Vec<(u32, Error)> {
        self.note("register_again");
        let state = self.state();
        if state.refused != Some("set_hotkey") {
            return Vec::new();
        }
        let hotkeys = state.hotkeys.iter();
        let taken = |keys: &String| Error::Hotkey(keys.clone(), HotkeyProblem::Taken);
        hotkeys.map(|(id, keys)| (*id, taken(keys))).collect()
    }

    fn set_tray_words(&self, words: [&str; 3]) {
        self.state().tray_words = words.map(String::from).to_vec();
    }

    fn set_tray_lock(&self, words: Option<&str>) -> Result<(), Error> {
        self.state().tray_lock = words.map(String::from);
        Ok(())
    }

    fn set_paused(&self, on: bool) -> Result<(), Error> {
        self.try_to(if on { "pause" } else { "resume" })
    }

    fn set_skipping(&self, text: Option<&str>) -> Result<(), Error> {
        self.try_to(if text.is_some() {
            "skip"
        } else {
            "stop skipping"
        })
    }

    fn set_autostart(&self, on: bool) -> Result<(), Error> {
        self.try_to(if on {
            "start at login"
        } else {
            "stay out of login"
        })
    }

    fn set_tray_visible(&self, on: bool) -> Result<(), Error> {
        self.try_to(if on { "show icon" } else { "hide icon" })
    }

    fn can_elevate(&self) -> bool {
        self.state().accepts.is_some()
    }

    fn start_elevated(&self, _: &[&str]) -> Result<Option<Ended>, Error> {
        self.try_to("start_elevated")?;
        let accepted = self.state().accepts == Some(true);
        let fake = self.clone();
        Ok(accepted.then(|| Box::new(move || Ok(fake.state().new_copy_ended)) as Ended))
    }

    fn choose_file(&self, new_name: Option<&str>, then: Chosen) -> Result<(), Error> {
        self.try_to(if new_name.is_some() {
            "choose a new file"
        } else {
            "choose a file"
        })?;
        let chosen = self.state().chosen.clone();
        then(Ok(chosen));
        Ok(())
    }

    fn choose_folder(&self, then: Chosen) -> Result<(), Error> {
        self.try_to("choose a folder")?;
        let chosen = self.state().chosen.clone();
        then(Ok(chosen));
        Ok(())
    }

    fn release_memory(&self) {
        self.note("release_memory");
    }

    fn drag(&self, _: Option<WindowHandle<'_>>, load: Load, then: OnEnd) -> Result<(), Error> {
        self.try_to("drag")?;
        self.state().dragged = Some(load);
        DRAG.set(Some(then));
        Ok(())
    }

    fn take_drops(&self, _: Option<WindowHandle<'_>>, on_over: OnOver) -> Result<(), Error> {
        self.state().takes_drops += 1;
        ON_OVER.set(Some(on_over));
        Ok(())
    }
}

impl Clipboard for Fake {
    fn read(
        &self,
        want: &dyn Fn(&Source) -> Wanted,
        with: Fields,
    ) -> Result<Option<Copied>, Error> {
        self.state().reads += 1;
        self.state().asked = Some(with);
        Ok(self.assembled(want, with)?)
    }

    fn read_last(
        &self,
        want: &dyn Fn(&Source) -> Wanted,
        with: Fields,
    ) -> Result<Option<Copied>, Error> {
        self.note("read_last");
        self.read(want, with)
    }

    fn marked_by(&self, waits: bool) -> Result<Option<Vec<Source>>, Error> {
        self.state().mark_looks += 1;
        // As it was when it was asked, however long that takes.
        let is_refused = self.state().refused == Some("marked_by");
        let _slow = waits.then(|| self.hold_reads());
        if is_refused {
            return Err(Error::Busy);
        }
        let private = self.state().private.clone();
        let is_empty = private.is_empty() && self.state().copied.is_none();
        let is_known = !is_empty || self.holds_own_copy();
        Ok(is_known.then(|| private.into_iter().map(of_private).collect()))
    }

    fn text(&self, most: usize) -> Result<Option<String>, Error> {
        self.try_to("text")?;
        let _slow = self.hold_reads();
        let state = self.state();
        let copied = state.copied.as_ref().map(|(capture, _)| &capture.formats);
        let mut formats = copied.unwrap_or(&state.written).iter();
        let text = formats.find(|format| format.name == "text/plain");
        let text = text.map(|format| String::from_utf8_lossy(&format.data).into_owned());
        if text.as_ref().is_some_and(|text| text.len() > most) {
            return Err(too_much_text());
        }
        Ok(text)
    }

    fn may_be_unfinished(&self) -> bool {
        self.state().unfinished
    }

    fn delivered(&self) -> Option<(i64, i64)> {
        let state = self.state();
        state.delivered.filter(|(_, after)| *after == state.number)
    }

    fn same_since(&self) -> i64 {
        self.state().same_since()
    }

    fn write(&self, formats: &[Format]) -> Result<(), Error> {
        self.state().write(formats)
    }

    fn write_private(&self, formats: &[Format]) -> Result<(), Error> {
        self.write(formats)?;
        self.state().is_marked = true;
        Ok(())
    }

    fn number(&self) -> i64 {
        self.state().number
    }

    fn clear(&self, number: i64) -> Result<bool, Error> {
        let is_same = number != 0 && number == self.state().number;
        if is_same {
            self.write(&[])?;
        }
        Ok(is_same)
    }

    fn write_over(&self, number: i64, formats: &[Format]) -> Result<bool, Error> {
        // Nobody can copy anything in between, as on Windows.
        let mut state = self.state();
        let same = state.same_since()..=state.number;
        let may = number != 0 && same.contains(&number) && state.private.is_empty();
        if may {
            state.write(formats)?;
        }
        Ok(may)
    }

    fn holds_own_copy(&self) -> bool {
        let state = self.state();
        state.own == Some(state.number)
    }

    fn target(&self) -> Option<Target> {
        self.state().target.clone()
    }

    fn app_of(&self, _target: &Target) -> Option<App> {
        self.state().app.clone()
    }

    fn bring_forward(&self, target: &Target) -> Result<(), Blocked> {
        let mut state = self.state();
        if let Some(why) = state.blocked {
            return Err(why);
        }
        state.front = Some(target.clone());
        Ok(())
    }

    fn paste_if_in_front(&self, target: &Target, keys: &[Keystroke]) -> Result<Pasted, Error> {
        self.note("paste");
        if let Some(why) = self.blocked(target) {
            return Ok(Pasted::OnlyCopied(why));
        }
        self.send(target, keys);
        Ok(Pasted::Sent)
    }

    fn type_text(
        &self,
        target: &Target,
        text: &str,
        delay: Duration,
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<Typed, Error> {
        self.note("type");
        let mut keyboard = Keyboard { fake: self, target };
        if let Some(why) = self.blocked(target) {
            return Err(Error::Blocked(why));
        }
        drive(text, delay, stop, &mut keyboard)
    }

    fn wait_for_modifiers_up(&self, _limit: Duration) -> bool {
        !self.state().keys_held
    }

    fn keep(&self) -> Result<Option<Whole>, Error> {
        self.try_to("keep")?;
        let state = self.state();
        let kept = Kept {
            copied: state.copied.clone(),
            written: state.written.clone(),
            is_marked: state.is_marked,
        };
        let is_free = state.private.is_empty();
        Ok(is_free.then(|| Whole(Box::new(kept))))
    }

    fn put_back(&self, kept: &Whole) -> Result<i64, Error> {
        let kept: &Kept = kept.as_kept();
        let copied = kept.copied.as_ref();
        self.write(copied.map_or(&kept.written, |(capture, _)| &capture.formats))?;
        let mut state = self.state();
        state.is_marked = copied.is_none() && kept.is_marked;
        Ok(state.number)
    }

    fn same(&self, number: i64) -> bool {
        number == 0 || number >= self.same_since() && number <= self.number()
    }

    fn take(
        &self,
        target: &Target,
        want: &dyn Fn(&Source) -> Wanted,
        with: Fields,
    ) -> Result<keep::Taken, Error> {
        self.try_to("take")?;
        let state = self.state();
        let number = state.number;
        let copied = state.copied.as_ref().map(|(_, sources)| sources);
        let source = copied.unwrap_or(&state.private).first().cloned();
        let is_empty = source.is_none() && state.written.is_empty();
        let helper = state.helper.clone();
        drop(state);
        let is_wanted = Cell::new(false);
        let ask = |source: &Source| {
            let wanted = want(source);
            is_wanted.set(!source.private && !matches!(wanted, Wanted::Nothing { .. }));
            wanted
        };
        let content = match self.assembled(&ask, with) {
            Ok(Some(copied)) => Content::Copied(Box::new(copied)),
            Ok(None) if is_wanted.get() || is_empty => Content::Nothing,
            Ok(None) => Content::Private,
            Err(NotSaved::TooLarge(_)) => Content::TooLarge,
            Err(NotSaved::Other(error)) => return Err(error),
        };
        // As `keep::Taken` says, it is spelled as in `app_of`.
        let app = source.and_then(|source| {
            if helper.is_some() && source.program == helper {
                return self.app_of(target);
            }
            let Source { program, path, .. } = source;
            Some(App { program, path })
        });
        let program = app.and_then(|app| {
            if cfg!(target_os = "macos") {
                app.path
            } else {
                app.program
            }
        });
        let now = self.number();
        if !self.same(number) {
            return Err(Error::Busy);
        }
        Ok(keep::Taken {
            content,
            program,
            number: now,
        })
    }

    fn copy_from(&self, target: &Target, keys: &[Keystroke]) -> Result<keystroke::Copied, Error> {
        self.note("copy");
        if let Some(why) = self.blocked(target) {
            return Ok(keystroke::Copied::NotSent(why));
        }
        self.send(target, keys);
        let selected = self.state().selected.clone();
        match selected {
            Some(((capture, sources), false)) => self.copy(capture, sources),
            Some(((capture, sources), true)) => self.copy_private(capture, sources),
            None => return Ok(keystroke::Copied::Nothing),
        }
        Ok(keystroke::Copied::Changed)
    }
}

struct Keyboard<'a> {
    fake: &'a Fake,
    target: &'a Target,
}

impl Keys for Keyboard<'_> {
    fn may_go_on(&mut self) -> bool {
        self.fake.blocked(self.target).is_none()
    }

    fn press(&mut self, piece: Piece) -> Result<(), Error> {
        self.fake.state().typed.push(match piece {
            Piece::Enter => '\n',
            Piece::Tab => '\t',
            Piece::Char(c) => c,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hoardling_core::Origin;
    use std::cell::RefCell;

    fn text() -> Format {
        Format {
            name: "text/plain".into(),
            data: b"hi".to_vec(),
        }
    }

    fn source(program: &str) -> Source {
        Source {
            program: Some(program.into()),
            path: None,
            front: App::default(),
            window_title: Seen::Text("Inbox".into()),
            page_address: Seen::Text("https://example.com/".into()),
            guessed: false,
            remote: false,
            private: false,
            stays_here: false,
        }
    }

    fn format(name: &str) -> Format {
        Format {
            name: name.into(),
            data: b"data".to_vec(),
        }
    }

    fn names(copied: &Copied) -> Vec<&str> {
        let formats = copied.capture.formats.iter();
        formats.map(|format| &*format.name).collect()
    }

    fn read(fake: &Fake) -> Result<Option<Copied>, Error> {
        fake.read(&|_| Wanted::All, Fields::default())
    }

    fn capture() -> Capture {
        Capture {
            formats: vec![text()],
            source_app: None,
            at: 1,
            origin: Origin::default(),
        }
    }

    #[test]
    fn only_the_copy_with_that_number_is_written_over() {
        let fake = Fake::default();
        assert!(!fake.write_over(fake.number(), &[text()]).unwrap());
        fake.copy(capture(), vec![source("Mail")]);
        let first = fake.number();
        fake.deliver();
        assert!(fake.write_over(first, &[text()]).unwrap());
        assert_eq!(fake.written(), [text()]);
        assert!(fake.holds_own_copy());
        assert!(!fake.write_over(first, &[]).unwrap());

        fake.copy(capture(), vec![source("Mail")]);
        fake.add_mark(vec![source("Mail")]);
        assert!(!fake.write_over(fake.number(), &[text()]).unwrap());
    }

    #[test]
    fn a_later_copy_is_neither_ours_nor_cleared() {
        let fake = Fake::default();
        assert!(!fake.holds_own_copy());
        fake.write(&[text()]).unwrap();
        assert!(fake.holds_own_copy());
        let ours = fake.number();

        fake.copy(capture(), vec![source("Mail")]);
        assert!(!fake.holds_own_copy());
        assert!(!fake.clear(ours).unwrap());
        assert!(read(&fake).unwrap().is_some());

        fake.copy(capture(), vec![source("Mail")]);
        let theirs = read(&fake).unwrap().unwrap().number;
        assert_eq!(theirs, fake.number());
        assert_ne!(theirs, ours);
        fake.copy(capture(), vec![source("Vault")]);
        assert!(!fake.clear(theirs).unwrap());
        assert!(fake.clear(fake.number()).unwrap());
        assert!(read(&fake).unwrap().is_none());
        assert_ne!(fake.number(), theirs);

        fake.write(&[text()]).unwrap();
        fake.set_clipboard_number(100);
        assert_eq!(fake.number(), 100);
        assert!(!fake.holds_own_copy());
        fake.write(&[]).unwrap();
        assert!(!fake.holds_own_copy());
    }

    #[test]
    fn of_a_private_copy_only_the_program_is_told() {
        let fake = Fake::default();
        fake.copy(capture(), vec![source("Vault")]);
        fake.mark_private(vec![source("Vault"), source("Mail")]);
        let heard = RefCell::new(Vec::new());
        let want = |source: &Source| {
            heard.borrow_mut().push(source.clone());
            Wanted::All
        };
        assert_eq!(fake.read(&want, Fields::default()).unwrap(), None);
        let expected = ["Vault", "Mail"].map(|program| Source {
            window_title: Seen::Missing,
            page_address: Seen::Missing,
            private: true,
            ..source(program)
        });
        assert!(heard.into_inner() == expected);
    }

    #[test]
    fn a_copy_without_a_source_is_a_fault() {
        let fake = Fake::default();
        fake.copy(capture(), Vec::new());
        assert!(matches!(read(&fake), Err(Error::Os(_))));
    }

    #[test]
    fn every_source_is_asked_about_and_only_what_is_needed_is_told() {
        let fake = Fake::default();
        let mut both = capture();
        both.formats.push(format("image/png"));
        fake.copy(both, vec![source("Mail"), source("Vault")]);

        let asked = RefCell::new(Vec::new());
        let text_only = |source: &Source| {
            asked.borrow_mut().push(source.clone());
            Wanted::Chosen {
                only: vec!["text/*".into()],
                without: Vec::new(),
                judge: false,
            }
        };
        let with = Fields {
            address: true,
            ..Fields::default()
        };
        let copied = fake.read(&text_only, with).unwrap().unwrap();
        assert_eq!(copied.capture.formats, [text()]);
        assert_eq!(copied.capture.at, 1);
        assert_eq!(copied.capture.source_app.as_deref(), Some("Mail"));
        let asked = asked.into_inner();
        assert_eq!(asked.len(), 2);
        for source in &asked {
            assert_eq!(source.window_title, Seen::Missing);
            assert_eq!(source.page_address, Seen::Missing);
        }
        for source in copied.sources() {
            assert_eq!(source.window_title, Seen::Missing);
            assert!(matches!(source.page_address, Seen::Text(_)));
        }

        let but_vault = |source: &Source| match source.program.as_deref() {
            Some("Vault") => Wanted::Nothing {
                rule: "Vault".into(),
            },
            _ => Wanted::All,
        };
        let read = fake.read(&but_vault, Fields::default());
        assert_eq!(read.unwrap(), None);
    }

    #[test]
    fn what_is_over_the_limit_is_left_out_and_named() {
        let fake = Fake::default();
        let mut copy = capture();
        let names = ["image/png", "win:Other", "win:Small"];
        copy.formats.extend(names.map(format));
        copy.formats[1].data = vec![0; 20];
        fake.copy(copy, vec![source("Mail")]);
        let left_out = |max_bytes| {
            let with = Fields {
                max_bytes,
                ..Fields::default()
            };
            let copied = fake.read(&|_| Wanted::All, with);
            copied.unwrap().unwrap().too_large
        };
        let too_large = |format: &str, bytes| TooLarge {
            format: format.into(),
            bytes: Some(bytes),
        };
        assert_eq!(left_out(30), []);
        assert_eq!(left_out(29), [too_large("win:Small", 4)]);
        assert_eq!(left_out(10), [too_large("image/png", 20)]);
    }

    #[test]
    fn only_what_all_the_sources_want_is_read() {
        let fake = Fake::default();
        let mut copy = capture();
        copy.formats
            .extend(["text/html", "image/png", "win:Other"].map(format));
        fake.copy(copy, vec![source("Mail"), source("Vault")]);
        let want = |judge| {
            move |source: &Source| match source.program.as_deref() {
                Some("Vault") => Wanted::Chosen {
                    only: vec!["text/plain".into(), "image/*".into()],
                    without: Vec::new(),
                    judge,
                },
                _ => Wanted::Chosen {
                    only: Vec::new(),
                    without: vec!["image/png".into()],
                    judge,
                },
            }
        };
        let copied = fake.read(&want(false), Fields::default());
        assert_eq!(names(&copied.unwrap().unwrap()), ["text/plain"]);
        // The patterns see all the texts, and the app drops what it may not keep.
        let with = Fields {
            judged: true,
            ..Fields::default()
        };
        let copied = fake.read(&want(true), with);
        let texts = ["text/plain", "text/html"];
        assert_eq!(names(&copied.unwrap().unwrap()), texts);
    }

    #[test]
    fn own_write_is_not_read_back() {
        let fake = Fake::default();
        let text = text();
        fake.copy(capture(), vec![source("Mail")]);
        assert!(read(&fake).unwrap().is_some());
        fake.write(std::slice::from_ref(&text)).unwrap();
        assert!(read(&fake).unwrap().is_none());
        assert_eq!(fake.text(100).unwrap().unwrap().as_bytes(), text.data);
        assert_eq!(fake.written(), vec![text]);
        assert!(fake.text(0).is_err());
    }

    fn take(fake: &Fake) -> keep::Taken {
        let target = Target::made_up(1);
        fake.take(&target, &|_| Wanted::All, Fields::default())
            .unwrap()
    }

    #[test]
    fn what_was_kept_comes_back_as_our_own() {
        let fake = Fake::default();
        fake.copy(capture(), vec![source("Mail")]);
        let theirs = fake.number();
        let kept = fake.keep().unwrap().unwrap();
        fake.copy(capture(), vec![source("Vault")]);
        assert!(!fake.same(theirs));

        fake.keep_busy(1);
        assert!(matches!(fake.put_back(&kept), Err(Error::Busy)));
        let number = fake.put_back(&kept).unwrap();
        assert!(fake.same(number) && fake.holds_own_copy());
        assert_eq!(fake.written(), [text()]);
        assert!(!fake.is_marked());

        // Our own marks come back too, and what somebody else has marked is not kept.
        fake.write_private(&[text()]).unwrap();
        let kept = fake.keep().unwrap().unwrap();
        fake.copy_private(capture(), vec![source("Vault")]);
        assert!(fake.keep().unwrap().is_none());
        fake.put_back(&kept).unwrap();
        assert!(fake.is_marked());
    }

    #[test]
    fn a_number_from_before_a_delivery_is_about_the_same_copy() {
        let fake = Fake::default();
        fake.set_clipboard_number(7);
        fake.copy(capture(), vec![source("Mail")]);
        let first = fake.number();
        fake.deliver();
        assert!(fake.same(first) && fake.same(fake.number()) && fake.same(0));
        assert!(!fake.same(first - 1) && !fake.same(fake.number() + 1));
    }

    #[test]
    fn a_copy_that_is_taken_says_what_it_is() {
        let fake = Fake::default();
        assert!(matches!(take(&fake).content, Content::Nothing));

        let mut mail = source("Mail");
        mail.path = Some("Mail".into());
        fake.copy(capture(), vec![mail.clone()]);
        let taken = take(&fake);
        assert!(
            matches!(taken.content, Content::Copied(copied) if names(&copied) == ["text/plain"])
        );
        assert_eq!(taken.program.as_deref(), Some("Mail"));

        let refuse = |_: &Source| Wanted::Nothing {
            rule: "Mail".into(),
        };
        let target = Target::made_up(1);
        let taken = fake.take(&target, &refuse, Fields::default()).unwrap();
        assert!(matches!(taken.content, Content::Private));
        fake.copy_private(capture(), vec![mail]);
        let taken = take(&fake);
        assert!(matches!(taken.content, Content::Private));
        assert_eq!(taken.program.as_deref(), Some("Mail"));
        fake.write(&[text()]).unwrap();
        assert!(matches!(take(&fake).content, Content::Private));
    }

    #[test]
    fn an_app_copies_what_is_selected_in_it() {
        let fake = Fake::default();
        let keys = [Keystroke::parse("Ctrl+C").unwrap()];
        let [front, other] = [1, 2].map(Target::made_up);
        let copy_from = |target| fake.copy_from(target, &keys).unwrap();
        assert_eq!(copy_from(&front), keystroke::Copied::Nothing);
        fake.select(capture(), vec![source("Mail")]);
        assert_eq!(copy_from(&front), keystroke::Copied::Changed);
        assert!(read(&fake).unwrap().is_some());
        fake.select_private(capture(), vec![source("Mail")]);
        assert_eq!(copy_from(&front), keystroke::Copied::Changed);
        assert!(read(&fake).unwrap().is_none());

        let sent = fake.sent().len();
        let away = keystroke::Copied::NotSent(Blocked::NotInFront);
        assert_eq!(copy_from(&other), away);
        assert_eq!(fake.sent().len(), sent);
    }
}
