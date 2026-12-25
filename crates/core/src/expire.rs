use crate::ClipId;
use crate::store::{Error, STEP_TIME, Store, delete_in};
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
    pub fn set_keep(&mut self, id: ClipId, keep: bool) -> Result<(), Error> {
        self.conn
            .prepare_cached("UPDATE clips SET keep = ?2 WHERE id = ?1 AND deleted_at IS NULL")?
            .execute(params![id.0, keep])?;
        Ok(())
    }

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
    /// until it has returned false.
    pub fn expire(&mut self, rule: &Expiry, now: i64) -> Result<bool, Error> {
        self.background_step(|store| store.expire_step(rule, now))
    }

    fn expire_step(&self, rule: &Expiry, now: i64) -> Result<bool, Error> {
        // These go first, or they would count toward the limit on the number.
        if self.next_expiry()?.is_some_and(|at| at <= now) {
            let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
            // Picked with the lock held, so none has got more time since. Clips
            // that are waiting for an undo go as well.
            delete_for_a_step(&tx, "expires_at <= ?1 ORDER BY expires_at", now)?;
            tx.commit()?;
            return Ok(true);
        }

        let cutoff = rule.max_age_days.map_or(i64::MIN, |days| {
            now.saturating_sub(i64::from(days).saturating_mul(DAY_MS))
        });
        // This can take a while in a long history, so it runs before the lock.
        let doomed: Vec<(i64, i64)> = self
            .conn
            .prepare_cached(&format!(
                "SELECT id, seq FROM clips
                 WHERE {UNPROTECTED} AND (used_at < ?1 OR (?2 IS NOT NULL AND seq <=
                     (SELECT seq FROM clips WHERE {UNPROTECTED}
                      ORDER BY seq DESC LIMIT 1 OFFSET ?2)))
                 ORDER BY seq LIMIT ?3"
            ))?
            .query_map(params![cutoff, rule.max_clips, CLIPS_PER_STEP], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<Result<_, _>>()?;
        if doomed.is_empty() {
            return Ok(false);
        }

        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let started = Instant::now();
        let mut left = doomed.len() == CLIPS_PER_STEP as usize;
        for (id, seq) in doomed {
            if started.elapsed() >= STEP_TIME {
                left = true;
                break;
            }
            // It may have been used or protected since it was picked.
            let unchanged: bool = tx
                .prepare_cached(&format!(
                    "SELECT EXISTS (SELECT 1 FROM clips
                     WHERE id = ?1 AND seq = ?2 AND {UNPROTECTED})"
                ))?
                .query_row([id, seq], |r| r.get(0))?;
            if unchanged {
                delete_in(&tx, &[ClipId(id)])?;
            }
        }
        tx.commit()?;
        Ok(left)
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

// Deletes the first of these clips until the time for one step is up, and
// returns whether there were any.
pub(crate) fn delete_for_a_step(tx: &Connection, which: &str, at: i64) -> rusqlite::Result<bool> {
    let doomed: Vec<ClipId> = tx
        .prepare_cached(&format!(
            "SELECT id FROM clips WHERE {which} LIMIT {CLIPS_PER_STEP}"
        ))?
        .query_map([at], |r| r.get(0).map(ClipId))?
        .collect::<Result<_, _>>()?;
    let started = Instant::now();
    for id in &doomed {
        delete_in(tx, &[*id])?;
        if started.elapsed() >= STEP_TIME {
            break;
        }
    }
    Ok(!doomed.is_empty())
}
