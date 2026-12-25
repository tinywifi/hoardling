use super::paste::{self, Target};
use super::{autostart, clipboard};
use crate::keystroke::Keystroke;
use crate::shell::Shell;
use crate::{Clipboard, Error, Event, Pasted, Platform};
use hoardling_core::{Capture, Format};
use objc2::MainThreadMarker;
use objc2_app_kit::NSApplication;
use std::rc::Rc;

struct Mac {
    shell: Shell,
    _listener: clipboard::Listener,
}

/// Call on the main thread once its event loop is running. `on_event` runs in the middle of
/// system calls, so it should only post the event.
pub fn start(on_event: impl Fn(Event) + 'static) -> Result<Box<dyn Platform>, Error> {
    let on_event: Rc<dyn Fn(Event)> = Rc::new(on_event);
    let changed = on_event.clone();
    let shell = Shell::new(on_event)?;
    let listener = clipboard::Listener::new(Box::new(move || changed(Event::ClipboardChanged)))?;
    Ok(Box::new(Mac {
        shell,
        _listener: listener,
    }))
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

    fn give_way(&self) {
        paste::give_way();
    }

    fn come_forward(&self) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(mtm);
        // `give_way` hides the whole app, and the windows of a hidden app stay off the screen.
        app.unhide(None);
        // The newer `activate` only asks, and the app in front may keep its place.
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }

    fn ask_to_paste(&self) {
        paste::request_permission();
    }

    // Registered as it is, the key would be Cmd+V, and nobody could paste any more.
    fn take_win_v(&self) -> Result<bool, Error> {
        Err(Error::Os("only Windows has it".into()))
    }

    fn set_hotkey(&self, id: u32, keys: &str) -> Result<(), Error> {
        self.shell.set_hotkey(id, keys)
    }

    fn set_paused(&self, on: bool) {
        // The menu shows it in any case. The icon can stay behind while there is no taskbar.
        let _ = self.shell.set_paused(on);
    }

    fn set_autostart(&self, on: bool) -> Result<(), Error> {
        autostart::set(on)
    }
}

struct System;

impl Clipboard for System {
    fn read(&self) -> Result<Option<Capture>, Error> {
        clipboard::read()
    }

    fn write(&self, formats: &[Format]) -> Result<(), Error> {
        clipboard::write(formats)
    }

    fn target(&self) -> Option<Target> {
        paste::target()
    }

    fn paste(&self, target: &Target) -> Result<Pasted, Error> {
        match paste::bring_forward(target) {
            Ok(()) => paste::paste_if_in_front(target, &[Keystroke::PASTE]),
            Err(why) => Ok(Pasted::OnlyCopied(why)),
        }
    }
}
