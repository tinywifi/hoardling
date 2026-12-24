use crate::ClipId;
use crate::search::fold;
use crate::store::{Error, FREE_PAGES_PER_DELETE, Store, delete_in};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use std::cmp::Reverse;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GroupId(pub i64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub id: GroupId,
    pub parent: Option<GroupId>,
    pub name: String,
    /// Clips in the group itself, without those in groups below it.
    pub clips: u32,
}

// Group ?1 and every group below it.
const BRANCH: &str = "WITH RECURSIVE branch(id) AS (
        SELECT ?1
        UNION SELECT g.id FROM clip_groups g JOIN branch ON g.parent = branch.id
    )";

impl Store {
    /// Every group comes right before the groups inside it. Groups beside each
    /// other are sorted by name.
    pub fn groups(&self) -> Result<Vec<Group>, Error> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT g.id, g.parent, g.name,
                    (SELECT COUNT(*) FROM clips c WHERE c.group_id = g.id)
             FROM clip_groups g",
        )?;
        let groups = stmt.query_map([], |r| {
            Ok(Group {
                id: GroupId(r.get(0)?),
                parent: r.get::<_, Option<i64>>(1)?.map(GroupId),
                name: r.get(2)?,
                clips: r.get(3)?,
            })
        })?;
        Ok(in_tree_order(groups.collect::<Result<_, _>>()?))
    }

    pub fn add_group(&mut self, parent: Option<GroupId>, name: &str) -> Result<GroupId, Error> {
        let name = group_name(name)?;
        let tx = self.begin()?;
        if let Some(parent) = parent {
            need_group(&tx, parent)?;
        }
        let id = insert_group(&tx, parent, name)?;
        tx.commit()?;
        Ok(id)
    }

    /// Finds the group at the end of a path of names, and creates what is
    /// missing on the way. Blank names are left out.
    pub fn group_at(&mut self, path: &[String]) -> Result<Option<GroupId>, Error> {
        let tx = self.begin()?;
        let mut at = None;
        for name in path.iter().filter_map(|n| group_name(n).ok()) {
            let found = tx
                .prepare_cached(
                    "SELECT id FROM clip_groups WHERE parent IS ?1 AND name = ?2 ORDER BY id",
                )?
                .query_row(params![at.map(|g: GroupId| g.0), name], |r| r.get(0))
                .optional()?;
            at = Some(match found {
                Some(id) => GroupId(id),
                None => insert_group(&tx, at, name)?,
            });
        }
        tx.commit()?;
        Ok(at)
    }

    pub fn rename_group(&mut self, id: GroupId, name: &str) -> Result<(), Error> {
        let name = group_name(name)?;
        let changed = self
            .conn
            .prepare_cached("UPDATE clip_groups SET name = ?2 WHERE id = ?1")?
            .execute(params![id.0, name])?;
        if changed == 0 {
            return Err(Error::Missing);
        }
        Ok(())
    }

    /// Fails with `GroupLoop` when `parent` is the group itself or inside it.
    pub fn move_group(&mut self, id: GroupId, parent: Option<GroupId>) -> Result<(), Error> {
        let tx = self.begin()?;
        need_group(&tx, id)?;
        if let Some(parent) = parent {
            need_group(&tx, parent)?;
            let inside: bool = tx
                .prepare_cached(&format!(
                    "{BRANCH} SELECT EXISTS (SELECT 1 FROM branch WHERE id = ?2)"
                ))?
                .query_row([id.0, parent.0], |r| r.get(0))?;
            if inside {
                return Err(Error::GroupLoop);
            }
        }
        tx.prepare_cached("UPDATE clip_groups SET parent = ?2 WHERE id = ?1")?
            .execute(params![id.0, parent.map(|p| p.0)])?;
        tx.commit()?;
        Ok(())
    }

    /// Removes the group and the groups inside it. Their clips are deleted too
    /// if `with_clips` is set. If not, they stay in the history and are marked
    /// "keep", or the next expiry would remove what the group protected so far.
    pub fn remove_group(&mut self, id: GroupId, with_clips: bool) -> Result<(), Error> {
        let tx = self.begin()?;
        need_group(&tx, id)?;
        let mut removed = 0;
        if with_clips {
            let ids: Vec<ClipId> = tx
                .prepare_cached(&format!(
                    "{BRANCH} SELECT id FROM clips WHERE group_id IN (SELECT id FROM branch)"
                ))?
                .query_map([id.0], |r| r.get(0).map(ClipId))?
                .collect::<Result<_, _>>()?;
            removed = delete_in(&tx, &ids)?;
        } else {
            tx.prepare_cached(&format!(
                "{BRANCH} UPDATE clips SET group_id = NULL, keep = 1
                 WHERE group_id IN (SELECT id FROM branch)"
            ))?
            .execute([id.0])?;
        }
        tx.prepare_cached(&format!(
            "{BRANCH} DELETE FROM clip_groups WHERE id IN (SELECT id FROM branch)"
        ))?
        .execute([id.0])?;
        tx.commit()?;
        if removed > 0 {
            self.release_pages(FREE_PAGES_PER_DELETE)?;
        }
        Ok(())
    }

    /// A clip is in one group at most, so this takes it out of the one it was in.
    pub fn set_group(&mut self, ids: &[ClipId], group: Option<GroupId>) -> Result<(), Error> {
        let tx = self.begin()?;
        if let Some(group) = group {
            need_group(&tx, group)?;
        }
        {
            let mut stmt = tx.prepare_cached("UPDATE clips SET group_id = ?2 WHERE id = ?1")?;
            for id in ids {
                stmt.execute(params![id.0, group.map(|g| g.0)])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    // Takes the write lock at once, so what is checked first still holds when
    // the change is made.
    fn begin(&mut self) -> rusqlite::Result<Transaction<'_>> {
        self.conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
    }
}

fn group_name(name: &str) -> Result<&str, Error> {
    match name.trim() {
        "" => Err(Error::EmptyName),
        name => Ok(name),
    }
}

fn need_group(conn: &Connection, id: GroupId) -> Result<(), Error> {
    let found = conn
        .prepare_cached("SELECT 1 FROM clip_groups WHERE id = ?1")?
        .exists([id.0])?;
    if found { Ok(()) } else { Err(Error::Missing) }
}

fn insert_group(
    conn: &Connection,
    parent: Option<GroupId>,
    name: &str,
) -> rusqlite::Result<GroupId> {
    conn.prepare_cached("INSERT INTO clip_groups (parent, name) VALUES (?1, ?2)")?
        .insert(params![parent.map(|p| p.0), name])
        .map(GroupId)
}

fn in_tree_order(mut groups: Vec<Group>) -> Vec<Group> {
    // Backwards, because the last one of a list is taken out first.
    groups.sort_by_cached_key(|g| Reverse((fold(&g.name), g.id)));
    let mut inside: HashMap<Option<GroupId>, Vec<Group>> = HashMap::new();
    for g in groups {
        inside.entry(g.parent).or_default().push(g);
    }
    let mut sorted = Vec::new();
    let mut waiting = inside.remove(&None).unwrap_or_default();
    while let Some(g) = waiting.pop() {
        waiting.extend(inside.remove(&Some(g.id)).unwrap_or_default());
        sorted.push(g);
    }
    sorted
}
