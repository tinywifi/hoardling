// What reading the clipboard has in common on both systems. They are the only
// callers of most of it, and neither exists elsewhere.
#![cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]

use std::fmt;
use std::iter;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hoardling_core::{Capture, Format, Source};

use crate::Error;

const OTHER_TEXTS: [&str; 3] = ["text/html", "text/rtf", "text/uri-list"];

/// What Excel for the web puts on the clipboard until it has the cells.
// shortcut: only the English text is known, and in other languages it is saved like
// any other copy. Add those once somebody has seen them.
const FETCHING: &str = "Retrieving data. Wait a few seconds and try to cut or copy again";
const FETCH_TRIES: u32 = 5;
const WAIT_STEP: Duration = Duration::from_millis(50);

/// What else to find out about a copy. Leave out what no rule needs and what is
/// not recorded, since these can hold private text and cost time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Fields {
    pub title: bool,
    /// On Windows it stands in the HTML format, which is asked for then even if
    /// a formats rule leaves it out. It is not part of the capture in that case.
    pub address: bool,
}

/// A copy and where it came from.
#[derive(Clone, PartialEq, Eq)]
pub struct Copied {
    /// Everything that `Wanted::reads` named. Drop what `Wanted::keeps` does not
    /// want once the rules have judged it.
    pub capture: Capture,
    /// An empty one means that the system could not tell, and never that nobody
    /// has asked it.
    pub source: Source,
    /// macOS tells of a copy only a moment later. If other apps were in front in
    /// that time, these are the sources it would have as a copy of theirs.
    pub others: Vec<Source>,
}

impl Copied {
    /// Save the copy only if the rules allow it for each of them.
    pub fn sources(&self) -> impl Iterator<Item = &Source> {
        iter::once(&self.source).chain(&self.others)
    }
}

/// Without anything out of the clip.
impl fmt::Debug for Copied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Copied")
            .field("formats", &self.capture.formats.len())
            .field("source", &self.source)
            .field("others", &self.others.len())
            .finish()
    }
}

/// Puts together what was read. `reads` are the names of the formats that were
/// asked for.
pub(crate) fn assemble(
    formats: Vec<Format>,
    reads: &[String],
    source: Source,
    others: Vec<Source>,
) -> Result<Option<Copied>, Error> {
    if lacks_text(&formats, reads) {
        return Err(Error::Os(
            "the text of the last copy could not be read, so it was not saved".into(),
        ));
    }
    if formats.iter().all(|format| format.data.is_empty()) {
        return Ok(None);
    }
    Ok(Some(Copied {
        capture: Capture {
            formats,
            source_app: source.program.clone().or_else(|| source.path.clone()),
            at: now_ms(),
        },
        source,
        others,
    }))
}

/// Patterns look at the plain text, and at the other texts if there is none. If
/// one of those is missing they cannot tell, and would let the copy pass.
fn lacks_text(formats: &[Format], reads: &[String]) -> bool {
    let found = |name: &str| formats.iter().find(|format| format.name == name);
    let lacks = |name: &str| reads.iter().any(|read| read == name) && found(name).is_none();
    let is_blank = found("text/plain").is_none_or(|plain| {
        let text = String::from_utf8_lossy(&plain.data);
        text.trim().is_empty()
    });
    lacks("text/plain") || is_blank && OTHER_TEXTS.iter().any(|name| lacks(name))
}

fn now_ms() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |time| time.as_millis() as i64)
}

/// Reads again after a `pause` while a copy only says that its data is still being
/// fetched. `read` gives the number of the copy too. Once `is_there` denies that
/// one there is a newer copy, and the event for that brings the next read.
pub(crate) fn read_until_fetched<N>(
    pause: Duration,
    is_there: impl Fn(&N) -> bool,
    mut read: impl FnMut() -> Result<Option<(Copied, N)>, Error>,
) -> Result<Option<Copied>, Error> {
    for tries_left in (0..=FETCH_TRIES).rev() {
        let Some((copied, number)) = read()? else {
            return Ok(None);
        };
        if !is_placeholder(&copied) {
            return Ok(Some(copied));
        }
        if tries_left == 0 || !wait(pause, || is_there(&number)) {
            return Ok(None);
        }
    }
    Ok(None)
}

fn is_placeholder(copied: &Copied) -> bool {
    copied.capture.text().is_some_and(|text| {
        let text = text.trim().trim_end_matches('.');
        text.eq_ignore_ascii_case(FETCHING)
    })
}

