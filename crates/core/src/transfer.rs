//! What goes in and out of a history as a whole: an import and an export.

use crate::archive::{Entry, MAX_GROUP_LEVELS, Writer, check_entry};
use crate::store::{Error, Store, add_formats, format_set, index_clip, total_size};
use crate::{Capture, ClipId, GroupId, Incoming, Skipped, organise};
use rusqlite::{Connection, OptionalExtension, params};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::io::{self, BufWriter, ErrorKind, Write};

/// Takes the clips of an import one by one, with an `Err` for each one that its
/// source had to leave out. Once it returns false, nothing more is taken.
pub type Clips<'a> = dyn FnMut(Result<Incoming, Skipped>) -> bool + 'a;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    pub added: u64,
    /// Clips that were there already. They were not added a second time.
    pub merged: u64,
    /// Why something was left out, once for each clip and also for each format of a
    /// clip that came without it.
    pub skipped: Vec<&'static str>,
}

/// Why nothing was imported. The history is as it was before.
#[derive(Debug)]
pub enum ImportError<E> {
    Cancelled,
    /// What the source of the clips returned.
    Read(E),
    Store(Error),
}

impl<E: fmt::Display> fmt::Display for ImportError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImportError::Cancelled => f.write_str("the import was cancelled"),
            ImportError::Read(e) => write!(f, "{e}"),
            ImportError::Store(e) => write!(f, "{e}"),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for ImportError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ImportError::Cancelled => None,
            ImportError::Read(e) => Some(e),
            ImportError::Store(e) => Some(e),
        }
    }
}

// Clips without a place in the list are numbered from here on, as they arrive.
const NO_PLACE_YET: i64 = 1 << 62;

impl Store {
    /// Takes over clips from somewhere else, all of them or, after an error, none.
    ///
    /// `read` hands them over one by one. It is called a second time if the search
    /// index turns out to be damaged, and then has to start from the beginning.
    /// `progress` gets the number of clips taken so far, before each clip and once
    /// more at the end, and cancels the import by returning false.
    ///
    /// Each clip goes to where its own date belongs in the list. One that is there
    /// already keeps the later of its two dates, and its group, title and origin.
    /// It gets a group or a title only if it has none, and is kept if either of
    /// the two was. One that was deleted a short while ago comes back.
    ///
    /// Nobody else can write to the history until this returns: their calls fail
    /// after two seconds. Reading goes on as always.
    ///
    /// This does not count as a step for [`Store::undo_delete`].
    pub fn import<E>(
        &mut self,
        read: impl FnMut(&mut Clips<'_>) -> Result<(), E>,
        progress: impl FnMut(u64) -> bool,
    ) -> Result<Outcome, ImportError<E>> {
        let (read, progress) = (RefCell::new(read), RefCell::new(progress));
        let stopped = Cell::new(None);
        let done = self.write(|tx| {
            let mut goes_on = progress.borrow_mut();
            let mut intake = Intake {
                conn: tx,
                max_clip_bytes: self.max_clip_bytes,
                outcome: Outcome::default(),
                to_place: HashMap::new(),
            };
            let mut failed = None;
            let end = (read.borrow_mut())(&mut |clip| {
                if failed.is_none() {
                    failed = if goes_on(intake.taken()) {
                        intake.take(clip).err().map(ImportError::Store)
                    } else {
                        Some(ImportError::Cancelled)
                    };
                }
                failed.is_none()
            });
            let why = match failed.or(end.err().map(ImportError::Read)) {
                None if goes_on(intake.taken()) => {
                    intake.place()?;
                    return Ok(intake.outcome);
                }
                None => ImportError::Cancelled,
                Some(ImportError::Store(e)) => return Err(e),
                Some(why) => why,
            };
            stopped.set(Some(why));
            // Any error undoes everything, and nobody gets to see this one.
            Err(io::Error::from(ErrorKind::Interrupted).into())
        });
        if done.is_ok() {
            self.merge_a_little();
        }
        // The log is as long as all that was imported. After a cancelled import it
        // still holds what the person did not want here.
        self.ignore(self.empty_log());
        done.map_err(|e| stopped.take().unwrap_or(ImportError::Store(e)))
    }

    /// Writes clips to an export file, the oldest first, and returns how many. Not
    /// among them are those that are gone by now, and any with a title, group or
    /// format that such a file has no room for.
    pub fn export(&self, ids: &[ClipId], out: impl Write) -> Result<u64, Error> {
        let mut order = Vec::new();
        for id in ids {
            let seq: Option<i64> = self
                .conn
                .prepare_cached("SELECT seq FROM clips WHERE id = ?1 AND deleted_at IS NULL")?
                .query_row([id.0], |r| r.get(0))
                .optional()?;
            order.extend(seq.map(|seq| (seq, *id)));
        }
        order.sort_unstable();
        order.dedup();
        let groups = self.group_names()?;
        let mut file = Writer::new(BufWriter::new(out))?;
        let mut written = 0;
        for (_, id) in order {
            let Some(clip) = self.outgoing(id, &groups)? else {
                continue;
            };
            let entry = Entry {
                formats: clip.capture.formats,
                source_app: clip.capture.source_app,
                used_at: clip.capture.at,
                title: clip.title,
                group: clip.group,
                keep: clip.keep,
            };
            if check_entry(&entry).is_ok() {
                file.add(&entry)?;
                written += 1;
            }
        }
        file.finish()?;
        Ok(written)
    }

    // The name of every group and what it is in.
    pub(crate) fn group_names(&self) -> Result<GroupNames, Error> {
        let groups = self.groups()?.into_iter();
        Ok(groups.map(|g| (g.id, (g.parent, g.name))).collect())
    }

    // Pins and hotkeys belong to one history. What they say everywhere is that the
    // clip is not to be deleted.
    pub(crate) fn outgoing(
        &self,
        id: ClipId,
        groups: &GroupNames,
    ) -> Result<Option<Incoming>, Error> {
        let (Some(row), Some(details)) = (self.row(id)?, self.details(id)?) else {
            return Ok(None);
        };
        let mut path = Vec::new();
        let mut at = row.group;
        while let Some((parent, name)) = at.and_then(|id| groups.get(&id))
            && path.len() < MAX_GROUP_LEVELS
        {
            path.push(name.clone());
            at = *parent;
        }
        path.reverse();
        Ok(Some(Incoming {
            capture: Capture {
                formats: format_set(&self.conn, id, false)?,
                source_app: row.source_app,
                at: row.used_at,
                origin: details.origin,
            },
            group: path,
            keep: row.keep || row.pin.is_some() || row.hotkey.is_some(),
            title: row.title,
        }))
    }
}

pub(crate) type GroupNames = HashMap<GroupId, (Option<GroupId>, String)>;

struct Intake<'a> {
    conn: &'a Connection,
    max_clip_bytes: u64,
    outcome: Outcome,
    // The date of each clip that needs a new place in the list, and the number
    // that it has until then.
    to_place: HashMap<i64, (i64, i64)>,
}

