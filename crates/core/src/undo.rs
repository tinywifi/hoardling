use crate::ClipId;
use crate::expire::{UNPROTECTED, clips};
use crate::store::{Error, FREE_PAGES_PER_DELETE, Store, delete_in, now_ms};
use rusqlite::Connection;

/// How long a delete can be undone. `purge_deleted` has to be called with the
/// time this long ago, since the store runs no timer of its own.
pub const UNDO_MS: i64 = 10 * 60 * 1000;

impl Store {
    /// Takes the clips out of every list and search. Until `purge_deleted` they
    /// stay in the file and `undo_delete` brings them back.
    pub fn delete(&mut self, ids: &[ClipId]) -> Result<usize, Error> {
        let tx = self.begin()?;
        let step = next_step(&tx)?;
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
        let tx = self.begin()?;
        let step = next_step(&tx)?;
        let deleted = tx
            .prepare_cached(&format!(
                "UPDATE clips SET deleted_at = ?1 WHERE {UNPROTECTED}"
            ))?
            .execute([step])?;
        tx.commit()?;
        Ok(deleted)
    }

    /// Brings back what the last delete removed and returns how many clips that
    /// were. Called again, it undoes the delete before that one.
    pub fn undo_delete(&mut self) -> Result<usize, Error> {
        let tx = self.begin()?;
        let Some(step) = last_step(&tx)? else {
            return Ok(0);
        };
        tx.prepare_cached("UPDATE clip_groups SET deleted_at = NULL WHERE deleted_at = ?1")?
            .execute([step])?;
        let restored = tx
            .prepare_cached("UPDATE clips SET deleted_at = NULL WHERE deleted_at = ?1")?
            .execute([step])?;
        tx.commit()?;
        Ok(restored)
    }

    /// Removes for good what was deleted before this time, in Unix milliseconds,
    /// and returns how many clips went.
    pub fn purge_deleted(&mut self, before: i64) -> Result<usize, Error> {
        let tx = self.begin()?;
        let ids = clips(&tx, "deleted_at < ?1", before)?;
        let removed = delete_in(&tx, &ids)?;
        tx.prepare_cached("DELETE FROM clip_groups WHERE deleted_at < ?1")?
            .execute([before])?;
        tx.commit()?;
        if removed > 0 {
            self.release_pages(FREE_PAGES_PER_DELETE)?;
        }
        Ok(removed)
    }
}

// A step is known by the time of its delete, so two of them may not share one.
pub(crate) fn next_step(conn: &Connection) -> rusqlite::Result<i64> {
    let after_last = last_step(conn)?.map_or(0, |step| step + 1);
    Ok(now_ms().max(after_last))
}

fn last_step(conn: &Connection) -> rusqlite::Result<Option<i64>> {
    conn.prepare_cached(
        "SELECT MAX(step) FROM (
            SELECT MAX(deleted_at) AS step FROM clips WHERE deleted_at IS NOT NULL
            UNION ALL SELECT MAX(deleted_at) FROM clip_groups)",
    )?
    .query_row([], |r| r.get(0))
}
