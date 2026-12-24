use crate::ClipId;
use crate::store::{Error, Store, delete_in};
use rusqlite::{TransactionBehavior, params};

const DAY_MS: i64 = 86_400_000;
// Clips that nothing protects from the limits.
const UNPROTECTED: &str =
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

    /// Removes clips over the limits and returns how many went. Clips that
    /// are kept, pinned, in a group or have a hotkey are neither removed nor
    /// counted.
    pub fn expire(&mut self, rule: &Expiry, now: i64) -> Result<usize, Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut doomed: Vec<ClipId> = Vec::new();
        if let Some(days) = rule.max_age_days {
            let cutoff = now.saturating_sub(i64::from(days).saturating_mul(DAY_MS));
            let mut stmt = tx.prepare_cached(&format!(
                "SELECT id FROM clips WHERE {UNPROTECTED} AND used_at < ?1"
            ))?;
            let ids = stmt.query_map([cutoff], |r| r.get(0).map(ClipId))?;
            doomed.extend(ids.collect::<Result<Vec<_>, _>>()?);
        }
        if let Some(max) = rule.max_clips {
            let mut stmt = tx.prepare_cached(&format!(
                "SELECT id FROM clips WHERE {UNPROTECTED} ORDER BY seq DESC LIMIT -1 OFFSET ?1"
            ))?;
            let ids = stmt.query_map([max], |r| r.get(0).map(ClipId))?;
            doomed.extend(ids.collect::<Result<Vec<_>, _>>()?);
        }
        doomed.sort();
        doomed.dedup();
        let removed = delete_in(&tx, &doomed)?;
        tx.commit()?;
        if removed > 0 {
            self.release_pages(crate::store::FREE_PAGES_PER_DELETE)?;
        }
        Ok(removed)
    }
}
