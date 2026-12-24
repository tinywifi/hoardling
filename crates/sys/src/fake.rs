//! In-memory platform for tests and for working on the interface under Linux.

use crate::{Blocked, Error, Pasted, Platform};
use hoardling_core::{Capture, Format};
use std::cell::{Cell, RefCell};

#[derive(Default)]
pub struct Fake {
    copied: RefCell<Option<Capture>>,
    written: RefCell<Vec<Format>>,
    has_target: Cell<bool>,
    number: Cell<i64>,
    /// The number after our own last write.
    own: Cell<Option<i64>>,
}

impl Fake {
    /// Stands in for the user copying something in another app.
    pub fn copy(&self, capture: Capture) {
        *self.copied.borrow_mut() = Some(capture);
        self.count_change();
    }

    /// Stands in for changes that nobody has told us about.
    pub fn set_clipboard_number(&self, number: i64) {
        self.number.set(number);
    }

    fn count_change(&self) {
        self.number.set(self.number.get() + 1);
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
        self.count_change();
        let own = (!formats.is_empty()).then(|| self.number.get());
        self.own.set(own);
        Ok(())
    }

    fn clipboard_number(&self) -> i64 {
        self.number.get()
    }

    fn clear_clipboard(&self, number: i64) -> Result<bool, Error> {
        let is_same = number != 0 && number == self.number.get();
        if is_same {
            self.write_clipboard(&[])?;
        }
        Ok(is_same)
    }

    fn holds_own_copy(&self) -> bool {
        self.own.get() == Some(self.number.get())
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

    fn text() -> Format {
        Format {
            name: "text/plain".into(),
            data: b"hi".to_vec(),
        }
    }

    fn capture() -> Capture {
        Capture {
            formats: vec![text()],
            source_app: None,
            at: 1,
        }
    }

    #[test]
    fn a_later_copy_is_neither_ours_nor_cleared() {
        let fake = Fake::default();
        assert!(!fake.holds_own_copy());
        fake.write_clipboard(&[text()]).unwrap();
        assert!(fake.holds_own_copy());
        let ours = fake.clipboard_number();

        fake.copy(capture());
        assert!(!fake.holds_own_copy());
        assert!(!fake.clear_clipboard(ours).unwrap());
        assert!(fake.read_clipboard().unwrap().is_some());

        let theirs = fake.clipboard_number();
        assert_ne!(theirs, ours);
        assert!(fake.clear_clipboard(theirs).unwrap());
        assert!(fake.read_clipboard().unwrap().is_none());
        assert_ne!(fake.clipboard_number(), theirs);

        fake.write_clipboard(&[text()]).unwrap();
        fake.set_clipboard_number(100);
        assert_eq!(fake.clipboard_number(), 100);
        assert!(!fake.holds_own_copy());
        fake.write_clipboard(&[]).unwrap();
        assert!(!fake.holds_own_copy());
    }

    #[test]
    fn own_write_is_not_read_back() {
        let fake = Fake::default();
        let text = text();
        fake.copy(capture());
        assert!(fake.read_clipboard().unwrap().is_some());
        fake.write_clipboard(std::slice::from_ref(&text)).unwrap();
        assert!(fake.read_clipboard().unwrap().is_none());
        assert_eq!(fake.written(), vec![text]);
    }
}
