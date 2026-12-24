use crate::ClipId;
use crate::store::{Error, Store, delete_in};
use rusqlite::{Connection, params};

const DAY_MS: i64 = 86_400_000;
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

    /// Removes clips for good and returns how many went: first those whose own
    /// time has come, then those over the limits. Clips that are kept, pinned,
    /// in a group or have a hotkey are neither counted nor removed by a limit.
    pub fn expire(&mut self, rule: &Expiry, now: i64) -> Result<usize, Error> {
        let tx = self.begin()?;
        // This includes clips that are waiting for an undo.
        let expired = clips(&tx, "expires_at <= ?1", now)?;
        let mut removed = delete_in(&tx, &expired)?;
        let mut doomed: Vec<ClipId> = Vec::new();
        if let Some(days) = rule.max_age_days {
            let cutoff = now.saturating_sub(i64::from(days).saturating_mul(DAY_MS));
            doomed.extend(clips(
                &tx,
                &format!("{UNPROTECTED} AND used_at < ?1"),
                cutoff,
            )?);
        }
        if let Some(max) = rule.max_clips {
            let over = format!("{UNPROTECTED} ORDER BY seq DESC LIMIT -1 OFFSET ?1");
            doomed.extend(clips(&tx, &over, max.into())?);
        }
        doomed.sort();
        doomed.dedup();
        removed += delete_in(&tx, &doomed)?;
        tx.commit()?;
        if removed > 0 {
            self.release_pages(crate::store::FREE_PAGES_PER_DELETE)?;
        }
        Ok(removed)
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

pub(crate) fn clips(conn: &Connection, which: &str, value: i64) -> rusqlite::Result<Vec<ClipId>> {
    let mut stmt = conn.prepare_cached(&format!("SELECT id FROM clips WHERE {which}"))?;
    let ids = stmt.query_map([value], |r| r.get(0).map(ClipId))?;
    ids.collect()
}
