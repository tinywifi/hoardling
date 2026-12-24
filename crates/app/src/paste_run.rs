//! What happens between "paste this" and the finished paste. Everything that takes a `Desk` waits
//! for other programs, so it belongs on the worker thread.

use crate::settings::Settings;
use hoardling_core::template::{self, TooLarge, Values};
use hoardling_core::transform::Transform;
use hoardling_core::{Capture, ClipId, Format, Kind};
use hoardling_sys::keystroke::{Keystroke, ParseError, SUGGESTIONS};
use hoardling_sys::type_text::Typed;
use hoardling_sys::{Blocked, Error, Pasted, Platform};
use std::collections::VecDeque;
use std::iter;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const TEXT: &str = "text/plain";
const HTML: &str = "text/html";
const FILES: &str = "text/uri-list";

const USUAL_KEYS: &str = if cfg!(target_os = "macos") {
    "Cmd+V"
} else {
    "Ctrl+V"
};
// Some Windows programs show a lone line feed as nothing at all.
const LINE_END: &str = if cfg!(windows) { "\r\n" } else { "\n" };

// The system only tells that the keys were sent. The program takes the clip from the clipboard a
// moment later, and until then nothing may replace the clip or move the cursor.
const TAKING: Duration = Duration::from_millis(100);
const CHECKS: u32 = 3;
const BETWEEN_CHECKS: Duration = Duration::from_millis(50);
const MOST_LEFT: usize = 500;
const TYPED_UNASKED: usize = 2000;

/// What the system does for a paste. The app passes the functions of `hoardling_sys`, and
/// `thread::sleep` for `pause`.
pub struct Desk<'a> {
    pub platform: &'a dyn Platform,
    pub target_app: &'a dyn Fn() -> Option<String>,
    /// Returns once the remembered window is in front.
    pub bring_forward: &'a dyn Fn() -> Result<(), Blocked>,
    pub paste_with: &'a dyn Fn(&[Keystroke]) -> Result<Pasted, Error>,
    pub type_text: &'a dyn Fn(&str, Duration, &AtomicBool) -> Result<Typed, Error>,
    pub pause: &'a dyn Fn(Duration),
}

/// Where a paste goes and how, as it was when the person gave the command.
pub struct Target {
    app: Option<String>,
    keys: Result<Vec<Keystroke>, ParseError>,
    delay: Duration,
    type_delay: Duration,
}

impl Target {
    /// `app` is the answer of `target_app` at the moment of the command.
    pub fn new(app: Option<String>, settings: &Settings) -> Target {
        Target {
            keys: paste_keys(app.as_deref().unwrap_or_default(), settings),
            app,
            delay: Duration::from_millis(settings.paste_delay.into()),
            type_delay: Duration::from_millis(settings.type_delay.into()),
        }
    }

    // The hotkey can be pressed in another window while a paste waits. An app without a name is
    // left to the system, which finds out if its window has closed.
    fn has_changed(&self, desk: &Desk) -> bool {
        let now = (desk.target_app)();
        self.app.is_some() && now.is_some() && now != self.app
    }
}

fn paste_keys(app: &str, settings: &Settings) -> Result<Vec<Keystroke>, ParseError> {
    let mut entries = settings.app_keystrokes.iter();
    let texts = match entries.find(|entry| is_same_app(&entry.app, app)) {
        Some(entry) => entry.paste.iter().map(String::as_str).collect(),
        None => {
            let known = SUGGESTIONS
                .iter()
                .find(|known| known.app.eq_ignore_ascii_case(app));
            Vec::from_iter(known.map(|known| known.paste))
        }
    };
    let texts = if texts.is_empty() {
        vec![USUAL_KEYS]
    } else {
        texts
    };
    texts.into_iter().map(Keystroke::parse).collect()
}

// As in the rules, case does not matter and `.exe` can be left out.
fn is_same_app(entry: &str, app: &str) -> bool {
    let [entry, app] = [entry, app].map(|name| name.trim().to_lowercase());
    entry == app || app.strip_suffix(".exe") == Some(&entry)
}

/// Keys to send after the paste.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Then {
    /// How often to press the left arrow key.
    pub left: usize,
    pub enter: bool,
}

impl Then {
    fn keys(self) -> Result<Vec<Keystroke>, ParseError> {
        let names = iter::repeat_n("Left", self.left).chain(self.enter.then_some("Enter"));
        names.map(Keystroke::parse).collect()
    }
}

#[derive(Debug)]
pub enum Outcome {
    Pasted,
    /// The clip was pasted, but the keys after it were not sent.
    Unfinished(Why),
    /// The clip is on the clipboard and was not pasted.
    OnlyCopied(Why),
    /// Another program put something else on the clipboard before the paste, and that is still
    /// there. Nothing was pasted.
    Replaced,
    NotCopied(Error),
    /// There was nothing to paste, so the clipboard was left alone.
    Nothing,
}

#[derive(Debug)]
pub enum Why {
    Blocked(Blocked),
    /// Another app has become the target since the command.
    TargetChanged,
    /// It could not be checked that the clipboard still holds the clip.
    Unconfirmed(Error),
    /// These keys cannot be sent. The error says what to change.
    Keys(Error),
}

/// Returns when the program has had time to take the clip, so that the next paste cannot replace
/// it too early.
pub fn paste(clip: &[Format], then: Then, target: &Target, desk: &Desk) -> Outcome {
    if clip.is_empty() {
        return Outcome::Nothing;
    }
    if let Err(error) = desk.platform.write_clipboard(clip) {
        return Outcome::NotCopied(error);
    }
    if let Err(outcome) = send(target, desk) {
        return outcome;
    }
    (desk.pause)(target.delay.max(TAKING));
    if then == Then::default() {
        return Outcome::Pasted;
    }
    match press(&then.keys(), target, desk) {
        Ok(()) => Outcome::Pasted,
        Err(why) => Outcome::Unfinished(why),
    }
}

