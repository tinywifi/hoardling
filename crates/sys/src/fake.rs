//! In-memory platform for tests and for working on the interface under Linux.

use crate::{Blocked, Clipboard, Error, Event, Pasted, Platform};
use hoardling_core::{Capture, Format};
use std::sync::{Arc, Mutex, MutexGuard};

/// Clones share one clipboard.
#[derive(Clone, Default)]
pub struct Fake(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    copied: Option<Capture>,
    written: Vec<Format>,
    has_target: bool,
    blocked: Option<Blocked>,
    busy: u32,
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

    /// Makes every paste end like this.
    pub fn block(&self, why: Blocked) {
        self.state().blocked = Some(why);
    }

    /// Makes that many writes find the clipboard in use.
    pub fn keep_busy(&self, writes: u32) {
        self.state().busy = writes;
    }

    /// The calls so far that change something outside, in order.
    pub fn calls(&self) -> Vec<&'static str> {
        self.state().calls.clone()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn note(&self, call: &'static str) {
        self.state().calls.push(call);
    }
}

impl Platform for Fake {
    fn clipboard(&self) -> Box<dyn Clipboard> {
        Box::new(self.clone())
    }

    fn remember_target(&self) {
        self.state().has_target = true;
        self.note("remember_target");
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
        self.note("take_win_v");
        Ok(true)
    }

    fn set_hotkey(&self, _id: u32, _keys: &str) -> Result<(), Error> {
        self.note("set_hotkey");
        Ok(())
    }

    fn set_paused(&self, on: bool) {
        self.note(if on { "pause" } else { "resume" });
    }

    fn set_autostart(&self, _on: bool) -> Result<(), Error> {
        Ok(())
    }
}

impl Clipboard for Fake {
    fn read(&self) -> Result<Option<Capture>, Error> {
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

    fn paste(&self) -> Result<Pasted, Error> {
        self.note("paste");
        let state = self.state();
        Ok(match state.blocked {
            Some(why) => Pasted::OnlyCopied(why),
            None if state.has_target => Pasted::Sent,
            None => Pasted::OnlyCopied(Blocked::NoTarget),
        })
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
