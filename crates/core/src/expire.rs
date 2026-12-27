use crate::store::{
    Error, STEP_TIME, Store, delete_in, is_damage, kind_from, may_be_the_index, past,
};
use crate::{ClipId, Kind};
use rusqlite::Connection;
use std::cell::RefCell;
use std::cmp::Reverse;
use std::time::Instant;

const DAY_MS: i64 = 86_400_000;
const CLIPS_PER_STEP: usize = 100;
// What clips from other computers may take without a limit on the size. A drive has an end
// even if nobody has set one.
const MOST_RECEIVED: u64 = 2 << 30;
// Clips that nothing protects from the limits.
pub(crate) const UNPROTECTED: &str =
    "deleted_at IS NULL AND keep = 0 AND pin IS NULL AND group_id IS NULL AND hotkey IS NULL";

/// What may stay in the history. None stands for no limit.
///
/// Clips that other computers sent count apart from those that were copied here. They may
/// take up half as much, by number and by size, so none of them ever pushes out one of the
/// person's own. Without a limit on the size they may take 2 GB.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Limits {
    pub max_clips: Option<u32>,
    /// Since a clip was last used.
    pub max_age_days: Option<u32>,
    /// The data of the clips together, which is the sum of [`Row::size`](crate::Row::size).
    /// The file is larger than that, see [`Usage`](crate::Usage).
    pub max_total_bytes: Option<u64>,
    /// Counts instead of `max_age_days` for clips of that kind, shorter or longer.
    pub kind_age_days: Vec<(Kind, u32)>,
}

// What the limits leave for the next older clip.
struct Room {
    clips: u32,
    bytes: u64,
}

impl Room {
    fn takes(&mut self, size: u64) -> bool {
        let fits = self.clips > 0 && size <= self.bytes;
        if fits {
            self.clips -= 1;
            self.bytes -= size;
        } else {
            // Nor does an older clip that is smaller take the place of this one.
            self.clips = 0;
        }
        fits
    }
}

impl Limits {
    fn room(&self) -> Room {
        Room {
            clips: self.max_clips.unwrap_or(u32::MAX),
            bytes: self.max_total_bytes.unwrap_or(u64::MAX),
        }
    }

    // For the clips that other computers sent.
    fn room_for_received(&self) -> Room {
        let half = self.max_total_bytes.map(|bytes| bytes.div_ceil(2));
        Room {
            clips: self.room().clips.div_ceil(2),
            bytes: half.unwrap_or(MOST_RECEIVED),
        }
    }

    /// Whether so many clips from other computers, with so many bytes, are more than may stay.
    pub fn is_too_much_received(&self, clips: u32, bytes: u64) -> bool {
        let room = self.room_for_received();
        clips > room.clips || bytes > room.bytes
    }

    // A clip of this kind that was last used before this time is too old.
    fn oldest(&self, kind: Kind, now: i64) -> i64 {
        let own = self.kind_age_days.iter().find(|(of, _)| *of == kind);
        let days = own.map(|(_, days)| *days).or(self.max_age_days);
        days.map_or(i64::MIN, |days| {
            now.saturating_sub(i64::from(days).saturating_mul(DAY_MS))
        })
    }
}

impl Store {
    /// Removes some clips for good and returns whether there may be more; call it
    /// again until there are not. First go those whose own time has come, whatever
    /// protects them, then those over the limits, oldest first. Clips that are
    /// kept, pinned, in a group or have a hotkey are neither removed nor counted
    /// by a limit.
    ///
    /// Nothing asks the person here. Before limits that are stricter than the last
    /// ones come here, show what [`Store::over_limits`] answers for them, and go on
    /// with the old ones until the person has agreed. Do the same after an import:
    /// its clips keep the times that they had, and can be too old at once.
    ///
    /// The write lock is held for short transactions only. As with `compact`, pause
    /// 5 ms between calls, and take true as well to mean that another connection
    /// held the lock or has changed something. While one does that all the time, no
    /// clip over the limits goes.
    ///
    /// The removed text stays in the file until `compact` has run. If a clip had a
    /// time of its own, which `next_expiry` tells beforehand, start that as soon
    /// as this has returned false: such clips are often secrets. It rewrites the
    /// whole search index even for one clip, so after the limits start it at most
    /// once an hour and never after each copy, and do not call `expire` again
    /// until it is done. After an error stop, as with `compact`.
    pub fn expire(&mut self, limits: &Limits, now: i64) -> Result<bool, Error> {
        let left = self.background_step(|store| {
            // These go first, or they would count toward the limit on the number.
            // Clips that are waiting for an undo go as well.
            if store.remove_where("expires_at", "<=", now)? {
                return Ok(true);
            }
            store.remove_over_limits(limits, now)
        })?;
        Ok(left.unwrap_or(true))
    }

