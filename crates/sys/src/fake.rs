//! In-memory platform for tests and for working on the interface under Linux.

use crate::{Blocked, Error, Pasted, Platform};
use hoardling_core::{Capture, Format};
use std::cell::{Cell, RefCell};

#[derive(Default)]
pub struct Fake {
    copied: RefCell<Option<Capture>>,
    written: RefCell<Vec<Format>>,
    has_target: Cell<bool>,
}

impl Fake {
    /// Stands in for the user copying something in another app.
    pub fn copy(&self, capture: Capture) {
        *self.copied.borrow_mut() = Some(capture);
    }

    pub fn written(&self) -> Vec<Format> {
        self.written.borrow().clone()
    }
}

impl Platform for Fake {
    fn read_clipboard(&self) -> Result<Option<Capture>, Error> {
        Ok(self.copied.borrow().clone())
    }

    fn write_clipboard(&self, formats: &[Format]) -> Result<(), Error> {
        *self.written.borrow_mut() = formats.to_vec();
        *self.copied.borrow_mut() = None;
        Ok(())
    }

    fn remember_target(&self) {
        self.has_target.set(true);
    }

    fn paste(&self) -> Result<Pasted, Error> {
        if self.has_target.get() {
            Ok(Pasted::Sent)
        } else {
            Ok(Pasted::OnlyCopied(Blocked::NoTarget))
        }
    }

    fn set_hotkey(&self, _id: u32, _keys: &str) -> Result<(), Error> {
        Ok(())
    }

    fn set_autostart(&self, _on: bool) -> Result<(), Error> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hoardling_core::Origin;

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
            origin: Origin::default(),
        });
        assert!(fake.read_clipboard().unwrap().is_some());
        fake.write_clipboard(std::slice::from_ref(&text)).unwrap();
        assert!(fake.read_clipboard().unwrap().is_none());
        assert_eq!(fake.written(), vec![text]);
    }
}
