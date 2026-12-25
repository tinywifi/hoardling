//! In-memory platform for tests and for working on the interface under Linux.

use crate::clipboard::{Taken, assemble, reads_for_all};
use crate::{Blocked, Copied, Error, Fields, Pasted, Platform, TooLarge};
use hoardling_core::{Capture, Format, Seen, Source, Wanted};
use std::cell::{Cell, RefCell};
use std::mem;

#[derive(Default)]
pub struct Fake {
    /// With the apps that can have made the copy.
    copied: RefCell<Option<(Capture, Vec<Source>)>>,
    written: RefCell<Vec<Format>>,
    has_target: Cell<bool>,
    number: Cell<i64>,
    /// The number after our own last write.
    own: Cell<Option<i64>>,
}

impl Fake {
    /// Stands in for the user copying something in one of these apps, the likeliest
    /// first. Without any, the read fails: that nobody has said where a copy came
    /// from must not pass for a source that the system does not know.
    pub fn copy(&self, capture: Capture, sources: Vec<Source>) {
        *self.copied.borrow_mut() = Some((capture, sources));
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
    fn read_clipboard(
        &self,
        want: &dyn Fn(&Source) -> Wanted,
        with: Fields,
    ) -> Result<Option<Copied>, Error> {
        let Some((capture, mut sources)) = self.copied.borrow().clone() else {
            return Ok(None);
        };
        if sources.is_empty() {
            return Err(Error::Os("nobody said where this copy came from".into()));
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
            number: self.number.get(),
        };
        let source = sources.remove(0);
        let mut copied = assemble(taken, with, source, sources)?;
        if let Some(copied) = &mut copied {
            copied.capture.at = capture.at;
        }
        Ok(copied)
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
    use hoardling_core::{App, Origin};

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
        fake.read_clipboard(&|_| Wanted::All, Fields::default())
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
    fn a_later_copy_is_neither_ours_nor_cleared() {
        let fake = Fake::default();
        assert!(!fake.holds_own_copy());
        fake.write_clipboard(&[text()]).unwrap();
        assert!(fake.holds_own_copy());
        let ours = fake.clipboard_number();

        fake.copy(capture(), vec![source("Mail")]);
        assert!(!fake.holds_own_copy());
        assert!(!fake.clear_clipboard(ours).unwrap());
        assert!(read(&fake).unwrap().is_some());

        fake.copy(capture(), vec![source("Mail")]);
        let theirs = read(&fake).unwrap().unwrap().number;
        assert_eq!(theirs, fake.clipboard_number());
        assert_ne!(theirs, ours);
        fake.copy(capture(), vec![source("Vault")]);
        assert!(!fake.clear_clipboard(theirs).unwrap());
        assert!(fake.clear_clipboard(fake.clipboard_number()).unwrap());
        assert!(read(&fake).unwrap().is_none());
        assert_ne!(fake.clipboard_number(), theirs);

        fake.write_clipboard(&[text()]).unwrap();
        fake.set_clipboard_number(100);
        assert_eq!(fake.clipboard_number(), 100);
        assert!(!fake.holds_own_copy());
        fake.write_clipboard(&[]).unwrap();
        assert!(!fake.holds_own_copy());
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
        let copied = fake.read_clipboard(&text_only, with).unwrap().unwrap();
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
        let read = fake.read_clipboard(&but_vault, Fields::default());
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
            let copied = fake.read_clipboard(&|_| Wanted::All, with);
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
        let copied = fake.read_clipboard(&want(false), Fields::default());
        assert_eq!(names(&copied.unwrap().unwrap()), ["text/plain"]);
        // The patterns see all the texts, and the app drops what it may not keep.
        let with = Fields {
            judged: true,
            ..Fields::default()
        };
        let copied = fake.read_clipboard(&want(true), with);
        let texts = ["text/plain", "text/html"];
        assert_eq!(names(&copied.unwrap().unwrap()), texts);
    }

    #[test]
    fn own_write_is_not_read_back() {
        let fake = Fake::default();
        let text = text();
        fake.copy(capture(), vec![source("Mail")]);
        assert!(read(&fake).unwrap().is_some());
        fake.write_clipboard(std::slice::from_ref(&text)).unwrap();
        assert!(read(&fake).unwrap().is_none());
        assert_eq!(fake.written(), vec![text]);
    }
}