fn send(target: &Target, desk: &Desk) -> Result<(), Outcome> {
    still_there(desk)?;
    if target.has_changed(desk) {
        return Err(Outcome::OnlyCopied(Why::TargetChanged));
    }
    (desk.bring_forward)().map_err(|blocked| Outcome::OnlyCopied(Why::Blocked(blocked)))?;
    (desk.pause)(target.delay);
    // The wait is long enough for a copy somewhere else.
    still_there(desk)?;
    press(&target.keys, target, desk).map_err(Outcome::OnlyCopied)
}

// Our own clip is never read back, so whatever is read came from another program.
fn still_there(desk: &Desk) -> Result<(), Outcome> {
    let mut checks = 1;
    loop {
        match desk.platform.read_clipboard() {
            Ok(None) => return Ok(()),
            Ok(Some(_)) => return Err(Outcome::Replaced),
            Err(Error::Busy) if checks < CHECKS => (desk.pause)(BETWEEN_CHECKS),
            Err(error) => return Err(Outcome::OnlyCopied(Why::Unconfirmed(error))),
        }
        checks += 1;
    }
}

fn press(
    keys: &Result<Vec<Keystroke>, ParseError>,
    target: &Target,
    desk: &Desk,
) -> Result<(), Why> {
    let keys = match keys {
        Ok(keys) => keys,
        Err(problem) => return Err(Why::Keys(Error::Os(problem.to_string()))),
    };
    if target.has_changed(desk) {
        return Err(Why::TargetChanged);
    }
    match (desk.paste_with)(keys) {
        Ok(Pasted::Sent) => Ok(()),
        Ok(Pasted::OnlyCopied(blocked)) => Err(Why::Blocked(blocked)),
        Err(error) => Err(Why::Keys(error)),
    }
}

/// The clip as it goes on the clipboard. `plain` tells which of the two paste commands was given,
/// and the setting swaps them. Files and images have no formatting to lose and stay as they are.
pub fn as_chosen(clip: Vec<Format>, plain: bool, settings: &Settings) -> Vec<Format> {
    if plain == settings.plain_by_default {
        return clip;
    }
    let mut clip = Capture {
        formats: clip,
        source_app: None,
        at: 0,
    };
    if clip.kind() == Kind::Text {
        clip.formats.retain(|format| format.name == TEXT);
    }
    clip.formats
}

/// One clip made of others.
pub struct Combined {
    /// Empty when nothing could be used.
    pub formats: Vec<Format>,
    pub left_out: usize,
}

/// Clips without text are left out. HTML is kept if all the others have it.
pub fn join<E>(
    clips: impl IntoIterator<Item = Result<Vec<Format>, E>>,
    separator: &str,
) -> Result<Combined, E> {
    let mut text: Option<String> = None;
    let mut html = Some(Vec::new());
    let mut left_out = 0;
    for clip in clips {
        let clip = clip?;
        let Some(part) = text_of(&clip) else {
            left_out += 1;
            continue;
        };
        html = html.zip(data(&clip, HTML)).map(|(mut all, part)| {
            if text.is_some() {
                all.extend(markup(separator).bytes());
            }
            all.extend(part);
            all
        });
        text = Some(match text {
            Some(all) => all + separator + part,
            None => part.to_string(),
        });
    }
    let text = text.map(|text| format(TEXT, text));
    let html = html.filter(|_| text.is_some());
    let formats = text.into_iter().chain(html.map(|html| format(HTML, html)));
    Ok(Combined {
        formats: formats.collect(),
        left_out,
    })
}

fn markup(separator: &str) -> String {
    let escaped = separator
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let lines = escaped.replace("\r\n", "\n").replace(['\r', '\n'], "<br>");
    // Otherwise a tab or a second space would not show.
    format!("<span style=\"white-space:pre-wrap\">{lines}</span>")
}

/// Clips to paste one after another. The clips are fixed when it is made.
pub struct Queue {
    left: VecDeque<ClipId>,
    progress: Progress,
    ended: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Progress {
    pub total: usize,
    pub pasted: usize,
    /// Clips that had been deleted when their turn came.
    pub deleted: usize,
    pub left: usize,
}

#[derive(Debug)]
pub struct Turn {
    pub outcome: Outcome,
    /// Deleted clips that were passed over in this turn.
    pub skipped: usize,
    pub progress: Progress,
}

impl Queue {
    /// Setting `ended` ends the queue, also for presses that are still waiting for the worker.
    pub fn new(clips: Vec<ClipId>, ended: Arc<AtomicBool>) -> Queue {
        let total = clips.len();
        Queue {
            left: clips.into(),
            progress: Progress {
                total,
                left: total,
                ..Default::default()
            },
            ended,
        }
    }