    /// How many clips [`Store::expire`] would remove for good with these limits.
    /// Those whose own time has come by `now` are not counted, because no limit
    /// removes them.
    pub fn over_limits(&self, limits: &Limits, now: i64) -> Result<u64, Error> {
        Ok(self.over(limits, now)?.len() as u64)
    }

    // The clips that are over the limits, the newest first.
    fn over(&self, limits: &Limits, now: i64) -> Result<Vec<Doomed>, Error> {
        let (mut own, mut received) = (limits.room(), limits.room_for_received());
        let (most_own, most_received) = (own.bytes, received.bytes);
        let mut clips: Vec<(Doomed, Option<(u64, bool)>)> = self.conn.run(|conn| {
            // Not along the index on `seq`: clips that were used again lie all over the
            // table, and each would mean another page to read.
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT id, seq, kind, used_at, size, received_from IS NOT NULL
                 FROM clips NOT INDEXED
                 WHERE {UNPROTECTED} AND (expires_at IS NULL OR expires_at > ?1)"
            ))?;
            let clips = stmt.query_map([now], |r| {
                let size = r.get::<_, i64>(4)?.max(0) as u64;
                let is_received: bool = r.get(5)?;
                let most = if is_received { most_received } else { most_own };
                // These go whatever else there is, so they take no room from
                // others. Without that, one clip that can never fit would empty
                // the history.
                let alone =
                    r.get::<_, i64>(3)? < limits.oldest(kind_from(r.get(2)?), now) || size > most;
                let counts = (!alone).then_some((size, is_received));
                Ok(((r.get(0)?, r.get(1)?), counts))
            })?;
            Ok(clips.collect::<Result<_, _>>()?)
        })?;
        clips.sort_unstable_by_key(|((_, seq), _)| Reverse(*seq));

        clips.retain(|(_, counts)| match counts {
            Some((size, true)) => !received.takes(*size),
            Some((size, false)) => !own.takes(*size),
            None => true,
        });
        Ok(clips.into_iter().map(|(clip, _)| clip).collect())
    }

    fn remove_over_limits(&mut self, limits: &Limits, now: i64) -> Result<bool, Error> {
        let picked = match self.picked.take() {
            Some(picked)
                if picked.limits == *limits
                    && picked.state == self.state()?
                    // The clock was ahead, and has been set right.
                    && picked.now <= now =>
            {
                picked
            }
            // This can take a while in a long history, so it runs before the lock.
            _ => self.pick(limits, now)?,
        };
        self.remove_picked(picked)
    }

    fn pick(&self, limits: &Limits, now: i64) -> Result<Picked, Error> {
        Ok(Picked {
            limits: limits.clone(),
            now,
            state: self.state()?,
            over: self.over(limits, now)?,
        })
    }

    fn state(&self) -> Result<State, Error> {
        Ok(State {
            opened: self.conn.times_opened(),
            version: self.data_version()?,
            changes: self.conn.run(|conn| Ok(conn.total_changes()))?,
        })
    }

    fn remove_picked(&mut self, picked: Picked) -> Result<bool, Error> {
        let oldest = picked.over.iter().rev().take(CLIPS_PER_STEP);
        let oldest: Vec<Doomed> = oldest.copied().collect();
        let picked = RefCell::new(picked);
        let (past, any) = self.remove(&oldest, |tx, clip| self.is_still_over(tx, clip, &picked))?;
        let mut picked = picked.into_inner();
        if let Some((_, last)) = oldest[..past].last() {
            let left = picked.over.partition_point(|(_, seq)| seq > last);
            picked.over.truncate(left);
        }
        let state = self.state()?;
        let more = if state.opened == picked.state.opened {
            // After a change elsewhere nothing was removed, and the next step looks again.
            !picked.over.is_empty() || (!oldest.is_empty() && state.version != picked.state.version)
        } else {
            // The last one is stuck. The next step would look again and find only such
            // clips if this one has.
            any && !picked.over.is_empty()
        };
        picked.state.changes = state.changes;
        self.picked = more.then_some(picked);
        Ok(more)
    }

    // To be asked with the lock held. A clip on top keeps its `seq` when it is used,
    // which `remove_over_limits` sees by `total_changes`. Once another connection has
    // changed something, the limit may be kept without this clip.
    fn is_still_over(
        &self,
        tx: &Connection,
        clip: Doomed,
        picked: &RefCell<Picked>,
    ) -> Result<bool, Error> {
        let mut picked = picked.borrow_mut();
        // Damage in an encrypted history has ended the connection, and what SQLite counts
        // on the new one says nothing about the time before. So this looks again.
        if picked.state.opened != self.conn.times_opened() {
            *picked = self.pick(&picked.limits, picked.now)?;
        }
        let still = format!(
            "seq = ?2 AND {UNPROTECTED}
             AND (SELECT data_version FROM pragma_data_version) = {}",
            picked.state.version
        );
        Ok(picked.over.iter().rev().any(|over| *over == clip) && holds(tx, clip, &still)?)
    }

    // Removes some of the clips whose time in `column` is over the limit, the
    // earliest first. Returns whether there may be more to remove.
    pub(crate) fn remove_where(&self, column: &str, over: &str, limit: i64) -> Result<bool, Error> {
        let sql =
            format!("SELECT id, ?1 FROM clips WHERE {column} {over} ?1 ORDER BY {column} LIMIT ?2");
        let doomed: Vec<Doomed> = self.conn.run(|conn| {
            let mut stmt = conn.prepare_cached(&sql)?;
            let doomed = stmt.query_map([limit, CLIPS_PER_STEP as i64], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
            Ok(doomed.collect::<Result<_, _>>()?)
        })?;
        let still = format!("{column} {over} ?2");
        let (past, any) = self.remove(&doomed, |tx, clip| holds(tx, clip, &still))?;
        // shortcut: 100 clips on damaged pages at the old end stop the others. A
        // file with that much damage is better set aside.
        Ok(any && (past < doomed.len() || doomed.len() == CLIPS_PER_STEP))
    }

    // `goes` tells whether a clip still has to go. Returns how many of them it got
    // through before the time was up, and whether damage did not stop them all.
    fn remove(
        &self,
        doomed: &[Doomed],
        goes: impl Fn(&Connection, Doomed) -> Result<bool, Error>,
    ) -> Result<(usize, bool), Error> {
        if doomed.is_empty() {
            return Ok((0, false));
        }
        // Not with `write`: its second run could be out of time before it comes to
        // the clip that stopped the first, and then the index gets the blame.
        let remove = |tx: &Connection, clip: Doomed| {
            if goes(tx, clip)? {
                delete_in(tx, &[ClipId(clip.0)])?;
            }
            Ok(())
        };
        let all_at_once = self.change(|tx| {
            let started = Instant::now();
            let mut left = doomed.iter();
            while started.elapsed() < STEP_TIME
                && let Some(clip) = left.next()
            {
                remove(tx, *clip)?;
            }
            Ok(doomed.len() - left.len())
        });
        if let Some(past) = past(may_be_the_index, all_at_once)? {
            return Ok((past, true));
        }
        // One of them lies on a damaged page and cannot be removed. The others
        // can, each on its own.
        let mut stuck = 0;
        for clip in doomed {
            match self.write(|tx| remove(tx, *clip)) {
                Err(Error::Db(e)) if is_damage(&e) => stuck += 1,
                done => done?,
            }
        }
        Ok((doomed.len(), stuck < doomed.len()))
    }

    /// When the next clip expires on its own, so that a timer for `expire` is
    /// only needed if there is one.
    pub fn next_expiry(&self) -> Result<Option<i64>, Error> {
        self.conn.run(|conn| {
            Ok(conn
                .prepare_cached("SELECT MIN(expires_at) FROM clips WHERE expires_at IS NOT NULL")?
                .query_row([], |r| r.get(0))?)
        })
    }
}

