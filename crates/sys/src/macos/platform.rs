use super::paste::{self, Target};
use super::window::raise;
use super::{autostart, choose, clipboard, drag, keep, place, reopen};
use crate::drag::{Ended, Load, OnOver};
use crate::keep::{Taken, Whole};
use crate::keystroke::{self, Keystroke};
use crate::place::{Monitor, Native, Point, Rect};
use crate::shell::Shell;
use crate::type_text::{Typed, type_text};
use crate::{Blocked, Chosen, Clipboard, Copied, Error, Event, Fields, Pasted, Platform};
use hoardling_core::{App, Format, Source, Wanted};
use raw_window_handle::WindowHandle;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

struct Mac {
    shell: Shell,
    on_event: Rc<dyn Fn(Event)>,
    listener: RefCell<Option<clipboard::Listener>>,
    _reopen: reopen::Watch,
}

/// Call on the main thread once its event loop is running. `on_event` runs in the middle of
/// system calls, so it should only post the event.
pub fn start(on_event: impl Fn(Event) + 'static) -> Result<Box<dyn Platform>, Error> {
    let on_event: Rc<dyn Fn(Event)> = Rc::new(on_event);
    let shell = Shell::new(on_event.clone())?;
    let listener = listen(&on_event)?;
    Ok(Box::new(Mac {
        shell,
        listener: RefCell::new(Some(listener)),
        _reopen: reopen::watch(on_event.clone()),
        on_event,
    }))
}

fn listen(on_event: &Rc<dyn Fn(Event)>) -> Result<clipboard::Listener, Error> {
    let on_event = on_event.clone();
    clipboard::Listener::new(Box::new(move || on_event(Event::ClipboardChanged)))
}

impl Platform for Mac {
    fn clipboard(&self) -> Box<dyn Clipboard> {
        Box::new(System)
    }

    fn remember_target(&self) {
        paste::remember_target();
    }

    fn target(&self) -> Option<Target> {
        paste::target()
    }

    fn give_way(&self, stays_open: bool) {
        paste::give_way(stays_open);
    }

    fn monitors(&self) -> Vec<Monitor<Native>> {
        place::monitors()
    }

    fn pointer(&self) -> Option<Point<Native>> {
        place::pointer()
    }

    fn caret(&self, monitors: &[Monitor<Native>]) -> Option<Rect<Native>> {
        place::caret(monitors)
    }

    fn come_forward(&self, window: Option<WindowHandle<'_>>, on_top: bool) -> Result<(), Error> {
        window.map_or(Ok(()), |window| raise(window, on_top, true))
    }

    fn stay_on_top(&self, window: Option<WindowHandle<'_>>, on: bool) -> Result<(), Error> {
        window.map_or(Ok(()), |window| raise(window, on, false))
    }

    fn ask_to_paste(&self) {
        paste::request_permission();
    }

    fn may_use_apps(&self) -> Option<bool> {
        Some(paste::Desktop::trusted(&paste::System))
    }

    // Registered as it is, the key would be Cmd+V, and nobody could paste any more.
    fn take_win_v(&self) -> Result<bool, Error> {
        Err(Error::Os("only Windows has it".into()))
    }

    fn give_back_win_v(&self) -> Result<(), Error> {
        Err(Error::Os("only Windows has it".into()))
    }

    fn set_hotkey(&self, id: u32, keys: &str) -> Result<(), Error> {
        self.shell.set_hotkey(id, keys)
    }

    fn clear_hotkey(&self, id: u32) -> Result<(), Error> {
        self.shell.clear_hotkey(id)
    }

    fn register_again(&self) -> Vec<(u32, Error)> {
        self.shell.register_again()
    }

    // A listener that stays could tell of a change during the pause after its end: it looks
    // for changes a few times a second.
    // A new one knows only what comes after it.
    fn set_paused(&self, on: bool) -> Result<(), Error> {
        let listener = if on {
            None
        } else {
            Some(listen(&self.on_event)?)
        };
        self.listener.replace(listener);
        // The menu shows it in any case. The icon can stay behind while there is no taskbar.
        let _ = self.shell.set_paused(on);
        Ok(())
    }

    fn set_skipping(&self, text: Option<&str>) -> Result<(), Error> {
        self.shell.set_skipping(text)
    }