    /// Pastes the next clip in its own format. `None` when there is none or the queue was ended.
    /// `read` gives no formats for a clip that is gone. A clip that did not get as far as the
    /// clipboard, because another program was using it, has its turn again at the next press.
    pub fn next<E>(
        &mut self,
        read: impl Fn(ClipId) -> Result<Vec<Format>, E>,
        target: &Target,
        desk: &Desk,
    ) -> Result<Option<Turn>, E> {
        if self.left.is_empty() || self.ended.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let mut clip = Vec::new();
        let mut skipped = 0;
        while clip.is_empty()
            && let Some(&id) = self.left.front()
        {
            clip = read(id)?;
            if clip.is_empty() {
                self.left.pop_front();
                self.progress.deleted += 1;
                skipped += 1;
            }
        }
        let outcome = paste(&clip, Then::default(), target, desk);
        if !matches!(outcome, Outcome::Replaced | Outcome::NotCopied(Error::Busy)) {
            self.left.pop_front();
        }
        self.progress.pasted += usize::from(matches!(outcome, Outcome::Pasted));
        self.progress.left = self.left.len();
        Ok(Some(Turn {
            outcome,
            skipped,
            progress: self.progress,
        }))
    }
}

/// The full paths of copied files, one per line, in the way of the system they come from.
/// Addresses that give no path are left out.
pub fn file_paths(clip: &[Format]) -> Combined {
    file_lines(clip, |path, _| path)
}

pub fn file_names(clip: &[Format]) -> Combined {
    file_lines(clip, |path, separator| {
        let name = path.trim_end_matches(separator).rsplit(separator).next();
        name.filter(|name| !name.is_empty()).unwrap_or(path)
    })
}

// `part` gets a path and the separator of its folders.
fn file_lines(clip: &[Format], part: fn(&str, char) -> &str) -> Combined {
    let list = std::str::from_utf8(data(clip, FILES).unwrap_or_default()).unwrap_or_default();
    let addresses = list
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'));
    let mut lines = Vec::new();
    let mut left_out = 0;
    for address in addresses {
        match path_of(address) {
            Some((path, separator)) => lines.push(part(&path, separator).to_string()),
            None => left_out += 1,
        }
    }
    let text = (!lines.is_empty()).then(|| format(TEXT, lines.join(LINE_END)));
    Combined {
        formats: text.into_iter().collect(),
        left_out,
    }
}

fn path_of(address: &str) -> Option<(String, char)> {
    let rest = address.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    // Only Windows has servers and drives in its addresses.
    let is_windows = !rest.starts_with('/') || rest.get(2..3) == Some(":");
    let (tool, separator) = if is_windows {
        (Transform::WindowsPath, '\\')
    } else {
        (Transform::PosixPath, '/')
    };
    let mut path = tool.apply(address).ok()?;
    if !is_windows && path.len() > 1 {
        path.truncate(path.trim_end_matches('/').len());
    }
    // A line break in a name would make two lines of it, and start a command in a terminal.
    (!path.contains(char::is_control)).then_some((path, separator))
}

/// What a template asks for, to be answered before the window hides.
pub fn questions(clip: &[Format]) -> Vec<String> {
    let text = text_of(clip).unwrap_or_default();
    let asks = template::parse(text).asks;
    asks.into_iter().map(str::to_string).collect()
}

/// A template with everything filled in.
pub struct Filled {
    pub formats: Vec<Format>,
    /// How often the left arrow key has to be pressed after the paste, for `Then`.
    pub left: usize,
    /// The place for the cursor is too far from the end to go there, so it stays at the end.
    pub cursor_stays: bool,
}

/// Only the text of a template is pasted. The answers are in the order of `questions`.
pub fn fill(clip: Vec<Format>, values: &Values) -> Result<Filled, TooLarge> {
    let Some(text) = text_of(&clip) else {
        return Ok(Filled {
            formats: clip,
            left: 0,
            cursor_stays: false,
        });
    };
    let filled = template::parse(text).fill(values)?;
    let cursor_stays = filled.back > MOST_LEFT;
    Ok(Filled {
        formats: vec![format(TEXT, filled.text)],
        left: if cursor_stays { 0 } else { filled.back },
        cursor_stays,
    })
}

#[derive(Debug)]
pub enum Typing {
    Done,
    /// So many characters take a while, and nobody has agreed to it yet. Nothing was typed.
    Ask(usize),
    Stopped {
        typed: usize,
        total: usize,
    },
    /// The error says why, and if a part had been typed before.
    Refused(Error),
    /// Another app has become the target since the command. Nothing was typed.
    TargetChanged,
    /// The clip has no text.
    Nothing,
}

/// How many characters there are to type, if that is so many that the person has to agree first.
pub fn typing_question(clip: &[Format]) -> Option<usize> {
    let count = text_of(clip)?.chars().count();
    (count > TYPED_UNASKED).then_some(count)
}

/// Types the text of a clip and leaves the clipboard alone.
pub fn type_out(
    clip: &[Format],
    agreed: bool,
    target: &Target,
    stop: &AtomicBool,
    desk: &Desk,
) -> Typing {
    let Some(text) = text_of(clip) else {
        return Typing::Nothing;
    };
    if let Some(count) = typing_question(clip).filter(|_| !agreed) {
        return Typing::Ask(count);
    }
    if target.has_changed(desk) {
        return Typing::TargetChanged;
    }
    match (desk.type_text)(text, target.type_delay, stop) {
        Ok(Typed { finished: true, .. }) => Typing::Done,
        Ok(Typed { typed, .. }) => Typing::Stopped {
            typed,
            total: text.chars().count(),
        },
        Err(error) => Typing::Refused(error),
    }
}

fn format(name: &str, data: impl Into<Vec<u8>>) -> Format {
    Format {
        name: name.into(),
        data: data.into(),
    }
}

fn data<'a>(clip: &'a [Format], name: &str) -> Option<&'a [u8]> {
    let format = clip.iter().find(|format| format.name == name)?;
    Some(&format.data)
}

