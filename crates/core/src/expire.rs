use crate::ClipId;
use crate::store::{Error, STEP_TIME, Store, delete_in, is_damage, may_be_the_index};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use std::time::Instant;

const DAY_MS: i64 = 86_400_000;
const CLIPS_PER_STEP: u32 = 100;
// Clips that nothing protects from the limits.
pub(crate) const UNPROTECTED: &str =
    "deleted_at IS NULL AND keep = 0 AND pin IS NULL AND group_id IS NULL AND hotkey IS NULL";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Expiry {
    pub max_clips: Option<u32>,
    pub max_age_days: Option<u32>,
}

impl Store {
    /// Removes some clips for good and returns whether there may be more; call it
    /// again until there are not. First go those whose own time has come, whatever
    /// protects them, then those over the limits, oldest first. Clips that are
    /// kept, pinned, in a group or have a hotkey are neither removed nor counted
    /// by a limit.
    ///
    /// The write lock is held for short transactions only. As with `compact`, pause
    /// 5 ms between calls, and take true as well to mean that another connection
    /// held the lock.
    ///
    /// The removed text stays in the file until `compact` has run. If a clip had a
    /// time of its own, which `next_expiry` tells beforehand, start that as soon
    /// as this has returned false: such clips are often secrets. It rewrites the
    /// whole search index even for one clip, so after the limits start it at most
    /// once an hour and never after each copy, and do not call `expire` again
    /// until it is done. After an error stop, as with `compact`.
    pub fn expire(&mut self, rule: &Expiry, now: i64) -> Result<bool, Error> {
        let left = self.background_step(|store| {
            // These go first, or they would count toward the limit on the number.
            // Clips that are waiting for an undo go as well.
            if store.remove_where("expires_at", "<=", now)? {
                return Ok(true);
            }
            // This can take a while in a long history, so it runs before the lock.
            let doomed = store.doomed(rule, now)?;
            store.remove_over_limits(&doomed)
        })?;
        Ok(left.unwrap_or(true))
    }

