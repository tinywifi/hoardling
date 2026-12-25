//! When a notice or a sound on copy is due. Nothing here ever sees what was
//! copied.

use hoardling_sys::{Error, notice};
use std::time::{Duration, SystemTime};

/// As long as a notice stays on screen, so that a later one replaces it.
const TOGETHER: Duration = Duration::from_secs(2);

#[derive(Debug, Default)]
pub struct Notices {
    count: u32,
    last: Option<SystemTime>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Due {
    pub notice: Option<String>,
    pub sound: bool,
}

impl Notices {
    /// Call it once for each clip saved. Copies that follow each other closely
    /// share one notice, which counts them, and one sound.
    pub fn copied(&mut self, show: bool, sound: bool, now: SystemTime) -> Due {
        if !show && !sound {
            *self = Notices::default();
            return Due::default();
        }
        let together = self
            .last
            .and_then(|last| now.duration_since(last).ok())
            .is_some_and(|since| since < TOGETHER);
        self.last = Some(now);
        self.count = if together {
            self.count.saturating_add(1)
        } else {
            1
        };
        Due {
            notice: show.then(|| match self.count {
                1 => "1 clip saved".to_string(),
                count => format!("{count} clips saved"),
            }),
            sound: sound && !together,
        }
    }
}

impl Due {
    /// On the thread that runs the message loop.
    pub fn give(&self) -> Result<(), Error> {
        if self.sound {
            notice::sound();
        }
        self.notice.as_deref().map_or(Ok(()), notice::show)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    fn at(millis: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_millis(1_000_000 + millis)
    }

    fn text(due: Due) -> String {
        due.notice.unwrap()
    }

    #[test]
    fn notices_are_off_and_start_nothing() {
        let mut notices = Notices::default();
        for millis in [0, 10, 20] {
            assert_eq!(notices.copied(false, false, at(millis)), Due::default());
        }
        assert_eq!((notices.count, notices.last), (0, None));
        assert_eq!(text(notices.copied(true, false, at(30))), "1 clip saved");
        notices.copied(false, false, at(40));
        assert_eq!(text(notices.copied(true, false, at(50))), "1 clip saved");
    }

    #[test]
    fn copies_close_together_share_one_notice_and_sound() {
        let mut notices = Notices::default();
        assert!(notices.copied(true, true, at(0)).sound);
        let second = notices.copied(true, true, at(1500));
        assert!(!second.sound);
        assert_eq!(text(second), "2 clips saved");
        // The time counts from the latest copy.
        assert_eq!(text(notices.copied(true, true, at(3000))), "3 clips saved");
        let later = notices.copied(true, true, at(5000));
        assert!(later.sound);
        assert_eq!(text(later), "1 clip saved");
        // A clock set back starts anew.
        assert_eq!(text(notices.copied(true, true, at(0))), "1 clip saved");
    }

    #[test]
    fn each_switch_works_alone() {
        let mut notices = Notices::default();
        let sound = notices.copied(false, true, at(0));
        assert_eq!((sound.notice, sound.sound), (None, true));
        assert!(!notices.copied(true, false, at(5000)).sound);
    }
}