/// Ends early with `false` once `go_on` says no.
pub(crate) fn wait(time: Duration, go_on: impl Fn() -> bool) -> bool {
    let until = Instant::now() + time;
    loop {
        if !go_on() {
            return false;
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        thread::sleep(left.min(WAIT_STEP));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const FETCHING_TEXT: &str =
        "Retrieving data. Wait a few seconds and try to cut or copy again.\r\n";

    fn format(name: &str, data: &[u8]) -> Format {
        Format {
            name: name.to_string(),
            data: data.to_vec(),
        }
    }

    fn copied(formats: &[(&str, &str)]) -> Result<Option<Copied>, Error> {
        let formats = formats.iter();
        let formats: Vec<_> = formats
            .map(|(name, text)| format(name, text.as_bytes()))
            .collect();
        assemble(formats, &[], Source::default(), Vec::new())
    }

    fn numbered(formats: &[(&str, &str)]) -> Result<Option<(Copied, u32)>, Error> {
        Ok(copied(formats)?.map(|copied| (copied, 1)))
    }

    fn text_of(read: Result<Option<Copied>, Error>) -> Option<String> {
        let copied = read.unwrap()?;
        copied.capture.text().map(String::from)
    }

    #[test]
    fn placeholder_copy_is_read_again() {
        let pause = Duration::from_millis(10);
        let reads = Cell::new(0);
        let read = || {
            reads.set(reads.get() + 1);
            numbered(&[("text/plain", [FETCHING_TEXT, "A1"][reads.get() / 3])])
        };
        let started = Instant::now();
        let text = text_of(read_until_fetched(pause, |_| true, read));
        assert_eq!(text.as_deref(), Some("A1"));
        assert_eq!(reads.get(), 3);
        assert!(started.elapsed() >= pause * 2);
    }

    #[test]
    fn placeholder_that_never_goes_is_not_saved() {
        let reads = Cell::new(0);
        let read = || {
            reads.set(reads.get() + 1);
            numbered(&[
                ("text/html", "<table>"),
                ("text/plain", &FETCHING_TEXT.to_uppercase()),
            ])
        };
        let text = text_of(read_until_fetched(Duration::ZERO, |_| true, read));
        assert_eq!(text, None);
        assert_eq!(reads.get(), 6);
    }

    #[test]
    fn placeholder_is_left_for_a_newer_copy_at_once() {
        let started = Instant::now();
        let reads = Cell::new(0);
        let read = || {
            reads.set(reads.get() + 1);
            numbered(&[("text/plain", FETCHING_TEXT)])
        };
        let is_there = |_: &u32| started.elapsed() < Duration::from_millis(100);
        let read = read_until_fetched(Duration::from_secs(20), is_there, read);
        assert_eq!(text_of(read), None);
        assert_eq!(reads.get(), 1);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_text_about_the_placeholder_is_not_one() {
        let text = format!("Excel said: {FETCHING_TEXT}");
        let reads = Cell::new(0);
        let read = || {
            reads.set(reads.get() + 1);
            numbered(&[("text/plain", &text)])
        };
        let read = read_until_fetched(Duration::ZERO, |_| true, read);
        assert_eq!(text_of(read).as_deref(), Some(&*text));
        assert_eq!(reads.get(), 1);
    }

    #[test]
    fn a_copy_whose_text_could_not_be_read_is_refused() {
        let image = || format("image/png", b"png");
        let plain = |text: &str| format("text/plain", text.as_bytes());
        let is_refused = |formats: Vec<Format>, reads: &[&str]| {
            let reads: Vec<String> = reads.iter().map(|name| name.to_string()).collect();
            assemble(formats, &reads, Source::default(), Vec::new()).is_err()
        };
        assert!(is_refused(vec![image()], &["text/plain", "image/png"]));
        assert!(is_refused(vec![image()], &["text/html", "image/png"]));
        // Without a plain text to look at, patterns go by the others.
        for blank in ["", " \r\n\u{a0}"] {
            assert!(is_refused(vec![plain(blank)], &["text/plain", "text/rtf"]));
        }
        assert!(!is_refused(
            vec![plain("hi")],
            &["text/plain", "text/html", "text/rtf", "text/uri-list"]
        ));
        assert!(!is_refused(
            vec![plain("hi")],
            &["text/plain", "image/png", "win:Other"]
        ));
        assert!(!is_refused(vec![image()], &["image/png"]));
    }

    #[test]
    fn a_copy_without_any_data_is_none() {
        assert!(copied(&[]).unwrap().is_none());
        assert!(
            copied(&[("text/plain", ""), ("text/html", "")])
                .unwrap()
                .is_none()
        );
        assert!(
            copied(&[("text/plain", ""), ("win:Flag", "1")])
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn the_app_is_named_after_the_source() {
        let source = Source {
            program: Some("Editor".to_string()),
            path: Some("com.example.editor".to_string()),
            ..Source::default()
        };
        let only_path = Source {
            program: None,
            ..source.clone()
        };
        for (source, name) in [
            (source, Some("Editor")),
            (only_path, Some("com.example.editor")),
            (Source::default(), None),
        ] {
            let formats = vec![format("text/plain", b"hi")];
            let copied = assemble(formats, &[], source.clone(), Vec::new());
            let copied = copied.unwrap().unwrap();
            assert_eq!(copied.capture.source_app.as_deref(), name);
            assert!(copied.source == source);
        }
    }

    #[test]
    fn printing_a_copy_shows_no_private_text() {
        let copied = copied(&[("text/plain", "secret")]).unwrap().unwrap();
        let shown = format!("{copied:?}");
        assert!(
            !shown.contains("secret") && !shown.contains("115"),
            "{shown}"
        );
    }
}
