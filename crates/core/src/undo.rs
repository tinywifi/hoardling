use crate::ClipId;
use crate::expire::{UNPROTECTED, clips};
use crate::store::{Error, STEP_TIME, Store, ask_for_scrub, delete_in, now_ms, set_automerge};
use rusqlite::{Connection, Params, Transaction};
use std::ops::RangeInclusive;
use std::time::Instant;

/// How long a delete can be undone.
pub const UNDO_MS: i64 = 10 * 60 * 1000;
const CLIPS_PER_STEP: u32 = 100;

impl Store {
    /// Takes the clips out of every list and search. For `UNDO_MS` they stay in
    /// the file and `undo_delete` brings them back.
    pub fn delete(&mut self, ids: &[ClipId]) -> Result<usize, Error> {
        let (tx, step) = self.begin_delete()?;
        let mut deleted = 0;
        {
            let mut stmt = tx.prepare_cached(
                "UPDATE clips SET deleted_at = ?2 WHERE id = ?1 AND deleted_at IS NULL",
            )?;
            for id in ids {
                deleted += stmt.execute([id.0, step])?;
            }
        }
        tx.commit()?;
        Ok(deleted)
    }

    /// Deletes every clip that the limits could remove, as one step for an undo.
    /// Clips that are kept, pinned, in a group or have a hotkey stay.
    pub fn clear_history(&mut self) -> Result<usize, Error> {
        let (tx, step) = self.begin_delete()?;
        let deleted = tx
            .prepare_cached(&format!(
                "UPDATE clips SET deleted_at = ?1 WHERE {UNPROTECTED}"
            ))?
            .execute([step])?;
        tx.commit()?;
        Ok(deleted)
    }

    /// Brings back what the last delete removed and returns how many clips that
    /// were, which is 0 for an empty group. Called again, it undoes the delete
    /// before that one. None means that there is nothing to undo.
    pub fn undo_delete(&mut self) -> Result<Option<usize>, Error> {
        let span = undo_span(now_ms(), self.undo_ended);
        let tx = self.begin()?;
        let Some(step) = last_step(&tx, &span)? else {
            return Ok(None);
        };
        // After a wrong clock the group around it can still be deleted. A group
        // would be out of sight in there, and a clip would go on counting as
        // protected until the purge.
        take_out_of_groups(&tx, "deleted_at = ?1", "deleted_at <> ?1", [step])?;
        tx.prepare_cached("UPDATE clip_groups SET deleted_at = NULL WHERE deleted_at = ?1")?
            .execute([step])?;
        let restored = tx
            .prepare_cached("UPDATE clips SET deleted_at = NULL WHERE deleted_at = ?1")?
            .execute([step])?;
        tx.commit()?;
        Ok(Some(restored))
    }

    /// Ends the undo for everything that is deleted by now, so that
    /// `purge_deleted` removes it as well. This is for the start, where it covers
    /// what earlier sessions deleted, and for a history that has to be gone when
    /// Hoardling quits.
    pub fn end_undo(&mut self) -> Result<(), Error> {
        let span = undo_span(now_ms(), self.undo_ended);
        if let Some(step) = last_step(&self.conn, &span)? {
            self.undo_ended = step;
        }
        Ok(())
    }

    /// Removes for good some of what can no longer be undone, oldest first, and
    /// returns whether there may be more; call it again until there is not. That
    /// is every delete more than `UNDO_MS` away from `now`. One in the future
    /// comes from a clock that was wrong, and would otherwise stay for as long.
    ///
    /// The store runs no timer, so call this at the start, after `end_undo`, and a
    /// little more than `UNDO_MS` after each delete. The write lock is held for
    /// short transactions only. Pause a few milliseconds between calls, so that a
    /// waiting `add` on another connection gets its turn.
    ///
    /// The removed text stays in the file until `compact` has run. Start that
    /// after the last step, because it goes through the whole search index.
    pub fn purge_deleted(&mut self, now: i64) -> Result<bool, Error> {
        let span = undo_span(now, self.undo_ended);
        let tx = self.begin()?;
        // Picked with the lock held, so none of them can have come back since.
        let mut doomed = waiting(&tx, "deleted_at < ?1", *span.start())?;
        if doomed.is_empty() {
            doomed = waiting(&tx, "deleted_at > ?1", *span.end())?;
        }
        if doomed.is_empty() {
            purge_groups(&tx, &span)?;
            set_automerge(&tx, true)?;
            tx.commit()?;
            return Ok(false);
        }
        // FTS5 counts a deleted row like a written page and would merge a good
        // part of the index at every step.
        set_automerge(&tx, false)?;
        let started = Instant::now();
        for id in doomed {
            delete_in(&tx, &[id])?;
            if started.elapsed() >= STEP_TIME {
                break;
            }
        }
        tx.commit()?;
        Ok(true)
    }

