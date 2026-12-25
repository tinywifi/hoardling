use std::time::{Duration, Instant};

/// Between two steps, so that another program that waits for the file gets its turn.
const PAUSE: Duration = Duration::from_millis(5);
/// A chore that takes longer than this mostly waits for another program to let go of the file.
const PATIENCE: Duration = Duration::from_secs(60);
const LATER: Duration = Duration::from_secs(300);
/// Getting a single clip out of the file rewrites the whole search index. This is also how often
/// clips that got too old are looked for while nothing else happens.
const HOUR: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chore {
    /// Removes clips over the limits.
    Expire,
    /// Gets what was deleted out of the file.
    Compact,
}

/// Which clean-up step the history needs next, and when. It never expires clips while a compaction
/// is under way.
pub struct Tidy {
    idle: Duration,
    has_age_limit: bool,
    chore: Chore,
    due: Option<Instant>,
    /// When the chore that is under way was begun.
    began: Option<Instant>,
    last_compacted: Instant,
    /// Whether clips were added since the limits were last applied.
    unchecked: bool,
    failed: bool,
}

impl Tidy {
    /// Begins with what an earlier run may have left behind.
    pub fn new(idle: Duration, has_age_limit: bool, now: Instant) -> Tidy {
        Tidy {
            idle,
            has_age_limit,
            chore: Chore::Compact,
            due: Some(now),
            began: Some(now),
            last_compacted: now,
            unchecked: true,
            failed: false,
        }
    }

    pub fn chore(&self) -> Chore {
        self.chore
    }

    /// `None` when nothing is left to do until something changes.
    pub fn due(&self) -> Option<Instant> {
        self.due.filter(|_| !self.failed)
    }

    pub fn clips_deleted(&mut self, now: Instant) {
        self.chore = Chore::Compact;
        self.began = Some(now);
        self.due = Some(now);
    }

    pub fn clip_added(&mut self, now: Instant) {
        self.apply_limits(now + self.idle);
    }

    pub fn apply_limits(&mut self, at: Instant) {
        self.unchecked = true;
        if self.began.is_none() {
            self.chore = Chore::Expire;
            self.due = Some(at);
        }
    }

    /// They count after a while without a job, as after a copy. So a number that the person mistyped
    /// and corrects right away removes nothing.
    pub fn limits_changed(&mut self, has_age_limit: bool, now: Instant) {
        self.has_age_limit = has_age_limit;
        if self.chore == Chore::Expire {
            self.began = None;
        }
        self.apply_limits(now + self.idle);
    }

    /// The history is in use, so what has not begun can wait.
    pub fn disturbed(&mut self, now: Instant) {
        if self.began.is_none() {
            self.due = self.due.map(|due| due.max(now + self.idle));
        }
    }

    /// `left` says whether the chore needs another step.
    pub fn step_done(&mut self, left: bool, now: Instant) {
        let began = *self.began.get_or_insert(now);
        if left && now - began >= PATIENCE {
            return self.try_later(now);
        }
        if left {
            self.due = Some(now + PAUSE);
            return;
        }
        self.began = None;
        match self.chore {
            Chore::Expire => {
                self.unchecked = false;
                self.chore = Chore::Compact;
                self.due = Some(now.max(self.last_compacted + HOUR));
            }
            Chore::Compact => {
                self.last_compacted = now;
                self.chore = Chore::Expire;
                self.due = if self.unchecked {
                    Some(now + self.idle)
                } else {
                    self.has_age_limit.then_some(now + HOUR)
                };
            }
        }
    }

    /// For a file that another program has locked.
    // shortcut: `compact` does not tell a lock from more work, so only one that takes long ends up
    // here. Call it at once when `compact` says so.
    pub fn try_later(&mut self, now: Instant) {
        self.began = Some(now + LATER);
        self.due = self.began;
    }

