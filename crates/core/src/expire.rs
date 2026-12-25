use crate::ClipId;
use crate::store::{Error, STEP_TIME, Store, delete_in};
use rusqlite::{Transaction, TransactionBehavior, params};
use std::time::Instant;

const DAY_MS: i64 = 86_400_000;
const CLIPS_PER_STEP: u32 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Expiry {
    pub max_clips: Option<u32>,
    pub max_age_days: Option<u32>,
}

impl Store {
    pub fn set_keep(&mut self, id: ClipId, keep: bool) -> Result<(), Error> {
        self.conn
            .prepare_cached("UPDATE clips SET keep = ?2 WHERE id = ?1")?
            .execute(params![id.0, keep])?;
        Ok(())
    }

    /// Removes some of the clips over the limits, oldest first, and returns
    /// whether there may be more; call it again until there are not. Kept clips
    /// are neither removed nor counted.
    ///
    /// The write lock is held for short transactions only. As with `compact`, pause
    /// 5 ms between calls, and take true as well to mean that another connection
    /// held the lock.
    ///
    /// The removed text stays in the file until `compact` has run. That rewrites
    /// the whole search index even for one clip, so start it at most once an hour
    /// after an expiry and never after each copy, and do not call `expire` again
    /// until it is done. After an error stop, as with `compact`.
    pub fn expire(&mut self, rule: &Expiry, now: i64) -> Result<bool, Error> {
        let left = self.background_step(|store| {
            store
                .expire_step(rule, now)
                .or_else(|e| store.note_index_damage(e).map(|()| true))
        })?;
        Ok(left.unwrap_or(true))
    }

    fn expire_step(&self, rule: &Expiry, now: i64) -> Result<bool, Error> {
        let cutoff = rule.max_age_days.map_or(i64::MIN, |days| {
            now.saturating_sub(i64::from(days).saturating_mul(DAY_MS))
        });
        // This can take a while in a long history, so it runs before the lock.
        let doomed: Vec<(i64, i64)> = self
            .conn
            .prepare_cached(
                "SELECT id, seq FROM clips
                 WHERE keep = 0 AND (used_at < ?1 OR (?2 IS NOT NULL AND seq <=
                     (SELECT seq FROM clips WHERE keep = 0 ORDER BY seq DESC LIMIT 1 OFFSET ?2)))
                 ORDER BY seq LIMIT ?3",
            )?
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
            // It may have been used or kept since it was picked.
            let unchanged: bool = tx
                .prepare_cached(
                    "SELECT EXISTS (SELECT 1 FROM clips WHERE id = ?1 AND seq = ?2 AND keep = 0)",
                )?
                .query_row([id, seq], |r| r.get(0))?;
            if unchanged {
                delete_in(&tx, &[ClipId(id)])?;
            }
        }
        tx.commit()?;
        Ok(left)
    }
}