// Blank text beside an image is not what was copied, as in `Capture::kind`.
fn text_of(clip: &[Format]) -> Option<&str> {
    let text = std::str::from_utf8(data(clip, TEXT)?).ok()?;
    let has_image = data(clip, "image/png").is_some();
    let is_there = !text.is_empty() && !(has_image && text.trim().is_empty());
    is_there.then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::convert::Infallible;

    const PNG: &str = "image/png";
    const NOW: Values = Values {
        now: 1_798_229_045_678,
        offset_minutes: 420,
        clipboard: "copied",
        answers: &[],
    };

    fn clip(formats: &[(&str, &str)]) -> Vec<Format> {
        formats.iter().map(|(n, d)| format(n, *d)).collect()
    }

    fn joined(clips: &[&[(&str, &str)]], separator: &str) -> Combined {
        let clips = clips.iter().map(|formats| Ok(clip(formats)));
        join::<Infallible>(clips, separator).unwrap()
    }

    fn lines(combined: &Combined) -> Vec<&str> {
        assert_eq!(combined.formats.len(), 1);
        text_of(&combined.formats)
            .unwrap()
            .split(LINE_END)
            .collect()
    }

    #[test]
    fn plain_text_is_all_that_stays_when_chosen() {
        let copied = clip(&[(HTML, "<b>a</b>"), (TEXT, " a\r\n"), (PNG, "picture")]);
        let mut settings = Settings::default();
        let plain = clip(&[(TEXT, " a\r\n")]);
        assert_eq!(as_chosen(copied.clone(), false, &settings), copied);
        assert_eq!(as_chosen(copied.clone(), true, &settings), plain);
        settings.plain_by_default = true;
        assert_eq!(as_chosen(copied.clone(), false, &settings), plain);
        assert_eq!(as_chosen(copied.clone(), true, &settings), copied);
    }

    #[test]
    fn files_and_images_have_nothing_to_strip() {
        for formats in [
            &[(PNG, "picture")][..],
            &[(PNG, "picture"), (TEXT, " \n")],
            &[(FILES, "file:///Users/ann/a.txt"), (TEXT, "a.txt")],
            &[("win:Shapes", "shape")],
        ] {
            let copied = clip(formats);
            assert_eq!(
                as_chosen(copied.clone(), true, &Settings::default()),
                copied
            );
        }
    }

    #[test]
    fn joined_uses_the_chosen_separator() {
        for separator in ["\n", "\t", ", ", "", " | \r\n"] {
            let all = joined(
                &[&[(TEXT, "a ")], &[(TEXT, "é\n")], &[(TEXT, "c")]],
                separator,
            );
            let expected = format!("a {separator}é\n{separator}c");
            assert_eq!(all.formats, clip(&[(TEXT, &expected)]));
            assert_eq!(all.left_out, 0);
        }
    }

    #[test]
    fn html_is_joined_when_every_clip_has_it() {
        let both = joined(
            &[
                &[(TEXT, "a"), (HTML, "<b>a</b>"), ("text/rtf", "{a}")],
                &[(HTML, "<i>b</i>"), (TEXT, "b")],
            ],
            " <&>\r\n",
        );
        let html = "<b>a</b><span style=\"white-space:pre-wrap\"> &lt;&amp;&gt;<br></span><i>b</i>";
        assert_eq!(both.formats, clip(&[(TEXT, "a <&>\r\nb"), (HTML, html)]));
        let one = joined(&[&[(TEXT, "a"), (HTML, "<b>a</b>")], &[(TEXT, "b")]], ",");
        assert_eq!(one.formats, clip(&[(TEXT, "a,b")]));
        let other = joined(&[&[(TEXT, "a")], &[(TEXT, "b"), (HTML, "<b>b</b>")]], ",");
        assert_eq!(other.formats, clip(&[(TEXT, "a,b")]));
    }

    #[test]
    fn clips_without_text_are_left_out_and_counted() {
        let all = joined(
            &[
                &[(PNG, "picture")],
                &[(TEXT, "a"), (HTML, "a")],
                &[],
                &[(TEXT, " "), (PNG, "picture")],
                &[(TEXT, "b"), (HTML, "b")],
                &[(TEXT, "")],
            ],
            "-",
        );
        assert_eq!(all.left_out, 4);
        let html = "a<span style=\"white-space:pre-wrap\">-</span>b";
        assert_eq!(all.formats, clip(&[(TEXT, "a-b"), (HTML, html)]));
        let none = joined(&[&[(PNG, "picture")]], "-");
        assert!(none.formats.is_empty());
        assert_eq!(none.left_out, 1);
    }

    #[test]
    fn a_clip_that_cannot_be_read_stops_the_join() {
        let clips = [Ok(clip(&[(TEXT, "a")])), Err("broken")];
        assert_eq!(join(clips, ",").err(), Some("broken"));
    }

    #[test]
    fn files_become_paths_and_names() {
        let windows =
            "file:///C:/a%20b/%C3%A9%23.txt\r\nfile:///D:/\r\nfile://server/share/c++.txt";
        let copied = clip(&[(FILES, windows)]);
        assert_eq!(
            lines(&file_paths(&copied)),
            [r"C:\a b\é#.txt", r"D:\", r"\\server\share\c++.txt"]
        );
        assert_eq!(lines(&file_names(&copied)), ["é#.txt", "D:", "c++.txt"]);
        let mac = "# list\r\nfile:///Users/ann/a%5Cb.txt\r\n\r\nfile:///Users/ann/My%20Docs/\r\n\
                   file://localhost/x\r\nfile:///";
        let copied = clip(&[(FILES, mac), (TEXT, "a")]);
        assert_eq!(
            lines(&file_paths(&copied)),
            [r"/Users/ann/a\b.txt", "/Users/ann/My Docs", "/x", "/"]
        );
        assert_eq!(
            lines(&file_names(&copied)),
            [r"a\b.txt", "My Docs", "x", "/"]
        );
    }

    #[test]
    fn addresses_that_give_no_path_are_left_out_and_counted() {
        let list = "https://example.org/a\nfile:///Users/a%FF\nfile:///Users/a%0Arm%20b\n\
                    file:///C:/100%\nfile:///Users/ok";
        let copied = clip(&[(FILES, list)]);
        for combined in [file_paths(&copied), file_names(&copied)] {
            assert_eq!(combined.left_out, 4);
            assert_eq!(lines(&combined).len(), 1);
        }
        let none = file_paths(&clip(&[(TEXT, "/Users/ann")]));
        assert!(none.formats.is_empty());
        assert_eq!(none.left_out, 0);
    }

    #[test]
    fn a_template_asks_first_and_is_then_filled() {
        let copied = clip(&[
            (
                TEXT,
                "{=ask:Name}, {=date}{=cursor}: {=clipboard} {=ask:Day} {=ask:Name}",
            ),
            (HTML, "<b>{=ask:Name}</b>"),
        ]);
        assert_eq!(questions(&copied), ["Name", "Day"]);
        let answers = ["Ann".to_string(), "Monday".to_string()];
        let values = Values {
            answers: &answers,
            ..NOW
        };
        let filled = fill(copied, &values).unwrap();
        let text = "Ann, 2026-12-26: copied Monday Ann";
        assert_eq!(filled.formats, clip(&[(TEXT, text)]));
        assert_eq!(filled.left, ": copied Monday Ann".len());
        assert!(!filled.cursor_stays);
        let image = clip(&[(PNG, "picture")]);
        assert!(questions(&image).is_empty());
        assert_eq!(fill(image.clone(), &NOW).unwrap().formats, image);
    }

    #[test]
    fn a_cursor_far_from_the_end_stays_there() {
        for (after, left, cursor_stays) in [(500, 500, false), (501, 0, true)] {
            let text = format!("{{=cursor}}{}", "é".repeat(after));
            let filled = fill(clip(&[(TEXT, &text)]), &NOW).unwrap();
            assert_eq!((filled.left, filled.cursor_stays), (left, cursor_stays));
        }
    }

    #[test]
    fn a_template_that_grows_too_large_is_not_pasted() {
        let clipboard = "c".repeat(template::MAX_FILLED);
        let values = Values {
            clipboard: &clipboard,
            ..NOW
        };
        assert!(fill(clip(&[(TEXT, "{=clipboard}.")]), &values).is_err());
    }
}

// The fake platform is not there on the other systems.
#[cfg(all(test, not(any(windows, target_os = "macos"))))]
mod desk_tests {
    use super::*;
    use crate::settings::AppKeystrokes;
    use hoardling_core::{Added, Store};
    use hoardling_sys::fake::Fake;
    use std::cell::{Cell, RefCell};

    const NOTEPAD: &str = "notepad.exe";
    const LONG_WAIT: Duration = Duration::from_millis(250);

    #[derive(Debug, Clone, PartialEq)]
    enum Did {
        Write,
        Check,
        Front,
        Wait(Duration),
        Press(Vec<Keystroke>),
    }

    type Event = Box<dyn Fn(&World)>;

    /// A desktop around the fake platform. Its program takes a paste from the clipboard only once
    /// some time has gone by.
    #[derive(Default)]
    struct World {
        fake: Fake,
        app: RefCell<Option<String>>,
        did: RefCell<Vec<Did>>,
        taking: Cell<bool>,
        pasted: RefCell<Vec<Vec<Format>>>,
        blocked: Cell<Option<Blocked>>,
        refuses_writes: Cell<bool>,
        busy_checks: Cell<u32>,
        /// What happens during the coming waits, one after another.
        meanwhile: RefCell<VecDeque<Event>>,
        typed: RefCell<Vec<(String, Duration)>>,
        typing: RefCell<Option<Result<Typed, Error>>>,
    }

    impl Platform for World {
        fn read_clipboard(&self) -> Result<Option<Capture>, Error> {
            self.did.borrow_mut().push(Did::Check);
            if let Some(left) = self.busy_checks.get().checked_sub(1) {
                self.busy_checks.set(left);
                return Err(Error::Busy);
            }
            self.fake.read_clipboard()
        }

        fn write_clipboard(&self, formats: &[Format]) -> Result<(), Error> {
            self.did.borrow_mut().push(Did::Write);
            if self.refuses_writes.get() {
                return Err(Error::Busy);
            }
            self.fake.write_clipboard(formats)
        }

        fn remember_target(&self) {
            self.fake.remember_target();
        }

        fn paste(&self) -> Result<Pasted, Error> {
            match self.blocked.get() {
                Some(blocked) => Ok(Pasted::OnlyCopied(blocked)),
                None => self.fake.paste(),
            }
        }

        fn set_hotkey(&self, id: u32, keys: &str) -> Result<(), Error> {
            self.fake.set_hotkey(id, keys)
        }

        fn set_autostart(&self, on: bool) -> Result<(), Error> {
            self.fake.set_autostart(on)
        }
    }

    impl World {
        fn new() -> World {
            let world = World::default();
            world.remember_target();
            world.app.replace(Some(NOTEPAD.into()));
            world
        }

        fn with_desk<T>(&self, run: impl FnOnce(&Desk) -> T) -> T {
            run(&Desk {
                platform: self,
                target_app: &|| self.app.borrow().clone(),
                bring_forward: &|| {
                    self.did.borrow_mut().push(Did::Front);
                    match self.paste() {
                        Ok(Pasted::OnlyCopied(blocked)) => Err(blocked),
                        _ => Ok(()),
                    }
                },
                paste_with: &|keys| {
                    let result = self.paste();
                    if matches!(result, Ok(Pasted::Sent)) {
                        self.did.borrow_mut().push(Did::Press(keys.to_vec()));
                        self.taking.set(true);
                    }
                    result
                },
                type_text: &|text, delay, _| {
                    self.typed.borrow_mut().push((text.into(), delay));
                    let all = Typed {
                        typed: text.chars().count(),
                        finished: true,
                    };
                    self.typing.take().unwrap_or(Ok(all))
                },
                pause: &|time| {
                    self.did.borrow_mut().push(Did::Wait(time));
                    if time >= TAKING && self.taking.replace(false) {
                        self.pasted.borrow_mut().push(self.fake.written());
                    }
                    let event = self.meanwhile.borrow_mut().pop_front();
                    if let Some(event) = event {
                        event(self);
                    }
                },
            })
        }

        fn paste_clip(&self, clip: &[Format], settings: &Settings) -> Outcome {
            let target = self.target(settings);
            self.with_desk(|desk| paste(clip, Then::default(), &target, desk))
        }

        fn target(&self, settings: &Settings) -> Target {
            Target::new(self.app.borrow().clone(), settings)
        }

        fn then_during_waits(&self, events: Vec<Event>) {
            self.meanwhile.replace(events.into());
        }

        fn pressed(&self) -> Vec<Vec<Keystroke>> {
            let did = self.did.borrow();
            let pressed = did.iter().filter_map(|did| match did {
                Did::Press(keys) => Some(keys.clone()),
                _ => None,
            });
            pressed.collect()
        }
    }

    fn text(text: impl Into<Vec<u8>>) -> Vec<Format> {
        vec![format(TEXT, text)]
    }

    fn capture(formats: Vec<Format>) -> Capture {
        Capture {
            formats,
            source_app: None,
            at: 0,
        }
    }

    fn add(store: &mut Store, formats: Vec<Format>) -> ClipId {
        match store.add(&capture(formats)).unwrap() {
            Added::New(id) | Added::Moved(id) => id,
            Added::TooLarge => panic!("too large"),
        }
    }

    fn keys(texts: &[&str]) -> Vec<Keystroke> {
        texts.iter().map(|t| Keystroke::parse(t).unwrap()).collect()
    }

    fn with_keys(app: &str, paste: &[&str]) -> Settings {
        Settings {
            app_keystrokes: vec![AppKeystrokes {
                app: app.into(),
                paste: paste.iter().map(|t| t.to_string()).collect(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn slow() -> Settings {
        Settings {
            paste_delay: 250,
            ..Default::default()
        }
    }

    #[test]
    fn stored_bytes_are_pasted_bytes() {
        let mut store = Store::in_memory().unwrap();
        let world = World::new();
        let clips = [
            text(" a\r\n\tb\u{a0}e\u{301}\u{1b}[31m\n\n"),
            vec![format(TEXT, b"\xFF\xFE bad"), format(HTML, b"<b>\xFF")],
            vec![
                format("image/png", [0, 159, 146, 150]),
                format("win:X", [0]),
            ],
            vec![format(FILES, b"file:///C:/a%20b\r\n# c")],
        ];
        for clip in &clips {
            let id = add(&mut store, clip.clone());
            let stored = store.formats(id).unwrap();
            assert!(matches!(
                world.paste_clip(&stored, &Settings::default()),
                Outcome::Pasted
            ));
        }
        assert_eq!(*world.pasted.borrow(), clips);
    }

    #[test]
    fn delay_is_used() {
        let world = World::new();
        assert!(matches!(
            world.paste_clip(&text("a"), &slow()),
            Outcome::Pasted
        ));
        assert_eq!(
            *world.did.borrow(),
            [
                Did::Write,
                Did::Check,
                Did::Front,
                Did::Wait(LONG_WAIT),
                Did::Check,
                Did::Press(keys(&[USUAL_KEYS])),
                Did::Wait(LONG_WAIT),
            ]
        );
    }

    #[test]
    fn terminal_gets_its_own_keystroke() {
        let usual = &[USUAL_KEYS][..];
        for (app, settings, expected) in [
            (NOTEPAD, Settings::default(), usual),
            ("PuTTY.exe", Settings::default(), &["Shift+Insert"]),
            (
                "putty.exe",
                with_keys("putty.exe", &["Ctrl+B", "]"]),
                &["Ctrl+B", "]"],
            ),
            (
                "Cmd.EXE",
                with_keys(" cmd ", &["Ctrl+Shift+V"]),
                &["Ctrl+Shift+V"],
            ),
            // The person has the last word: an empty list stands for the usual keys.
            ("putty.exe", with_keys("putty.exe", &[]), usual),
            (NOTEPAD, with_keys("putty.exe", &["F5"]), usual),
        ] {
            let world = World::new();
            world.app.replace(Some(app.into()));
            world.paste_clip(&text("a"), &settings);
            assert_eq!(world.pressed(), [keys(expected)], "{app}");
        }
    }

    #[test]
    fn a_keystroke_that_cannot_be_read_only_copies() {
        let world = World::new();
        let outcome = world.paste_clip(&text("a"), &with_keys(NOTEPAD, &["Ctrl+Foo"]));
        let Outcome::OnlyCopied(Why::Keys(error)) = outcome else {
            panic!("{outcome:?}");
        };
        assert!(error.to_string().contains("Foo"));
        assert_eq!(world.fake.written(), text("a"));
        assert!(world.pressed().is_empty());
    }

    #[test]
    fn moved_target_only_copies_and_says_so() {
        let gone = World::default();
        let outcome = gone.paste_clip(&text("a"), &slow());
        assert!(matches!(
            outcome,
            Outcome::OnlyCopied(Why::Blocked(Blocked::NoTarget))
        ));

        let before = World::new();
        let target = before.target(&slow());
        before.app.replace(Some("other.exe".into()));
        let outcome = before.with_desk(|desk| paste(&text("a"), Then::default(), &target, desk));
        assert!(matches!(outcome, Outcome::OnlyCopied(Why::TargetChanged)));
        assert!(!before.did.borrow().contains(&Did::Front));

        let during = World::new();
        during.then_during_waits(vec![Box::new(|world| {
            world.app.replace(Some("other.exe".into()));
        })]);
        let outcome = during.paste_clip(&text("a"), &slow());
        assert!(matches!(outcome, Outcome::OnlyCopied(Why::TargetChanged)));

        let closed = World::new();
        closed.then_during_waits(vec![Box::new(|world| {
            world.app.replace(None);
            world.blocked.set(Some(Blocked::NoTarget));
        })]);
        let outcome = closed.paste_clip(&text("a"), &slow());
        assert!(matches!(
            outcome,
            Outcome::OnlyCopied(Why::Blocked(Blocked::NoTarget))
        ));

        for world in [gone, before, during, closed] {
            assert_eq!(world.fake.written(), text("a"));
            assert!(world.pressed().is_empty());
        }
    }

    #[test]
    fn what_another_program_copied_is_never_pasted() {
        let world = World::new();
        world.then_during_waits(vec![Box::new(|world| {
            world.fake.copy(capture(text("other")));
        })]);
        let outcome = world.paste_clip(&text("a"), &slow());
        assert!(matches!(outcome, Outcome::Replaced));
        assert!(world.pressed().is_empty());
    }

    #[test]
    fn a_write_is_confirmed_before_the_paste() {
        let world = World::new();
        world.busy_checks.set(CHECKS - 1);
        let outcome = world.paste_clip(&text("a"), &Settings::default());
        assert!(matches!(outcome, Outcome::Pasted));
        let world = World::new();
        world.busy_checks.set(CHECKS);
        let outcome = world.paste_clip(&text("a"), &Settings::default());
        assert!(matches!(
            outcome,
            Outcome::OnlyCopied(Why::Unconfirmed(Error::Busy))
        ));
        assert!(world.pressed().is_empty());
        assert!(!world.did.borrow().contains(&Did::Front));
    }

    #[test]
    fn without_a_write_nothing_is_pasted() {
        let world = World::new();
        world.refuses_writes.set(true);
        let outcome = world.paste_clip(&text("a"), &Settings::default());
        assert!(matches!(outcome, Outcome::NotCopied(Error::Busy)));
        assert_eq!(*world.did.borrow(), [Did::Write]);
        let world = World::new();
        let outcome = world.paste_clip(&[], &Settings::default());
        assert!(matches!(outcome, Outcome::Nothing));
        assert!(world.did.borrow().is_empty());
    }

    #[test]
    fn arrows_and_enter_follow_once_the_clip_was_taken() {
        let then = Then {
            left: 2,
            enter: true,
        };
        let world = World::new();
        let target = world.target(&Settings::default());
        let outcome = world.with_desk(|desk| paste(&text("a"), then, &target, desk));
        assert!(matches!(outcome, Outcome::Pasted));
        let did = world.did.borrow();
        assert_eq!(
            did[did.len() - 3..],
            [
                Did::Press(keys(&[USUAL_KEYS])),
                Did::Wait(TAKING),
                Did::Press(keys(&["Left", "Left", "Enter"])),
            ]
        );
    }

    #[test]
    fn enter_is_never_pressed_without_the_paste() {
        let then = Then {
            left: 0,
            enter: true,
        };
        let world = World::new();
        world.blocked.set(Some(Blocked::NotInFront));
        let target = world.target(&Settings::default());
        let outcome = world.with_desk(|desk| paste(&text("a"), then, &target, desk));
        assert!(matches!(
            outcome,
            Outcome::OnlyCopied(Why::Blocked(Blocked::NotInFront))
        ));
        assert!(world.pressed().is_empty());

        let world = World::new();
        world.then_during_waits(vec![
            Box::new(|_| ()),
            Box::new(|world| world.blocked.set(Some(Blocked::NoTarget))),
        ]);
        let outcome = world.with_desk(|desk| paste(&text("a"), then, &target, desk));
        assert!(matches!(
            outcome,
            Outcome::Unfinished(Why::Blocked(Blocked::NoTarget))
        ));
        assert_eq!(world.pressed(), [keys(&[USUAL_KEYS])]);
    }

    #[test]
    fn template_leaves_the_stored_clip_alone() {
        let mut store = Store::in_memory().unwrap();
        let template = vec![
            format(TEXT, b"<{=clipboard}{=cursor}>"),
            format(HTML, b"<b>{=clipboard}</b>"),
        ];
        let id = add(&mut store, template.clone());
        let values = Values {
            now: 0,
            offset_minutes: 0,
            clipboard: "copied",
            answers: &[],
        };
        let filled = fill(store.formats(id).unwrap(), &values).unwrap();
        let world = World::new();
        let target = world.target(&Settings::default());
        let then = Then {
            left: filled.left,
            enter: false,
        };
        let outcome = world.with_desk(|desk| paste(&filled.formats, then, &target, desk));
        assert!(matches!(outcome, Outcome::Pasted));
        assert_eq!(*world.pasted.borrow(), [text("<copied>")]);
        assert_eq!(world.pressed()[1], keys(&["Left"]));
        assert_eq!(store.formats(id).unwrap(), template);
    }

    struct Line {
        world: World,
        store: Store,
        clips: Vec<Vec<Format>>,
        ids: Vec<ClipId>,
        queue: Queue,
        ended: Arc<AtomicBool>,
    }

    impl Line {
        fn new() -> Line {
            let mut store = Store::in_memory().unwrap();
            let clips = vec![
                vec![format(TEXT, b"one"), format(HTML, b"<b>one</b>")],
                vec![format("image/png", b"picture")],
                text("https://example.org/"),
                vec![format(FILES, b"file:///Users/ann/a.txt")],
            ];
            let ids: Vec<_> = clips.iter().map(|c| add(&mut store, c.clone())).collect();
            let ended = Arc::new(AtomicBool::new(false));
            Line {
                world: World::new(),
                store,
                clips,
                queue: Queue::new(ids.clone(), ended.clone()),
                ids,
                ended,
            }
        }

        fn press(&mut self) -> Option<Turn> {
            let target = self.world.target(&Settings::default());
            let read = |id| self.store.formats(id);
            let next = |desk: &Desk| self.queue.next(read, &target, desk);
            self.world.with_desk(next).unwrap()
        }
    }

    fn progress(total: usize, pasted: usize, deleted: usize, left: usize) -> Progress {
        Progress {
            total,
            pasted,
            deleted,
            left,
        }
    }

    // The program takes each clip late, so this also shows that a press waits for the one before.
    #[test]
    fn queue_pastes_in_order_and_own_format() {
        let mut line = Line::new();
        for pasted in 1..=4 {
            let turn = line.press().unwrap();
            assert!(matches!(turn.outcome, Outcome::Pasted));
            assert_eq!(turn.progress, progress(4, pasted, 0, 4 - pasted));
        }
        assert_eq!(*line.world.pasted.borrow(), line.clips);
        assert!(line.press().is_none());
    }

    #[test]
    fn short_queue_says_how_many() {
        let mut line = Line::new();
        line.store.delete(&line.ids[..2]).unwrap();
        let turn = line.press().unwrap();
        assert!(matches!(turn.outcome, Outcome::Pasted));
        assert_eq!(turn.skipped, 2);
        assert_eq!(turn.progress, progress(4, 1, 2, 1));
        line.store.delete(&line.ids[3..]).unwrap();
        let turn = line.press().unwrap();
        assert!(matches!(turn.outcome, Outcome::Nothing));
        assert_eq!(turn.skipped, 1);
        assert_eq!(turn.progress, progress(4, 1, 3, 0));
        assert_eq!(*line.world.pasted.borrow(), line.clips[2..3]);
        assert!(line.press().is_none());
    }

    #[test]
    fn queue_survives_new_copies() {
        let mut line = Line::new();
        for n in 0..4 {
            add(&mut line.store, text(format!("new {n}")));
            // Copied again, so that it moves to the top of the history.
            add(&mut line.store, line.clips[3].clone());
            line.world.fake.copy(capture(text("new")));
            line.press().unwrap();
        }
        assert_eq!(*line.world.pasted.borrow(), line.clips);
    }

    #[test]
    fn an_ended_queue_pastes_nothing_more() {
        let mut line = Line::new();
        line.press().unwrap();
        line.ended.store(true, Ordering::Relaxed);
        assert!(line.press().is_none());
        assert_eq!(line.world.pressed().len(), 1);
    }

    #[test]
    fn a_clip_that_missed_the_clipboard_has_its_turn_again() {
        let mut line = Line::new();
        line.world.refuses_writes.set(true);
        let turn = line.press().unwrap();
        assert!(matches!(turn.outcome, Outcome::NotCopied(Error::Busy)));
        assert_eq!(turn.progress, progress(4, 0, 0, 4));
        line.world.refuses_writes.set(false);
        line.world.then_during_waits(vec![Box::new(|world| {
            world.fake.copy(capture(text("other")));
        })]);
        assert!(matches!(line.press().unwrap().outcome, Outcome::Replaced));
        line.press().unwrap();
        assert_eq!(*line.world.pasted.borrow(), line.clips[..1]);
        // On the clipboard it can be pasted by hand, so the next press goes on.
        line.world.blocked.set(Some(Blocked::NeedsPermission));
        let turn = line.press().unwrap();
        assert!(matches!(turn.outcome, Outcome::OnlyCopied(_)));
        assert_eq!(turn.progress, progress(4, 1, 0, 2));
        assert_eq!(line.world.fake.written(), line.clips[1]);
    }

    #[test]
    fn an_unreadable_history_keeps_the_queue() {
        let mut line = Line::new();
        let target = line.world.target(&Settings::default());
        let failed = line
            .world
            .with_desk(|desk| line.queue.next(|_| Err("broken"), &target, desk));
        assert_eq!(failed.err(), Some("broken"));
        assert_eq!(line.press().unwrap().progress, progress(4, 1, 0, 3));
    }

    fn type_clip(world: &World, clip: &[Format], agreed: bool) -> Typing {
        let target = world.target(&Settings::default());
        let stop = AtomicBool::new(false);
        world.with_desk(|desk| type_out(clip, agreed, &target, &stop, desk))
    }

    #[test]
    fn long_text_asks_before_typing() {
        let world = World::new();
        let short = text("é".repeat(2000));
        assert_eq!(typing_question(&short), None);
        assert!(matches!(type_clip(&world, &short, false), Typing::Done));
        let long = text("é".repeat(2001));
        assert_eq!(typing_question(&long), Some(2001));
        assert!(matches!(type_clip(&world, &long, false), Typing::Ask(2001)));
        assert_eq!(world.typed.borrow().len(), 1);
        assert!(matches!(type_clip(&world, &long, true), Typing::Done));
        let delay = Duration::from_millis(10);
        assert_eq!(world.typed.borrow()[1], ("é".repeat(2001), delay));
        // The clipboard is not touched.
        assert!(world.did.borrow().is_empty());
    }

    #[test]
    fn stopped_typing_says_how_far_it_got() {
        let world = World::new();
        let stopped = Typed {
            typed: 3,
            finished: false,
        };
        world.typing.replace(Some(Ok(stopped)));
        assert!(matches!(
            type_clip(&world, &text("a\r\nbé"), false),
            Typing::Stopped { typed: 3, total: 5 }
        ));
    }

    #[test]
    fn refused_typing_gives_the_reason() {
        let world = World::new();
        world.typing.replace(Some(Err(Error::Os("let go".into()))));
        let Typing::Refused(error) = type_clip(&world, &text("a"), false) else {
            panic!("not refused");
        };
        assert_eq!(error.to_string(), "let go");
        let image = [format("image/png", b"picture")];
        assert!(matches!(type_clip(&world, &image, false), Typing::Nothing));
        assert_eq!(world.typed.borrow().len(), 1);
    }

    #[test]
    fn nothing_is_typed_into_another_app() {
        let world = World::new();
        let target = world.target(&Settings::default());
        world.app.replace(Some("other.exe".into()));
        let stop = AtomicBool::new(false);
        let typing = world.with_desk(|desk| type_out(&text("a"), true, &target, &stop, desk));
        assert!(matches!(typing, Typing::TargetChanged));
        assert!(world.typed.borrow().is_empty());
    }
}
