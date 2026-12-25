//! In-memory platform for tests and for working on the interface under Linux.

#[cfg(any(windows, target_os = "macos"))]
use crate::Target;
use crate::{Blocked, Clipboard, Error, Event, Pasted, Platform};
use hoardling_core::{Capture, Format};
use std::sync::{Arc, Mutex, MutexGuard};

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

/// Clones share one clipboard.
#[derive(Clone)]
pub struct Fake {
    state: Arc<Mutex<State>>,
    reading: Arc<Mutex<()>>,
}

impl Default for Fake {
    fn default() -> Self {
        let state = State {
            front: Some(1),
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
    copied: Option<Capture>,
    written: Vec<Format>,
    front: Option<u32>,
    target: Option<Target>,
    reads: u32,
    blocked: Option<Blocked>,
    busy: u32,
    refused: Option<&'static str>,
    calls: Vec<&'static str>,
}

/// Nothing ever happens on this one, but the window can be tried.
pub fn start(_on_event: impl Fn(Event) + 'static) -> Result<Box<dyn Platform>, Error> {
    Ok(Box::new(Fake::default()))
}

impl Fake {
    /// Stands in for the user copying something in another app.
    pub fn copy(&self, capture: Capture) {
        self.state().copied = Some(capture);
    }

    pub fn written(&self) -> Vec<Format> {
        self.state().written.clone()
    }

    /// Puts this app in front, or none, as when only the desktop is there.
    pub fn put_in_front(&self, app: Option<u32>) {
        self.state().front = app;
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

    /// Makes every paste end like this.
    pub fn block(&self, why: Blocked) {
        self.state().blocked = Some(why);
    }

    /// Makes that many writes find the clipboard in use.
    pub fn keep_busy(&self, writes: u32) {
        self.state().busy = writes;
    }

    /// Makes every call with this name fail.
    pub fn refuse(&self, call: &'static str) {
        self.state().refused = Some(call);
    }

    /// The calls so far that change something outside, in order.
    pub fn calls(&self) -> Vec<&'static str> {
        self.state().calls.clone()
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
}

impl Platform for Fake {
    fn clipboard(&self) -> Box<dyn Clipboard> {
        Box::new(self.clone())
    }

    fn remember_target(&self) {
        let mut state = self.state();
        state.target = state.front.map(Target::made_up);
        state.calls.push("remember_target");
    }

    fn target(&self) -> Option<Target> {
        self.state().target.clone()
    }

    fn give_way(&self) {
        self.note("give_way");
    }

    fn come_forward(&self) {
        self.note("come_forward");
    }

    fn ask_to_paste(&self) {
        self.note("ask_to_paste");
    }

    fn take_win_v(&self) -> Result<bool, Error> {
        self.try_to("take_win_v")?;
        Ok(true)
    }

    fn set_hotkey(&self, _id: u32, _keys: &str) -> Result<(), Error> {
        self.try_to("set_hotkey")
    }

    fn set_paused(&self, on: bool) -> Result<(), Error> {
        self.try_to(if on { "pause" } else { "resume" })
    }

    fn set_autostart(&self, on: bool) -> Result<(), Error> {
        self.try_to(if on {
            "start at login"
        } else {
            "stay out of login"
        })
    }
}

impl Clipboard for Fake {
    fn read(&self) -> Result<Option<Capture>, Error> {
        self.state().reads += 1;
        let _slow = self.hold_reads();
        Ok(self.state().copied.clone())
    }

    fn write(&self, formats: &[Format]) -> Result<(), Error> {
        self.note("write");
        let mut state = self.state();
        if state.busy > 0 {
            state.busy -= 1;
            return Err(Error::Busy);
        }
        state.written = formats.to_vec();
        state.copied = None;
        Ok(())
    }

    fn target(&self) -> Option<Target> {
        self.state().target.clone()
    }

    fn paste(&self, _target: &Target) -> Result<Pasted, Error> {
        self.note("paste");
        let blocked = self.state().blocked;
        Ok(blocked.map_or(Pasted::Sent, Pasted::OnlyCopied))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_write_is_not_read_back() {
        let fake = Fake::default();
        let text = Format {
            name: "text/plain".into(),
            data: b"hi".to_vec(),
        };
        fake.copy(Capture {
            formats: vec![text.clone()],
            source_app: None,
            at: 1,
        });
        let clipboard = fake.clipboard();
        assert!(clipboard.read().unwrap().is_some());
        clipboard.write(std::slice::from_ref(&text)).unwrap();
        assert!(clipboard.read().unwrap().is_none());
        assert_eq!(fake.written(), vec![text]);
    }
}