    /// No more steps until the next start: a file that is damaged or read-only stays that way.
    pub fn give_up(&mut self) {
        self.failed = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDLE: Duration = Duration::from_secs(30);

    fn tidy(has_age_limit: bool) -> (Tidy, Instant) {
        let start = Instant::now();
        (Tidy::new(IDLE, has_age_limit, start), start)
    }

    fn next(tidy: &Tidy, start: Instant) -> Option<(Chore, Duration)> {
        Some((tidy.chore(), tidy.due()? - start))
    }

    #[test]
    fn a_start_finishes_the_last_clean_up_and_then_rests() {
        let (mut tidy, start) = tidy(false);
        assert_eq!(next(&tidy, start), Some((Chore::Compact, Duration::ZERO)));
        tidy.disturbed(start);
        tidy.step_done(true, start);
        assert_eq!(next(&tidy, start), Some((Chore::Compact, PAUSE)));
        tidy.step_done(false, start);
        assert_eq!(next(&tidy, start), Some((Chore::Expire, IDLE)));

        tidy.step_done(true, start + IDLE);
        let paused = Some((Chore::Expire, IDLE + PAUSE));
        assert_eq!(next(&tidy, start), paused);
        tidy.step_done(false, start + IDLE);
        assert_eq!(next(&tidy, start), Some((Chore::Compact, HOUR)));
        tidy.step_done(false, start + HOUR);
        assert_eq!(next(&tidy, start), None);
        tidy.disturbed(start + HOUR);
        assert_eq!(next(&tidy, start), None);
    }

    #[test]
    fn clips_get_too_old_while_nothing_happens() {
        let (mut tidy, start) = tidy(true);
        tidy.step_done(false, start);
        tidy.step_done(false, start + IDLE);
        tidy.step_done(false, start + HOUR);
        assert_eq!(next(&tidy, start), Some((Chore::Expire, 2 * HOUR)));
        tidy.step_done(false, start + 2 * HOUR);
        assert_eq!(next(&tidy, start), Some((Chore::Compact, 2 * HOUR)));
    }

    #[test]
    fn a_delete_does_not_wait() {
        let (mut tidy, start) = tidy(false);
        tidy.step_done(false, start);
        tidy.clips_deleted(start);
        assert_eq!(next(&tidy, start), Some((Chore::Compact, Duration::ZERO)));
        // Also not for copies and searches that go on, and clips expire only afterwards.
        tidy.step_done(true, start);
        tidy.clip_added(start);
        tidy.apply_limits(start);
        tidy.disturbed(start);
        assert_eq!(next(&tidy, start), Some((Chore::Compact, PAUSE)));
        tidy.step_done(false, start);
        assert_eq!(next(&tidy, start), Some((Chore::Expire, IDLE)));
    }

    #[test]
    fn copies_are_checked_once_it_is_quiet() {
        let (mut tidy, start) = tidy(false);
        tidy.step_done(false, start);
        tidy.step_done(false, start);
        tidy.clip_added(start + IDLE);
        assert_eq!(next(&tidy, start), Some((Chore::Expire, 2 * IDLE)));
        tidy.disturbed(start + 2 * IDLE);
        assert_eq!(next(&tidy, start), Some((Chore::Expire, 3 * IDLE)));
        tidy.apply_limits(start + 2 * IDLE);
        assert_eq!(next(&tidy, start), Some((Chore::Expire, 2 * IDLE)));
    }

    #[test]
    fn a_locked_file_is_left_alone_for_a_while() {
        let (mut tidy, start) = tidy(false);
        tidy.step_done(true, start + PATIENCE);
        let later = PATIENCE + LATER;
        assert_eq!(next(&tidy, start), Some((Chore::Compact, later)));
        tidy.step_done(true, start + later);
        assert_eq!(next(&tidy, start), Some((Chore::Compact, later + PAUSE)));
    }

    #[test]
    fn changed_limits_wait_for_a_quiet_moment() {
        let (mut tidy, start) = tidy(false);
        tidy.step_done(false, start);
        tidy.step_done(false, start);
        // In the middle of the clean-up by the old ones.
        tidy.apply_limits(start);
        tidy.step_done(true, start);
        tidy.limits_changed(true, start);
        assert_eq!(next(&tidy, start), Some((Chore::Expire, IDLE)));
        tidy.step_done(false, start + IDLE);
        tidy.step_done(false, start + HOUR);
        assert_eq!(next(&tidy, start), Some((Chore::Expire, 2 * HOUR)));

        // What was deleted leaves the file first.
        tidy.clips_deleted(start + HOUR);
        tidy.limits_changed(false, start + HOUR);
        assert_eq!(next(&tidy, start), Some((Chore::Compact, HOUR)));
    }

    #[test]
    fn nothing_follows_an_error() {
        let (mut tidy, start) = tidy(true);
        tidy.give_up();
        assert_eq!(tidy.due(), None);
        tidy.clips_deleted(start);
        tidy.clip_added(start);
        assert_eq!(tidy.due(), None);
    }
}
