//! One list of everything that is due later, so that the app sets one timer at
//! most, and none while the list is empty.
//!
//! Times are clock times, because other timers stand still while the computer
//! sleeps. A clock set forward makes things due early. After a clock set back,
//! nothing waits longer than its own delay again.

use hoardling_core::ClipId;
use hoardling_sys::Pasted;
use std::time::{Duration, SystemTime};

const SKIP_FOR: Duration = Duration::from_secs(60);
const IDLE_FOR: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Due {
    ClearClipboard,
    /// `skip-next` gave up waiting for a copy.
    SkipEnded,
    Wipe(ClipId),
    /// The feature with this id was idle long enough to be released.
    Release(&'static str),
}

#[derive(Debug)]
struct Item {
    what: Due,
    at: SystemTime,
    after: Duration,
    /// For `ClearClipboard`: the change number of the copy that is to go.
    change: i64,
}

impl Item {
    fn wait(&self, now: SystemTime) -> Duration {
        let left = self.at.duration_since(now).unwrap_or_default();
        left.min(self.after)
    }

    /// Also moves the end closer after a clock set back.
    fn settle(&mut self, now: SystemTime) -> Duration {
        let wait = self.wait(now);
        if !wait.is_zero() {
            self.at = now + wait;
        }
        wait
    }
}

#[derive(Debug, Default)]
pub struct Timers {
    items: Vec<Item>,
}

impl Timers {
    /// Replaces a clearing that was still waiting.
    pub fn clear_clipboard(&mut self, change: i64, after: Duration, now: SystemTime) {
        self.add(Due::ClearClipboard, change, after, now);
    }

    /// For a change of the clipboard that does not ask for its own clearing.
    pub fn drop_clearing(&mut self) {
        self.items.retain(|item| item.what != Due::ClearClipboard);
    }

    pub fn skip_next(&mut self, now: SystemTime) {
        self.add(Due::SkipEnded, 0, SKIP_FOR, now);
    }

    /// Call it for each copy before it is recorded. True when this one is to be
    /// left out.
    pub fn skips_copy(&mut self, now: SystemTime) -> bool {
        let Some(place) = self.items.iter().position(|i| i.what == Due::SkipEnded) else {
            return false;
        };
        // The timer may not have run yet, after sleep for one.
        !self.items.remove(place).wait(now).is_zero()
    }

    /// For clips marked to be wiped after one paste. Until the keystroke was
    /// sent they stay.
    pub fn pasted(
        &mut self,
        clips: impl IntoIterator<Item = ClipId>,
        how: Pasted,
        now: SystemTime,
    ) {
        if how == Pasted::Sent {
            for clip in clips {
                self.add(Due::Wipe(clip), 0, Duration::ZERO, now);
            }
        }
    }

    /// Call it when a feature has finished some work.
    pub fn used(&mut self, feature: &'static str, now: SystemTime) {
        self.add(Due::Release(feature), 0, IDLE_FOR, now);
    }

    fn add(&mut self, what: Due, change: i64, after: Duration, now: SystemTime) {
        self.items.retain(|item| item.what != what);
        self.items.push(Item {
            what,
            // A delay past the end of time is due at once, which errs towards
            // clearing.
            at: now.checked_add(after).unwrap_or(now),
            after,
            change,
        });
    }

    /// How long until something is due. `None` when the app needs no timer.
    pub fn next(&mut self, now: SystemTime) -> Option<Duration> {
        self.items.iter_mut().map(|item| item.settle(now)).min()
    }

    /// Takes off the list what is due. `change` is the clipboard's change number
    /// now: a clipboard that was written since is left alone.
    pub fn take(&mut self, now: SystemTime, change: i64) -> Vec<Due> {
        let mut due = Vec::new();
        self.items.retain_mut(|item| {
            if !item.settle(now).is_zero() {
                return true;
            }
            // 0 is a number that could not be read, so it matches nothing.
            let same = change != 0 && item.change == change;
            if item.what != Due::ClearClipboard || same {
                due.push(item.what);
            }
            false
        });
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    const HOUR: Duration = Duration::from_secs(3600);

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_000_000 + secs)
    }

    fn secs(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    #[test]
    fn no_timer_without_need() {
        let mut timers = Timers::default();
        assert_eq!(timers.next(at(0)), None);
        timers.used("ocr", at(0));
        timers.clear_clipboard(5, secs(30), at(0));
        assert_eq!(timers.next(at(10)), Some(secs(20)));
        assert_eq!(timers.take(at(30), 5), [Due::ClearClipboard]);
        assert_eq!(timers.next(at(30)), Some(secs(90)));
        assert_eq!(timers.take(at(120), 5), [Due::Release("ocr")]);
        assert_eq!(timers.next(at(120)), None);
    }

    #[test]
    fn newer_clipboard_is_left_alone() {
        let mut timers = Timers::default();
        timers.clear_clipboard(5, secs(30), at(0));
        assert_eq!(timers.take(at(30), 6), []);
        assert_eq!(timers.next(at(30)), None);
    }

    #[test]
    fn a_later_copy_drops_the_clearing() {
        let mut timers = Timers::default();
        timers.used("ocr", at(0));
        timers.clear_clipboard(5, secs(30), at(0));
        timers.drop_clearing();
        assert_eq!(timers.take(at(30), 5), []);
        assert_eq!(timers.next(at(30)), Some(secs(90)));
    }

    #[test]
    fn an_unknown_number_clears_nothing() {
        let mut timers = Timers::default();
        timers.clear_clipboard(0, secs(30), at(0));
        assert_eq!(timers.take(at(30), 0), []);
    }

    #[test]
    fn the_latest_copy_and_use_count() {
        let mut timers = Timers::default();
        timers.clear_clipboard(5, secs(30), at(0));
        timers.clear_clipboard(6, secs(30), at(20));
        timers.used("ocr", at(0));
        timers.used("ocr", at(100));
        // Were the first clearing still there, this would run it.
        assert_eq!(timers.take(at(30), 5), []);
        assert_eq!(timers.take(at(120), 6), [Due::ClearClipboard]);
        assert_eq!(timers.take(at(220), 6), [Due::Release("ocr")]);
    }

    #[test]
    fn wipe_happens_after_sleep() {
        let mut timers = Timers::default();
        timers.clear_clipboard(5, secs(30), at(0));
        let woke = at(0) + HOUR;
        assert_eq!(timers.next(woke), Some(Duration::ZERO));
        assert_eq!(timers.take(woke, 5), [Due::ClearClipboard]);
    }

    #[test]
    fn a_clock_set_back_does_not_hold_anything_up() {
        let mut timers = Timers::default();
        timers.clear_clipboard(5, secs(30), at(0) + HOUR);
        assert_eq!(timers.next(at(0)), Some(secs(30)));
        assert_eq!(timers.take(at(0), 5), []);
        assert_eq!(timers.take(at(30), 5), [Due::ClearClipboard]);
    }

    #[test]
    fn asking_for_the_next_one_is_enough_after_a_clock_set_back() {
        let mut timers = Timers::default();
        timers.clear_clipboard(5, secs(30), at(0) + HOUR);
        assert_eq!(timers.next(at(0)), Some(secs(30)));
        assert_eq!(timers.next(at(20)), Some(secs(10)));
    }

    #[test]
    fn only_copied_clip_is_not_wiped_yet() {
        let mut timers = Timers::default();
        let clips = [ClipId(1), ClipId(2)];
        timers.pasted(
            clips,
            Pasted::OnlyCopied(hoardling_sys::Blocked::NoTarget),
            at(0),
        );
        assert_eq!(timers.next(at(0)), None);
        timers.pasted(clips, Pasted::Sent, at(0));
        timers.pasted(clips, Pasted::Sent, at(0));
        assert_eq!(timers.next(at(0)), Some(Duration::ZERO));
        // Also when the clock went back in between.
        let due = timers.take(at(0) - HOUR, 9);
        assert_eq!(due, clips.map(Due::Wipe));
    }

    #[test]
    fn skip_next_skips_one() {
        let mut timers = Timers::default();
        assert!(!timers.skips_copy(at(0)));
        timers.skip_next(at(0));
        assert!(timers.skips_copy(at(59)));
        assert!(!timers.skips_copy(at(59)));
        assert_eq!(timers.next(at(59)), None);

        timers.skip_next(at(100));
        assert_eq!(timers.take(at(160), 0), [Due::SkipEnded]);
        assert!(!timers.skips_copy(at(160)));

        timers.skip_next(at(200));
        assert!(!timers.skips_copy(at(260)));
    }
}