// The id of a clip, and the value it was picked for.
type Doomed = (i64, i64);

// What is left of the clips that were over the limits, the newest first. As long as
// nothing else has changed the history, the next step need not look for them again.
pub(crate) struct Picked {
    limits: Limits,
    now: i64,
    state: State,
    over: Vec<Doomed>,
}

// Stays the same as long as nobody changes the history.
#[derive(PartialEq)]
struct State {
    opened: u64,
    version: i64,
    changes: u64,
}

// Whether a clip still is what it was picked for, with that value as ?2. It may have
// been used, protected or brought back since.
fn holds(conn: &Connection, (id, value): Doomed, still: &str) -> Result<bool, Error> {
    Ok(conn
        .prepare_cached(&format!(
            "SELECT EXISTS (SELECT 1 FROM clips WHERE id = ?1 AND {still})"
        ))?
        .query_row([id, value], |r| r.get(0))?)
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
        fill(&mut store, clips);
        store
    }

    fn fill(store: &mut Store, clips: i64) {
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
    }

    // The clips to remove for a limit of one clip, the oldest first.
    fn all_but_one(store: &Store) -> Vec<Doomed> {
        let limits = Limits {
            max_clips: Some(1),
            ..Limits::default()
        };
        let mut doomed = store.over(&limits, 0).unwrap();
        doomed.reverse();
        doomed
    }

    #[test]
    fn received_clips_have_an_end_without_any_limit() {
        let mut store = store_with(6);
        // Half of a GB each, so four fit in, and the own one counts apart.
        let change = "UPDATE clips SET size = 536870912;
            UPDATE clips SET received_from = 'desk' WHERE id > 1";
        store.conn.raw().execute_batch(change).unwrap();
        while store.expire(&Limits::default(), 9).unwrap() {}
        let left = store.recent(9, None).unwrap();
        let left: Vec<_> = left.iter().map(|row| row.id.0).collect();
        assert_eq!(left, [6, 5, 4, 3, 1]);
    }

    #[test]
    fn a_slow_moment_does_not_cost_the_index() {
        let mut store = store_with(20);
        // As if clip 10 was on a damaged page.
        store
            .conn
            .raw()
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
        store
            .conn
            .raw()
            .update_hook(Some(slow_the_second_time))
            .unwrap();
        let doomed = all_but_one(&store);
        let _ = store.remove(&doomed, |tx, clip| holds(tx, clip, "seq = ?2"));
        assert!(store.index_is_whole().unwrap());
    }

    #[test]
    fn a_limit_that_is_kept_by_the_time_of_the_lock_removes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let mut store = Store::open(&path).unwrap().store;
        fill(&mut store, 300);
        let limits = Limits {
            max_clips: Some(100),
            ..Limits::default()
        };
        let picked = store.pick(&limits, 0).unwrap();
        assert_eq!(picked.over.len(), 200);
        // Another process is faster, and now 100 clips are left that count.
        let newest: Vec<ClipId> = (101..=300).map(ClipId).collect();
        let mut other = Store::open(&path).unwrap().store;
        other.set_keep(&newest, true).unwrap();

        assert!(store.remove_picked(picked).unwrap());
        while store.expire(&limits, 0).unwrap() {}
        assert_eq!(store.recent(1000, None).unwrap().len(), 300);
    }

    // As after damage in an encrypted history. A new connection can have the same
    // `data_version` as the one before, whatever has happened in between.
    #[test]
    fn a_limit_that_is_kept_by_the_time_the_history_is_open_again_removes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let mut store = Store::open(&path).unwrap().store;
        fill(&mut store, 300);
        let limits = Limits {
            max_clips: Some(100),
            ..Limits::default()
        };
        let mut picked = store.pick(&limits, 0).unwrap();
        store.conn.close();
        let newest: Vec<ClipId> = (101..=300).map(ClipId).collect();
        let mut other = Store::open(&path).unwrap().store;
        other.set_keep(&newest, true).unwrap();
        drop(other);
        let state = store.state().unwrap();
        (picked.state.version, picked.state.changes) = (state.version, state.changes);

        store.picked = Some(picked);
        while store.expire(&limits, 0).unwrap() {}
        assert_eq!(store.recent(1000, None).unwrap().len(), 300);
    }

    // As when the first clip of a step is stuck.
    #[test]
    fn a_step_looks_again_when_the_history_was_opened_again_within_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let mut store = Store::open(&path).unwrap().store;
        fill(&mut store, 5);
        let limits = Limits {
            max_clips: Some(1),
            ..Limits::default()
        };
        let picked = store.pick(&limits, 0).unwrap();
        store.conn.close();
        let mut other = Store::open(&path).unwrap().store;
        other.set_keep(&[ClipId(5)], true).unwrap();
        drop(other);
        // On a busy machine the time of a step can be up before it is through.
        let mut more = store.remove_picked(picked).unwrap();
        while more {
            more = store.remove_over_limits(&limits, 0).unwrap();
        }
        let left = store.recent(10, None).unwrap();
        let left: Vec<_> = left.iter().map(|row| row.id.0).collect();
        assert_eq!(left, [5, 4]);
    }

    #[test]
    fn nothing_over_the_limits_is_the_end_while_another_connection_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let mut store = Store::open(&path).unwrap().store;
        fill(&mut store, 5);
        let picked = store.pick(&Limits::default(), 0).unwrap();
        let mut other = Store::open(&path).unwrap().store;
        other.set_keep(&[ClipId(1)], true).unwrap();
        assert!(!store.remove_picked(picked).unwrap());
    }

    #[test]
    fn a_clip_kept_or_used_after_it_was_picked_stays() {
        let mut store = store_with(5);
        let doomed = all_but_one(&store);
        assert_eq!(doomed.len(), 4);
        store.set_keep(&[ClipId(2)], true).unwrap();
        store.touch(ClipId(3), 6).unwrap();
        store.set_pin(&[ClipId(4)], Some(Pin::Top)).unwrap();

        let now = RefCell::new(store.pick(&Limits::default(), 0).unwrap());
        now.borrow_mut().over = doomed.clone();
        // On a busy computer the time of a step can be over before all have had their turn.
        let mut to_do = &doomed[..];
        while !to_do.is_empty() {
            let still_over = |tx: &_, clip| store.is_still_over(tx, clip, &now);
            let (past, any) = store.remove(to_do, still_over).unwrap();
            assert!(any);
            to_do = &to_do[past..];
        }
        let left: Vec<i64> = store
            .recent(10, None)
            .unwrap()
            .iter()
            .map(|r| r.id.0)
            .collect();
        assert_eq!(left, [3, 5, 4, 2]);

        // The same for a purge, when an undo came first.
        let is_old = |tx: &_, clip| holds(tx, clip, "deleted_at < ?2");
        store.remove(&[(5, 100)], is_old).unwrap();
        assert!(store.row(ClipId(5)).unwrap().is_some());
    }

    // What a step has left for the next one.
    fn pick(store: &mut Store, limits: &Limits, now: i64) {
        store.picked = Some(store.pick(limits, now).unwrap());
    }

    // Such a clip keeps its `seq`, so only `total_changes` tells.
    #[test]
    fn a_clip_on_top_that_was_used_after_it_was_picked_stays() {
        let mut store = store_with(1);
        let now = DAY_MS + 2;
        let by_age = Limits {
            max_age_days: Some(1),
            ..Limits::default()
        };
        pick(&mut store, &by_age, now);
        assert_eq!(store.picked.as_ref().unwrap().over.len(), 1);
        store.touch(ClipId(1), now).unwrap();
        while store.remove_over_limits(&by_age, now).unwrap() {}
        assert!(store.row(ClipId(1)).unwrap().is_some());
    }

    // As when two uses fall into one millisecond.
    #[test]
    fn a_clip_that_has_moved_with_its_old_time_after_it_was_picked_stays() {
        let mut store = store_with(2);
        let only_one = Limits {
            max_clips: Some(1),
            ..Limits::default()
        };
        pick(&mut store, &only_one, 0);
        assert_eq!(store.picked.as_ref().unwrap().over[0].0, 1);
        fill(&mut store, 1);
        while store.remove_over_limits(&only_one, 0).unwrap() {}
        let left = store.recent(10, None).unwrap();
        let left: Vec<_> = left.iter().map(|row| (row.id.0, row.used_at)).collect();
        assert_eq!(left, [(1, 1)]);
    }
}