    fn doomed(&self, rule: &Expiry, now: i64) -> rusqlite::Result<Vec<Doomed>> {
        let cutoff = rule.max_age_days.map_or(i64::MIN, |days| {
            now.saturating_sub(i64::from(days).saturating_mul(DAY_MS))
        });
        self.conn
            .prepare_cached(&format!(
                "SELECT id, used_at FROM clips
                 WHERE {UNPROTECTED} AND (used_at < ?1 OR (?2 IS NOT NULL AND seq <=
                     (SELECT seq FROM clips WHERE {UNPROTECTED}
                      ORDER BY seq DESC LIMIT 1 OFFSET ?2)))
                 ORDER BY seq LIMIT ?3"
            ))?
            .query_map(params![cutoff, rule.max_clips, CLIPS_PER_STEP], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect()
    }

    fn remove_over_limits(&self, doomed: &[Doomed]) -> Result<bool, Error> {
        // Its `seq` does not tell that it was used: on top a clip keeps it.
        self.remove(doomed, &format!("used_at = ?2 AND {UNPROTECTED}"))
    }

    // Removes some of the clips whose time in `column` is over the limit, the
    // earliest first. Returns whether there may be more to remove.
    pub(crate) fn remove_where(&self, column: &str, over: &str, limit: i64) -> Result<bool, Error> {
        let doomed = self
            .conn
            .prepare_cached(&format!(
                "SELECT id, ?1 FROM clips WHERE {column} {over} ?1 ORDER BY {column} LIMIT ?2"
            ))?
            .query_map([limit, CLIPS_PER_STEP.into()], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<Result<Vec<Doomed>, _>>()?;
        self.remove(&doomed, &format!("{column} {over} ?2"))
    }

    // `still` is the condition under which a clip has to go, with its value as
    // ?2. Returns whether there may be more to remove.
    fn remove(&self, doomed: &[Doomed], still: &str) -> Result<bool, Error> {
        if doomed.is_empty() {
            return Ok(false);
        }
        // Not with `write`: its second run could be out of time before it comes to
        // the clip that stopped the first, and then the index gets the blame.
        let all_at_once = || {
            let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
            let started = Instant::now();
            let mut left = doomed.iter();
            while started.elapsed() < STEP_TIME
                && let Some(clip) = left.next()
            {
                remove_unchanged(&tx, *clip, still)?;
            }
            tx.commit()?;
            Ok(left.len() == 0)
        };
        let full = doomed.len() == CLIPS_PER_STEP as usize;
        if let Some(in_time) = self.past(may_be_the_index, all_at_once())? {
            return Ok(!in_time || full);
        }
        // One of them lies on a damaged page and cannot be removed. The others
        // can, each on its own. The first step that removes none is the last.
        // shortcut: 100 such clips at the old end stop all expiry. A file with
        // that much damage is better set aside.
        let mut stuck = 0;
        for clip in doomed {
            match self.write(|tx| Ok(remove_unchanged(tx, *clip, still)?)) {
                Err(Error::Db(e)) if self.go_on_after(&e, is_damage) => stuck += 1,
                done => done?,
            }
        }
        Ok(full && stuck < doomed.len())
    }

    /// When the next clip expires on its own, so that a timer for `expire` is
    /// only needed if there is one.
    pub fn next_expiry(&self) -> Result<Option<i64>, Error> {
        Ok(self
            .conn
            .prepare_cached("SELECT MIN(expires_at) FROM clips WHERE expires_at IS NOT NULL")?
            .query_row([], |r| r.get(0))?)
    }
}

// The id of a clip, and the value it was picked for.
type Doomed = (i64, i64);

fn remove_unchanged(conn: &Connection, (id, value): Doomed, still: &str) -> rusqlite::Result<()> {
    // It may have been used, protected or brought back since it was picked.
    let unchanged: bool = conn
        .prepare_cached(&format!(
            "SELECT EXISTS (SELECT 1 FROM clips WHERE id = ?1 AND {still})"
        ))?
        .query_row([id, value], |r| r.get(0))?;
    if unchanged {
        delete_in(conn, &[ClipId(id)])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Capture, Format, Origin, Pin};
    use rusqlite::hooks::Action;
    use std::collections::HashSet;
    use std::thread::sleep;

    fn store_with(clips: i64) -> Store {
        let mut store = Store::in_memory().unwrap();
        for i in 1..=clips {
            let formats = vec![Format {
                name: "text/plain".into(),
                data: format!("clip {i}").into(),
            }];
            let clip = Capture {
                formats,
                source_app: None,
                at: i,
                origin: Origin::default(),
            };
            store.add(&clip).unwrap();
        }
        store
    }

    const KEEP_ONE: Expiry = Expiry {
        max_clips: Some(1),
        max_age_days: None,
    };

    #[test]
    fn a_slow_moment_does_not_cost_the_index() {
        let mut store = store_with(20);
        // As if clip 10 was on a damaged page.
        store
            .conn
            .execute_batch(
                "CREATE TRIGGER damaged BEFORE DELETE ON clips WHEN OLD.id = 10
                 BEGIN SELECT RAISE(ABORT, 'no'); END",
            )
            .unwrap();
        let mut seen = HashSet::new();
        let slow_the_second_time = move |_: Action, _: &str, table: &str, id: i64| {
            if table == "clips" && !seen.insert(id) {
                sleep(STEP_TIME);
            }
        };
        store.conn.update_hook(Some(slow_the_second_time)).unwrap();
        let doomed = store.doomed(&KEEP_ONE, 0).unwrap();
        let _ = store.remove_over_limits(&doomed);
        assert!(store.index_is_whole().unwrap());
    }

    #[test]
    fn a_clip_kept_or_used_after_it_was_picked_stays() {
        let mut store = store_with(5);
        let doomed = store.doomed(&KEEP_ONE, 0).unwrap();
        assert_eq!(doomed.len(), 4);
        // Another connection can do this before the lock is taken.
        store.set_keep(&[ClipId(2)], true).unwrap();
        store.touch(ClipId(3), 6).unwrap();
        store.set_pin(&[ClipId(4)], Some(Pin::Top)).unwrap();

        // It says that there is more when the machine was too busy for all of it.
        while store.remove_over_limits(&doomed).unwrap() {}
        let left: Vec<i64> = store
            .recent(10, None)
            .unwrap()
            .iter()
            .map(|r| r.id.0)
            .collect();
        assert_eq!(left, [3, 5, 4, 2]);

        // The same for a purge, when an undo came first.
        while store.remove(&[(5, 100)], "deleted_at < ?2").unwrap() {}
        assert!(store.row(ClipId(5)).unwrap().is_some());
    }

    // Such a clip keeps its place in the list.
    #[test]
    fn a_clip_on_top_that_was_used_after_it_was_picked_stays() {
        let mut store = store_with(1);
        let by_age = Expiry {
            max_clips: None,
            max_age_days: Some(1),
        };
        let doomed = store.doomed(&by_age, DAY_MS + 2).unwrap();
        assert_eq!(doomed.len(), 1);
        store.touch(ClipId(1), DAY_MS + 2).unwrap();
        while store.remove_over_limits(&doomed).unwrap() {}
        assert!(store.row(ClipId(1)).unwrap().is_some());
    }
}