    fn set_tray_words(&self, words: [&str; 3]) {
        self.shell.set_words(words);
    }

    fn set_tray_lock(&self, words: Option<&str>) -> Result<(), Error> {
        self.shell.set_lock(words)
    }

    fn set_autostart(&self, on: bool) -> Result<(), Error> {
        autostart::set(on)
    }

    fn set_tray_visible(&self, on: bool) -> Result<(), Error> {
        self.shell.set_tray_visible(on)
    }

    fn choose_file(&self, new_name: Option<&str>, then: Chosen) -> Result<(), Error> {
        choose::file(new_name, then)
    }

    fn choose_folder(&self, then: Chosen) -> Result<(), Error> {
        choose::folder(then)
    }

    fn drag(
        &self,
        window: Option<WindowHandle<'_>>,
        load: Load,
        then: Box<dyn FnOnce(Ended)>,
    ) -> Result<(), Error> {
        let window = window.ok_or_else(|| Error::Os("there is no window".into()))?;
        drag::drag(window, load, then)
    }

    fn take_drops(&self, window: Option<WindowHandle<'_>>, on: OnOver) -> Result<(), Error> {
        window.map_or(Ok(()), |window| drag::take_drops(window, on))
    }

    fn release_memory(&self) {}
}

struct System;

impl Clipboard for System {
    fn read(
        &self,
        want: &dyn Fn(&Source) -> Wanted,
        with: Fields,
    ) -> Result<Option<Copied>, Error> {
        clipboard::read(want, with)
    }

    fn read_last(
        &self,
        want: &dyn Fn(&Source) -> Wanted,
        with: Fields,
    ) -> Result<Option<Copied>, Error> {
        clipboard::read_last(want, with)
    }

    fn marked_by(&self, _waits: bool) -> Result<Option<Vec<Source>>, Error> {
        Ok(clipboard::marked_by())
    }

    fn text(&self, most: usize) -> Result<Option<String>, Error> {
        clipboard::text(most)
    }

    fn write(&self, formats: &[Format]) -> Result<(), Error> {
        clipboard::write(formats)
    }

    fn write_private(&self, formats: &[Format]) -> Result<(), Error> {
        keep::write_private(formats).map(drop)
    }

    fn number(&self) -> i64 {
        clipboard::change_number()
    }

    fn clear(&self, number: i64) -> Result<bool, Error> {
        clipboard::clear_if_unchanged(number)
    }

    fn write_over(&self, number: i64, formats: &[Format]) -> Result<bool, Error> {
        clipboard::write_over(number, formats)
    }

    fn holds_own_copy(&self) -> bool {
        clipboard::holds_own_copy()
    }

    fn target(&self) -> Option<Target> {
        paste::target()
    }

    fn app_of(&self, target: &Target) -> Option<App> {
        paste::app_of(target)
    }

    fn bring_forward(&self, target: &Target) -> Result<(), Blocked> {
        paste::bring_forward(target)
    }

    fn paste_if_in_front(&self, target: &Target, keys: &[Keystroke]) -> Result<Pasted, Error> {
        paste::paste_if_in_front(target, keys)
    }

    fn type_text(
        &self,
        target: &Target,
        text: &str,
        delay: Duration,
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<Typed, Error> {
        type_text(target, text, delay, stop)
    }

    fn wait_for_modifiers_up(&self, limit: Duration) -> bool {
        paste::wait_for_modifiers_up(limit)
    }

    fn keep(&self) -> Result<Option<Whole>, Error> {
        Ok(keep::keep()?.map(|kept| Whole(Box::new(kept))))
    }

    fn put_back(&self, kept: &Whole) -> Result<i64, Error> {
        keep::put_back(kept.as_kept())
    }

    fn same(&self, number: i64) -> bool {
        keep::same(number)
    }

    // It names the app in front anyway, whichever process of it has copied.
    fn take(
        &self,
        _: &Target,
        want: &dyn Fn(&Source) -> Wanted,
        with: Fields,
    ) -> Result<Taken, Error> {
        keep::take(want, with)
    }

    fn copy_from(&self, target: &Target, keys: &[Keystroke]) -> Result<keystroke::Copied, Error> {
        keep::copy_from(target, keys)
    }
}