impl Intake<'_> {
    fn taken(&self) -> u64 {
        self.outcome.added + self.outcome.merged
    }

    fn take(&mut self, clip: Result<Incoming, Skipped>) -> Result<(), Error> {
        let why = match clip {
            Err(skipped) => skipped.why,
            Ok(clip) if clip.capture.formats.is_empty() => "nothing is stored for it",
            Ok(clip) if total_size(&clip.capture.formats) > self.max_clip_bytes => {
                "it is too large"
            }
            Ok(clip) => {
                if self.put(&clip)? {
                    self.outcome.added += 1;
                } else {
                    self.outcome.merged += 1;
                }
                return Ok(());
            }
        };
        self.outcome.skipped.push(why);
        Ok(())
    }

    // Returns whether the list has one clip more now.
    fn put(&mut self, clip: &Incoming) -> rusqlite::Result<bool> {
        let (conn, c) = (self.conn, &clip.capture);
        let title = clip.title.as_deref().map(str::trim);
        let title = title.filter(|title| !title.is_empty());
        let seq = NO_PLACE_YET + self.taken() as i64;
        let hash = c.hash();
        let found: Option<(i64, i64, bool, bool, Option<i64>)> = conn
            .prepare_cached(
                "SELECT c.id, c.used_at, c.deleted_at IS NOT NULL, c.title IS NOT NULL, g.id
                 FROM clips c LEFT JOIN clip_groups g ON g.id = c.group_id AND g.deleted_at IS NULL
                 WHERE c.hash = ?1",
            )?
            .query_row([&hash], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .optional()?;
        let group = match found {
            Some((_, _, _, _, Some(group))) => Some(group),
            _ => organise::group_at(conn, &clip.group)?.map(|group| group.0),
        };
        let Some((id, used_at, was_deleted, has_title, _)) = found else {
            conn.prepare_cached(
                "INSERT INTO clips (seq, hash, kind, preview, source_app, created_at, used_at, size,
                    keep, group_id, title, window_title, page_address)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            )?
            .execute(params![
                seq,
                hash,
                c.kind() as u8,
                c.preview(),
                c.source_app,
                c.at,
                total_size(&c.formats) as i64,
                clip.keep,
                group,
                title,
                c.origin.window_title,
                c.origin.page_address
            ])?;
            let id = conn.last_insert_rowid();
            add_formats(conn, id, &c.formats, false)?;
            index_clip(conn, id)?;
            self.to_place.insert(id, (c.at, seq));
            return Ok(true);
        };
        let at = c.at.max(used_at);
        let moves = was_deleted || at > used_at;
        conn.prepare_cached(
            "UPDATE clips SET used_at = ?2, created_at = MIN(created_at, ?3), keep = MAX(keep, ?4),
                group_id = ?5, title = COALESCE(title, ?6), deleted_at = NULL,
                seq = COALESCE(?7, seq)
             WHERE id = ?1",
        )?
        .execute(params![
            id,
            at,
            c.at,
            clip.keep,
            group,
            title,
            moves.then_some(seq)
        ])?;
        if title.is_some() && !has_title {
            index_clip(conn, id)?;
        }
        if moves {
            self.to_place.insert(id, (at, seq));
        }
        Ok(was_deleted)
    }

    // Puts every clip that arrived above the first one that is not newer. All the
    // others stay in their order, whatever dates they have, and so do the deleted
    // ones: an undo gives them back to their old places.
    fn place(&self) -> rusqlite::Result<()> {
        if self.to_place.is_empty() {
            return Ok(());
        }
        let mut arrived: Vec<_> = self.to_place.iter().collect();
        arrived.sort_unstable_by_key(|(_, order)| **order);
        // From the top of the list, each with the number it has if it was here.
        let mut order: Vec<(i64, Option<i64>)> = Vec::new();
        let mut all = self
            .conn
            .prepare("SELECT id, seq, used_at FROM clips ORDER BY seq DESC")?;
        let mut rows = all.query([])?;
        while let Some(row) = rows.next()? {
            let (id, seq, used_at) = (row.get(0)?, row.get(1)?, row.get(2)?);
            if self.to_place.contains_key(&id) {
                continue;
            }
            while let Some((new, _)) = arrived.pop_if(|(_, (at, _))| *at >= used_at) {
                order.push((*new, None));
            }
            order.push((id, Some(seq)));
        }
        order.extend(arrived.iter().rev().map(|(new, _)| (**new, None)));

        let on_top = order.iter().take_while(|(_, seq)| seq.is_none()).count();
        let highest = order.get(on_top).and_then(|(_, seq)| *seq).unwrap_or(0);
        let mut above = highest + on_top as i64 + 1;
        let mut moves = Vec::new();
        for (id, old) in order {
            above = old.map_or(above - 1, |old| old.min(above - 1));
            if old != Some(above) {
                moves.push((id, above));
            }
        }
        // From the bottom, so that every number is free by the time it is needed.
        let mut set = self
            .conn
            .prepare("UPDATE clips SET seq = ?2 WHERE id = ?1")?;
        for (id, seq) in moves.iter().rev() {
            set.execute([id, seq])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CleanUp, Format, Origin, Query};
    use std::path::Path;

    fn incoming(text: String, at: i64) -> Incoming {
        Incoming {
            capture: Capture {
                formats: vec![Format {
                    name: "text/plain".into(),
                    data: text.into_bytes(),
                }],
                source_app: None,
                at,
                origin: Origin::default(),
            },
            group: vec!["from a file".into()],
            keep: false,
            title: None,
        }
    }

    fn import(store: &mut Store, clips: &[Incoming]) -> Result<Outcome, ImportError<io::Error>> {
        let read = |each: &mut Clips<'_>| {
            clips.iter().all(|clip| each(Ok(clip.clone())));
            Ok(())
        };
        store.import(read, |_| true)
    }

    fn open(path: &Path) -> Store {
        Store::open(path).unwrap().store
    }

    fn list(store: &Store) -> Vec<String> {
        let rows = store.recent(1000, None).unwrap();
        rows.into_iter().map(|row| row.preview).collect()
    }

    #[test]
    fn a_full_disk_during_an_import_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = open(&dir.path().join("clips.db"));
        import(&mut store, &[incoming("here".into(), 1)]).unwrap();
        let clips: Vec<Incoming> = (0..200)
            .map(|i| incoming(format!("clip {i} {}", "x".repeat(5000)), i))
            .collect();
        store
            .conn
            .execute_batch("PRAGMA max_page_count = 100")
            .unwrap();
        let Err(ImportError::Store(full)) = import(&mut store, &clips) else {
            panic!("a megabyte fitted into 400 KB")
        };
        assert_eq!(io::Error::from(full).kind(), ErrorKind::StorageFull);
        assert_eq!(list(&store), ["here"]);
        store
            .conn
            .execute_batch("PRAGMA max_page_count = 100000")
            .unwrap();
        assert_eq!(import(&mut store, &clips).unwrap().added, 200);
    }

    #[test]
    fn a_damaged_search_index_does_not_stop_an_import() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let mut store = open(&path);
        import(&mut store, &[incoming("the first".into(), 1)]).unwrap();
        drop(store);
        let side = Connection::open(&path).unwrap();
        side.execute_batch("UPDATE clip_text_data SET block = zeroblob(50) WHERE id = 10")
            .unwrap();
        drop(side);

        let mut store = open(&path);
        let mut clips: Vec<Incoming> = (0..50).map(|i| incoming(format!("no {i}"), i)).collect();
        clips.push(incoming("the first".into(), 0));
        let mut reads = 0;
        let outcome = store.import(
            |each| {
                reads += 1;
                clips.iter().all(|clip| each(Ok(clip.clone())));
                Ok::<(), io::Error>(())
            },
            |_| true,
        );
        let outcome = outcome.unwrap();
        assert_eq!((outcome.added, outcome.merged, reads), (50, 1, 2));
        assert_eq!(list(&store).len(), 51);
        while store.compact(1000).unwrap() == CleanUp::More {}
        let query = Query::parse("no 17", 0, 0).unwrap();
        assert_eq!(store.search(&query, 10).unwrap().len(), 1);
    }
}
