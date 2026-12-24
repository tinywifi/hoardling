//! Types a clip as keystrokes, for programs that refuse a paste.

use crate::{Blocked, Error};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
pub use crate::macos::type_text::type_text;
#[cfg(windows)]
pub use crate::windows::type_text::type_text;

#[cfg(not(any(windows, target_os = "macos")))]
pub fn type_text(_text: &str, _delay: Duration, _stop: &AtomicBool) -> Result<Typed, Error> {
    Err(Error::Os(
        "typing a clip works on Windows and macOS only".into(),
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Typed {
    /// Characters of the text that were typed; CR LF counts as two.
    pub typed: usize,
    /// False when the stop flag, Escape or a change of window ended it early.
    pub finished: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Piece {
    Enter,
    Tab,
    Char(char),
}

pub(crate) trait Keys {
    /// False once Escape was pressed or the target is no longer in front.
    fn may_go_on(&mut self) -> bool;
    /// Every key this puts down has come up again when it returns.
    fn press(&mut self, piece: Piece) -> Result<(), Error>;
}

// Never zero, so that the target reads keys about as fast as they are sent and
// few are still queued when its windows change.
const SHORTEST_PAUSE: Duration = Duration::from_millis(1);
const POLL: Duration = Duration::from_millis(10);

pub(crate) fn drive(
    text: &str,
    delay: Duration,
    stop: &AtomicBool,
    keys: &mut dyn Keys,
) -> Result<Typed, Error> {
    let unprintable = |c: char| c.is_control() && !matches!(c, '\n' | '\r' | '\t');
    if text.chars().any(unprintable) {
        return Err(Error::Os(
            "the text holds control characters, which cannot be typed".into(),
        ));
    }
    let mut chars = text.chars().peekable();
    let mut typed = 0;
    while let Some(c) = chars.next() {
        let mut length = 1;
        let piece = match c {
            '\r' => {
                length += usize::from(chars.next_if_eq(&'\n').is_some());
                Piece::Enter
            }
            '\n' => Piece::Enter,
            '\t' => Piece::Tab,
            c => Piece::Char(c),
        };
        let pause = if typed == 0 {
            Duration::ZERO
        } else {
            delay.max(SHORTEST_PAUSE)
        };
        // A long pause is slept in slices, so that a tap on Escape is not missed.
        let from = Instant::now();
        loop {
            if stop.load(Ordering::Relaxed) || !keys.may_go_on() {
                return Ok(Typed {
                    typed,
                    finished: false,
                });
            }
            let left = pause.saturating_sub(from.elapsed());
            if left.is_zero() {
                break;
            }
            std::thread::sleep(left.min(POLL));
        }
        keys.press(piece)?;
        typed += length;
    }
    Ok(Typed {
        typed,
        finished: true,
    })
}

pub(crate) fn refused(blocked: Blocked) -> Error {
    Error::Os(
        match blocked {
            Blocked::NeedsPermission => "allow Accessibility access to type into other programs",
            Blocked::ElevatedTarget => {
                "the other program runs with more rights, so nothing was typed"
            }
            Blocked::NoTarget => "there is no window to type into",
            Blocked::NotInFront => "the window could not be brought to the front",
        }
        .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake<'a> {
        pressed: Vec<Piece>,
        // Escape or another window, after this many pieces.
        leaves_after: usize,
        stop_after: usize,
        stop: &'a AtomicBool,
    }

    impl Keys for Fake<'_> {
        fn may_go_on(&mut self) -> bool {
            self.pressed.len() < self.leaves_after
        }

        fn press(&mut self, piece: Piece) -> Result<(), Error> {
            self.pressed.push(piece);
            if self.pressed.len() == self.stop_after {
                self.stop.store(true, Ordering::Relaxed);
            }
            Ok(())
        }
    }

    fn run(text: &str, leaves_after: usize, stop_after: usize) -> (Typed, Vec<Piece>) {
        let stop = AtomicBool::new(stop_after == 0);
        let mut fake = Fake {
            pressed: Vec::new(),
            leaves_after,
            stop_after,
            stop: &stop,
        };
        let typed = drive(text, Duration::ZERO, &stop, &mut fake).unwrap();
        (typed, fake.pressed)
    }

    fn typed(typed: usize, finished: bool) -> Typed {
        Typed { typed, finished }
    }

    #[test]
    fn every_line_break_is_one_enter() {
        let (result, pressed) = run("a\r\nb\nc\rd\t", usize::MAX, usize::MAX);
        use Piece::{Char, Enter, Tab};
        assert_eq!(
            pressed,
            [
                Char('a'),
                Enter,
                Char('b'),
                Enter,
                Char('c'),
                Enter,
                Char('d'),
                Tab
            ]
        );
        assert_eq!(result, typed(9, true));
    }

    #[test]
    fn nothing_is_pressed_once_the_window_changed_or_stop_is_set() {
        assert_eq!(run("abc", 2, usize::MAX).0, typed(2, false));
        assert_eq!(run("abc", 0, usize::MAX).1, []);
        assert_eq!(run("abc", usize::MAX, 1).0, typed(1, false));
        assert_eq!(run("abc", usize::MAX, 0).1, []);
    }

    #[test]
    fn a_control_character_types_nothing_and_is_not_quoted() {
        let stop = AtomicBool::new(false);
        let mut fake = Fake {
            pressed: Vec::new(),
            leaves_after: usize::MAX,
            stop_after: usize::MAX,
            stop: &stop,
        };
        let error = drive("secret\u{1b}", Duration::ZERO, &stop, &mut fake).unwrap_err();
        assert!(!error.to_string().contains("secret"), "{error}");
        assert!(fake.pressed.is_empty());
    }
}