    // A delete is known by its time, so two of them may not share one.
    pub(crate) fn begin_delete(&mut self) -> Result<(Transaction<'_>, i64), Error> {
        let now = now_ms();
        let span = undo_span(now, self.undo_ended);
        let tx = self.begin()?;
        let after_last = last_step(&tx, &span)?.map_or(now, |step| step + 1);
        Ok((tx, after_last.max(now).max(*span.start())))
    }
}

// The deletes that an undo may take. The purge takes all others, so an undo
// never finds one that is half gone. `ended` is the last that was given up.
fn undo_span(now: i64, ended: i64) -> RangeInclusive<i64> {
    let start = now.saturating_sub(UNDO_MS);
    let end = now.saturating_add(UNDO_MS);
    // Further ahead than that, the clock has been set back in the meantime, and
    // new deletes would count as given up too.
    if ended < end {
        start.max(ended + 1)..=end
    } else {
        start..=end
    }
}

fn last_step(conn: &Connection, span: &RangeInclusive<i64>) -> rusqlite::Result<Option<i64>> {
    conn.prepare_cached(
        "SELECT MAX(step) FROM (
            SELECT MAX(deleted_at) AS step FROM clips WHERE deleted_at >= ?1 AND deleted_at <= ?2
            UNION ALL SELECT MAX(deleted_at) FROM clip_groups
            WHERE deleted_at >= ?1 AND deleted_at <= ?2)",
    )?
    .query_row([span.start(), span.end()], |r| r.get(0))
}

fn waiting(conn: &Connection, when: &str, at: i64) -> rusqlite::Result<Vec<ClipId>> {
    clips(
        conn,
        &format!("{when} ORDER BY deleted_at LIMIT {CLIPS_PER_STEP}"),
        at,
    )
}

// Only runs once their clips are gone, except for those that an undo may still
// bring back.
fn purge_groups(conn: &Connection, span: &RangeInclusive<i64>) -> rusqlite::Result<()> {
    let due = "deleted_at < ?1 OR deleted_at > ?2";
    let span = [*span.start(), *span.end()];
    take_out_of_groups(conn, "TRUE", due, span)?;
    let removed = conn
        .prepare_cached(&format!("DELETE FROM clip_groups WHERE {due}"))?
        .execute(span)?;
    if removed > 0 {
        ask_for_scrub(conn)?;
    }
    Ok(())
}

// Without the mark "keep" the next expiry would remove what the group protected.
fn take_out_of_groups(
    conn: &Connection,
    what: &str,
    groups: &str,
    params: impl Params + Copy,
) -> rusqlite::Result<()> {
    for (change, group) in [
        ("clips SET group_id = NULL, keep = 1", "group_id"),
        ("clip_groups SET parent = NULL", "parent"),
    ] {
        conn.prepare_cached(&format!(
            "UPDATE {change} WHERE {what}
             AND {group} IN (SELECT id FROM clip_groups WHERE {groups})"
        ))?
        .execute(params)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clock_set_back_far_gives_new_deletes_their_undo() {
        let (now, hour) = (1_800_000_000_000, 3_600_000);
        assert_eq!(*undo_span(now, i64::MIN).start(), now - UNDO_MS);
        assert_eq!(*undo_span(now, now - hour).start(), now - UNDO_MS);
        assert_eq!(*undo_span(now, now + 1000).start(), now + 1001);
        assert_eq!(*undo_span(now, now + hour).start(), now - UNDO_MS);
        assert_eq!(*undo_span(i64::MAX, i64::MAX).end(), i64::MAX);
    }
}
