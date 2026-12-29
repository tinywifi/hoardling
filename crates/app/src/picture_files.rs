//! The files behind the paths that are pasted in place of pictures. The worker of the history owns them.

use crate::data_folder::resolve;
use crate::external;
use crate::images::suggested_name;
use crate::peers::private_folder;
use crate::settings::os_data_dir;
use hoardling_core::{Capture, Format, Origin};
use hoardling_sys::utc_offset_minutes;
use hoardling_sys::volume::{NotPrivate, create_private_file};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{fs, mem};

/// How long a file stays after its last paste.
const STAYS: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// The same for a clip that went with the paste. The program that got the path may not have read it yet.
const STAYS_WIPED: Duration = Duration::from_secs(60 * 60);
/// Another program can keep a file from being removed.
const TRY_AGAIN: Duration = Duration::from_secs(60);

/// The start of the hash of a clip.
type Mark = [u8; 6];

pub struct PictureFiles {
    folder: PathBuf,
    is_private: AtomicBool,
    files: Vec<File>,
}

struct File {
    name: String,
    mark: Mark,
    pasted: SystemTime,
    /// The clip went with the paste.
    wiped: bool,
    /// It was made for a drag, and nobody has asked for it again.
    only_dragged: bool,
}

/// Where they lie for a Hoardling that has its history in `data`. What we choose of the path has no
/// space in it, since it often goes into a terminal.
pub fn folder(data: &Path) -> PathBuf {
    let home = std::env::var_os("HOME").filter(|_| cfg!(target_os = "macos"));
    let place = match home.map(PathBuf::from) {
        // The usual data folder has a space in its path there.
        Some(home) => home.join("Library/Caches/cc.tinywifi.hoardling"),
        None => external::folder(data),
    };
    let folder = folder_with(data, &os_data_dir(), place);
    std::path::absolute(&folder).unwrap_or(folder)
}

/// `place` is only for the history in the `usual` folder. A second one would remove the files there,
/// because it does not know their clips.
fn folder_with(data: &Path, usual: &Path, place: PathBuf) -> PathBuf {
    let is_usual = resolve(usual).is_ok_and(|usual| usual == data);
    let place = if is_usual { place } else { data.into() };
    place.join("pasted")
}

impl PictureFiles {
    /// With those that an earlier run has left.
    pub fn new(folder: PathBuf) -> PictureFiles {
        let files = find(&folder, SystemTime::now());
        PictureFiles {
            folder,
            is_private: AtomicBool::default(),
            files,
        }
    }

    /// The file with this picture. One that is there already is used again.
    pub fn write(&mut self, png: Vec<u8>, now: SystemTime) -> io::Result<PathBuf> {
        self.file_with(png, now, false)
    }

    /// `write` for a drag. `not_taken` follows if nobody gets the file.
    pub fn lend(&mut self, png: Vec<u8>, now: SystemTime) -> io::Result<PathBuf> {
        self.file_with(png, now, true)
    }

    fn file_with(&mut self, png: Vec<u8>, now: SystemTime, dragged: bool) -> io::Result<PathBuf> {
        let clip = picture(png);
        let mark = mark_of(&clip.hash());
        let png = &clip.formats[0].data;
        if let Some(parent) = self.folder.parent() {
            fs::create_dir_all(parent)?;
        }
        // First of all, since it refuses a link.
        private_folder(&self.folder, &self.is_private)?;
        let same =
            |file: &&mut File| file.mark == mark && holds(&self.folder.join(&file.name), png);
        if let Some(file) = self.files.iter_mut().find(same) {
            let path = self.folder.join(&file.name);
            file.pasted = now;
            file.wiped = false;
            // Whoever got it before may still read it.
            file.only_dragged = false;
            // For the next start. Without it the file goes earlier.
            let _ = set_time(&path, now);
            return Ok(path);
        }
        let mut named = now;
        let (name, path, mut file) = loop {
            let name = name_of(&mark, named);
            let path = self.folder.join(&name);
            match create_private_file(&path) {
                // Somebody has changed the picture in it.
                Err(NotPrivate::Os(e)) if e.kind() == io::ErrorKind::AlreadyExists => {
                    named += Duration::from_secs(1);
                }
                made => break (name, path, made?),
            }
        };
        let written = file.write_all(png);
        drop(file);
        if let Err(e) = written {
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        self.files.push(File {
            name,
            mark,
            pasted: now,
            wiped: false,
            only_dragged: dragged,
        });
        Ok(path)
    }

    /// The drag that these were for came to nothing, so those that were made for it go.
    pub fn not_taken(&mut self, paths: &[PathBuf]) {
        let folder = self.folder.clone();
        self.remove(|file| file.only_dragged && paths.contains(&folder.join(&file.name)));
    }

    /// The clip with this hash went with its paste.
    pub fn wiped(&mut self, hash: &[u8; 32]) {
        for file in &mut self.files {
            file.wiped |= file.mark == mark_of(hash);
        }
    }

    /// Removes what nobody needs any more and gives the time until the next look. `holds` tells if the
    /// history still has a clip whose hash begins like this, or `None` if nobody knows.
    pub fn tidy(
        &mut self,
        now: SystemTime,
        holds: impl Fn(&[u8]) -> Option<bool>,
    ) -> Option<Duration> {
        let is_replaced = self.is_replaced();
        for file in self.files.iter_mut().filter(|file| file.pasted > now) {
            // The clock was ahead at the paste. The next start goes by the time of the file.
            file.pasted = now;
            let path = self.folder.join(&file.name);
            if !is_replaced && is_unchanged(&path, &file.mark).unwrap_or(false) {
                let _ = set_time(&path, now);
            }
        }
        let left = |file: &File| {
            let stays = match (holds(&file.mark), file.wiped) {
                (Some(true), _) | (None, false) => STAYS,
                (_, true) => STAYS_WIPED,
                (Some(false), false) => Duration::ZERO,
            };
            stays.saturating_sub(now.duration_since(file.pasted).unwrap_or_default())
        };
        self.remove(|file| left(file).is_zero());
        self.files
            .iter()
            .map(|file| left(file).max(TRY_AGAIN))
            .min()
    }

    /// For the end of the run: nobody would look after the hour of a wiped clip any more.
    pub fn end(&mut self, holds: impl Fn(&[u8]) -> Option<bool>) {
        self.remove(|file| file.wiped);
        self.tidy(SystemTime::now(), holds);
    }

    /// For when nothing of the history may be left to read. A paste that is under way can find its file gone.
    pub fn remove_all(&mut self) {
        for file in &mut self.files {
            // One that cannot be removed now is due at every later look.
            file.pasted = UNIX_EPOCH;
        }
        self.remove(|_| true);
    }

    /// Whether something else is in the place of our folder. What a link leads to is not ours.
    fn is_replaced(&self) -> bool {
        let found = self.folder.symlink_metadata();
        found.is_ok_and(|found| !found.is_dir())
    }

    fn remove(&mut self, mut goes: impl FnMut(&File) -> bool) {
        if self.is_replaced() {
            return;
        }
        let before = self.files.len();
        let files = mem::take(&mut self.files).into_iter();
        let stays =
            |file: &File| !goes(file) || !is_removed(&self.folder.join(&file.name), &file.mark);
        self.files = files.filter(stays).collect();
        if self.files.is_empty() && before > 0 {
            external::remove_empty(&self.folder);
        }
    }
}

/// `false` if it is still there and ours. What somebody has changed stays and is not ours any more.
fn is_removed(path: &Path, mark: &Mark) -> bool {
    let stamp = || -> io::Result<_> {
        let found = path.symlink_metadata()?;
        Ok((found.len(), found.modified()?))
    };
    let before = stamp();
    match is_unchanged(path, mark) {
        // Somebody can have saved while it was read.
        Ok(true) => {
            matches!((before, stamp()), (Ok(before), Ok(now)) if before == now)
                && fs::remove_file(path).is_ok()
        }
        Ok(false) => true,
        Err(e) => e.kind() == io::ErrorKind::NotFound,
    }
}

/// Whether it is a file, and no link to one, with the picture that its name stands for.
fn is_unchanged(path: &Path, mark: &Mark) -> io::Result<bool> {
    let is_file = path.symlink_metadata()?.is_file();
    Ok(is_file && mark_of(&picture(fs::read(path)?).hash()) == *mark)
}

fn set_time(path: &Path, at: SystemTime) -> io::Result<()> {
    fs::File::options().write(true).open(path)?.set_modified(at)
}

fn find(folder: &Path, now: SystemTime) -> Vec<File> {
    let is_folder = fs::symlink_metadata(folder).is_ok_and(|found| found.is_dir());
    let Ok(found) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let ours = |entry: fs::DirEntry| {
        let name = entry.file_name().into_string().ok()?;
        let mark = mark_in(&name)?;
        // Not of what a link leads to.
        let meta = entry.metadata().ok().filter(fs::Metadata::is_file)?;
        Some(File {
            name,
            mark,
            pasted: meta.modified().unwrap_or(now),
            wiped: false,
            only_dragged: false,
        })
    };
    let found = found.flatten().filter(|_| is_folder);
    found.filter_map(ours).collect()
}

/// Whether the file has this content and is no link.
fn holds(path: &Path, bytes: &[u8]) -> bool {
    path.symlink_metadata()
        .is_ok_and(|found| found.is_file() && found.len() == bytes.len() as u64)
        && fs::read(path).is_ok_and(|found| found == bytes)
}

fn picture(png: Vec<u8>) -> Capture {
    Capture {
        formats: vec![Format {
            name: "image/png".into(),
            data: png,
        }],
        source_app: None,
        at: 0,
        origin: Origin::default(),
    }
}

fn mark_of(hash: &[u8; 32]) -> Mark {
    let [a, b, c, d, e, f, ..] = *hash;
    [a, b, c, d, e, f]
}

/// The local date and time, and the mark.
fn name_of(mark: &Mark, now: SystemTime) -> String {
    let since = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let ms = since.as_millis() as i64;
    let time = suggested_name(ms, utc_offset_minutes(ms)).replace(' ', "-");
    let mark: String = mark.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{}-{mark}.png", time.trim_end_matches(".png"))
}

/// The mark in a name from `name_of`, and in no other.
fn mark_in(name: &str) -> Option<Mark> {
    let (time, mark) = name.strip_suffix(".png")?.rsplit_once('-')?;
    let shape = |c: char| if c.is_ascii_digit() { '0' } else { c };
    let is_time = time.chars().map(shape).eq("0000-00-00-00.00.00".chars());
    let is_mark = mark.len() == 12 && mark.chars().all(|c| "0123456789abcdef".contains(c));
    let mark = u64::from_str_radix(mark, 16).ok()?;
    let [_, _, mark @ ..] = mark.to_be_bytes();
    (is_time && is_mark).then_some(mark)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::external::tests::link;

    const DAY: Duration = Duration::from_secs(24 * 60 * 60);
    const MINUTE: Duration = Duration::from_secs(60);

    fn names(folder: &Path) -> Vec<String> {
        let entries = fs::read_dir(folder).into_iter().flatten().flatten();
        let mut names: Vec<_> = entries
            .map(|entry| entry.file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn hash(png: &[u8]) -> [u8; 32] {
        picture(png.to_vec()).hash()
    }

    #[test]
    fn a_name_tells_the_time_and_the_picture_without_a_space() {
        let now = SystemTime::now();
        let mark = mark_of(&hash(b"a picture"));
        let name = name_of(&mark, now);
        assert!(!name.contains(char::is_whitespace), "{name}");
        assert_eq!(mark_in(&name), Some(mark));
        assert_ne!(name_of(&mark, now - 2 * MINUTE), name);

        let ours = "2026-12-25-14.30.05-1f2e3d4c5b6a.png";
        assert_eq!(mark_in(ours), Some([0x1f, 0x2e, 0x3d, 0x4c, 0x5b, 0x6a]));
        for foreign in [
            "2026-12-25-14.30.05-1F2E3D4C5B6A.png",
            "2026-12-25-14.30.05-1f2e3d4c5b6.png",
            "2026-12-25-14.30.05-1f2e3d4c5b6a.jpg",
            "2026-12-25-14.30.05-1f2e3d4c5b6a.png.bak",
            "2026-12-25 14.30.05-1f2e3d4c5b6a.png",
            "x2026-12-25-14.30.05-1f2e3d4c5b6a.png",
            "2026-12-25-14.30.05-+f2e3d4c5b6a.png",
            "2026-12-25-14.30.05.png",
            "1f2e3d4c5b6a.png",
            "holiday.png",
            "",
        ] {
            assert_eq!(mark_in(foreign), None, "{foreign}");
        }
    }

    #[test]
    fn the_same_picture_gives_the_same_file_until_another_program_changes_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut files = PictureFiles::new(dir.path().join("pasted"));
        let now = SystemTime::now();
        let first = files.write(b"one".to_vec(), now - 3 * MINUTE).unwrap();
        assert_eq!(
            files.write(b"one".to_vec(), now - 2 * MINUTE).unwrap(),
            first
        );
        let other = files.write(b"two".to_vec(), now - 2 * MINUTE).unwrap();
        assert_ne!(other, first);
        // Another run knows them too.
        let mut files = PictureFiles::new(dir.path().join("pasted"));
        assert_eq!(
            files.write(b"one".to_vec(), now - 2 * MINUTE).unwrap(),
            first
        );

        fs::write(&first, "six").unwrap();
        let next = files.write(b"one".to_vec(), now - MINUTE).unwrap();
        assert_ne!(next, first);
        assert_eq!(fs::read(&next).unwrap(), b"one");
        assert_eq!(fs::read(&first).unwrap(), b"six");
        fs::remove_file(&next).unwrap();
        assert!(files.write(b"one".to_vec(), now).unwrap().exists());
    }

    #[test]
    fn a_drag_that_came_to_nothing_takes_only_the_files_that_were_made_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("pasted");
        let mut files = PictureFiles::new(folder.clone());
        let now = SystemTime::now();
        let pasted = files.write(b"pasted".to_vec(), now).unwrap();
        let lent = ["pasted", "one", "two"].map(|png| files.lend(png.into(), now).unwrap());
        assert_eq!(lent[0], pasted);
        files.not_taken(&lent[..2]);
        assert!(pasted.exists());
        assert!(!lent[1].exists());
        assert!(lent[2].exists(), "it was in another drag");

        // A program took it, and the next drag came to nothing.
        assert_eq!(files.lend(b"two".to_vec(), now).unwrap(), lent[2]);
        files.not_taken(&lent);
        assert!(lent[2].exists());
        fs::write(&lent[2], "changed").unwrap();
        files.not_taken(&lent);
        assert_eq!(names(&folder).len(), 2);
    }

    #[test]
    fn a_file_goes_with_its_clip_and_at_the_latest_after_seven_days() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("in").join("pasted");
        let now = SystemTime::now();
        let write = |ago: Duration| {
            let mut files = PictureFiles::new(folder.clone());
            files.write(b"one".to_vec(), now - ago).unwrap();
            files
        };
        let there = || names(&folder).len();
        let held = Some(true);
        let gone = Some(false);

        let mut files = write(DAY);
        assert_eq!(files.tidy(now, |_| held), Some(6 * DAY));
        assert_eq!(files.tidy(now, |_| None), Some(6 * DAY));
        assert_eq!(there(), 1);
        let mark = mark_of(&hash(b"one"));
        assert_eq!(files.tidy(now, |asked| Some(asked == mark)), Some(6 * DAY));
        assert_eq!(files.tidy(now, |_| gone), None);
        assert!(!dir.path().join("in").exists(), "the empty folder goes too");

        for holds in [held, None] {
            let mut files = write(7 * DAY);
            assert_eq!(files.tidy(now, |_| holds), None);
            assert_eq!(there(), 0);
            // A new paste begins anew.
            let mut files = write(6 * DAY);
            files.write(b"one".to_vec(), now).unwrap();
            assert_eq!(files.tidy(now, |_| holds), Some(7 * DAY));
            let mut files = PictureFiles::new(folder.clone());
            let left = files.tidy(now, |_| holds).unwrap();
            assert!(left > 7 * DAY - MINUTE, "the next run knows it: {left:?}");
            files.remove_all();
            assert_eq!(there(), 0);
        }
    }

    // The clock was 30 days ahead at the paste, and then it was put right.
    #[test]
    fn a_wrong_clock_keeps_no_file_for_longer_than_seven_days() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("pasted");
        // All of these times have passed.
        let now = SystemTime::now() - 60 * DAY;
        let pasted = || {
            let mut files = PictureFiles::new(folder.clone());
            let file = files.write(b"one".to_vec(), now + 30 * DAY).unwrap();
            set_time(&file, now + 30 * DAY).unwrap();
            (files, file)
        };
        let held = |_: &[u8]| Some(true);

        let (mut files, file) = pasted();
        assert_eq!(files.tidy(now, held), Some(7 * DAY));
        assert_eq!(files.tidy(now + 6 * DAY, held), Some(DAY));
        assert_eq!(files.tidy(now + 7 * DAY, held), None);
        assert!(!file.exists(), "in one run");

        let (_, file) = pasted();
        for day in 0..7 {
            PictureFiles::new(folder.clone()).tidy(now + day * DAY, held);
            assert!(file.exists(), "day {day}");
        }
        PictureFiles::new(folder.clone()).tidy(now + 7 * DAY, held);
        assert!(!file.exists(), "with a start every day");

        // The time of a file that somebody has changed is theirs too.
        let (mut files, file) = pasted();
        fs::write(&file, "an hour of drawing").unwrap();
        set_time(&file, now + 30 * DAY).unwrap();
        files.tidy(now, held);
        let time = file.metadata().unwrap().modified().unwrap();
        assert_eq!(time, now + 30 * DAY);
    }

    #[test]
    fn a_clip_that_goes_with_its_paste_leaves_its_file_for_an_hour() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("pasted");
        let now = SystemTime::now();
        let hour = 60 * MINUTE;
        let mut files = PictureFiles::new(folder.clone());
        files
            .write(b"one".to_vec(), now - hour + 5 * MINUTE)
            .unwrap();
        files.write(b"two".to_vec(), now - 5 * MINUTE).unwrap();
        for png in [b"one", b"two"] {
            files.wiped(&hash(png));
        }
        for holds in [Some(false), None] {
            assert_eq!(files.tidy(now, |_| holds), Some(5 * MINUTE));
            assert_eq!(names(&folder).len(), 2);
        }
        assert_eq!(
            files.tidy(now + 5 * MINUTE, |_| Some(false)),
            Some(50 * MINUTE)
        );
        assert_eq!(names(&folder).len(), 1);
        // The same picture is in the history again.
        assert_eq!(
            files.tidy(now + hour, |_| Some(true)),
            Some(7 * DAY - hour - 5 * MINUTE)
        );
        files.end(|_| Some(true));
        assert_eq!(names(&folder).len(), 0);
    }

    #[test]
    fn the_end_leaves_only_files_of_clips_that_stay() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("pasted");
        let mut files = PictureFiles::new(folder.clone());
        let now = SystemTime::now();
        let stays = files.write(b"one".to_vec(), now).unwrap();
        files.write(b"two".to_vec(), now).unwrap();
        let mark = mark_of(&hash(b"one"));
        files.end(|asked| Some(asked == mark));
        assert_eq!(names(&folder).len(), 1);
        assert!(stays.exists());
    }

    #[test]
    fn what_is_not_ours_is_never_touched() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("pasted");
        fs::create_dir(&folder).unwrap();
        let theirs = dir.path().join("theirs");
        fs::create_dir(&theirs).unwrap();
        fs::write(folder.join("holiday.png"), "x").unwrap();
        fs::create_dir(folder.join("2026-12-25-14.30.05-000000000001.png")).unwrap();
        let linked = folder.join("2026-12-25-14.30.05-000000000002.png");
        link(&theirs, &linked);
        let before = names(&folder);

        let mut files = PictureFiles::new(folder.clone());
        assert_eq!(files.tidy(SystemTime::now(), |_| Some(false)), None);
        let ours = files.write(b"one".to_vec(), SystemTime::now()).unwrap();
        // Somebody puts something else in the place of ours.
        fs::remove_file(&ours).unwrap();
        fs::create_dir(&ours).unwrap();
        files.remove_all();
        assert!(ours.is_dir());
        fs::remove_dir(&ours).unwrap();
        assert_eq!(names(&folder), before);
        assert!(theirs.is_dir() && linked.symlink_metadata().is_ok());
    }

    // "Save" in a picture editor goes to the path that was pasted.
    #[test]
    fn a_file_that_somebody_has_changed_stays_for_good() {
        let hour = 60 * MINUTE;
        let clean_ups: [fn(&mut PictureFiles, SystemTime); 6] = [
            |files, now| assert_eq!(files.tidy(now, |_| Some(false)), None),
            |files, now| assert_eq!(files.tidy(now + 8 * DAY, |_| Some(true)), None),
            |files, now| {
                files.wiped(&hash(b"one"));
                assert_eq!(files.tidy(now + 60 * MINUTE, |_| None), None);
            },
            |files, _| files.end(|_| Some(false)),
            |files, _| {
                files.wiped(&hash(b"one"));
                files.end(|_| Some(true));
            },
            |files, _| files.remove_all(),
        ];
        // The last one is as long as the picture, and its time is put back.
        for (saved, puts_time_back) in [("an hour of drawing", false), ("", false), ("six", true)] {
            for clean_up in clean_ups {
                for is_next_run in [false, true] {
                    let dir = tempfile::tempdir().unwrap();
                    let folder = dir.path().join("pasted");
                    let now = SystemTime::now() - 30 * DAY;
                    let mut files = PictureFiles::new(folder.clone());
                    let theirs = files.write(b"one".to_vec(), now - hour).unwrap();
                    set_time(&theirs, now - hour).unwrap();
                    fs::write(&theirs, saved).unwrap();
                    let time = if puts_time_back { hour } else { MINUTE };
                    set_time(&theirs, now - time).unwrap();
                    if is_next_run {
                        files = PictureFiles::new(folder.clone());
                    }
                    clean_up(&mut files, now);
                    assert_eq!(fs::read_to_string(&theirs).unwrap(), saved);
                    assert!(files.files.is_empty(), "it is not ours any more");

                    let ours = files.write(b"one".to_vec(), now).unwrap();
                    files.remove_all();
                    assert!(!ours.exists());
                    assert_eq!(fs::read_to_string(&theirs).unwrap(), saved);
                }
            }
        }
    }

    #[test]
    fn a_changed_file_keeps_its_name_when_the_picture_is_pasted_again_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut files = PictureFiles::new(dir.path().join("pasted"));
        let now = SystemTime::now() - DAY;
        let mut all = Vec::new();
        for n in 0..3 {
            let next = files.write(b"one".to_vec(), now).unwrap();
            assert_eq!(fs::read(&next).unwrap(), b"one");
            fs::write(&next, format!("change {n}")).unwrap();
            all.push(next);
        }
        for (n, path) in all.iter().enumerate() {
            assert_eq!(fs::read_to_string(path).unwrap(), format!("change {n}"));
        }
    }

    #[test]
    fn a_folder_that_is_a_link_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let theirs = dir.path().join("theirs");
        fs::create_dir(&theirs).unwrap();
        let name = "2026-12-25-14.30.05-1f2e3d4c5b6a.png";
        fs::write(theirs.join(name), "x").unwrap();
        let folder = dir.path().join("pasted");
        link(&theirs, &folder);
        let mut files = PictureFiles::new(folder);
        assert_eq!(files.tidy(SystemTime::now(), |_| Some(false)), None);
        assert!(files.write(b"one".to_vec(), SystemTime::now()).is_err());
        assert_eq!(names(&theirs), [name]);
    }

    #[test]
    fn a_folder_that_becomes_a_link_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("pasted");
        let theirs = dir.path().join("theirs");
        let now = SystemTime::now() - DAY;
        let mut files = PictureFiles::new(folder.clone());
        let ours = files.write(b"one".to_vec(), now).unwrap();
        let there = theirs.join(ours.file_name().unwrap());
        fs::rename(&folder, &theirs).unwrap();
        link(&theirs, &folder);

        assert!(files.tidy(now, |_| Some(false)).is_some());
        files.end(|_| Some(false));
        files.remove_all();
        assert!(there.exists(), "it is no file in our folder");
        assert!(files.write(b"one".to_vec(), now).is_err());

        // Once the folder is back, the clearing is made up for.
        fs::remove_dir(&folder)
            .or_else(|_| fs::remove_file(&folder))
            .unwrap();
        fs::rename(&theirs, &folder).unwrap();
        assert_eq!(files.tidy(now, |_| Some(true)), None);
        assert!(!folder.exists());
    }

    #[test]
    fn only_the_usual_history_has_its_files_outside_of_its_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let home = resolve(dir.path()).unwrap();
        let usual = home.join("AppData/Roaming/Hoardling");
        fs::create_dir_all(&usual).unwrap();
        let place = home.join(".hoardling");
        let folder = |data: &Path| folder_with(data, &usual, place.clone());
        assert_eq!(folder(&usual), place.join("pasted"));
        for other in ["AppData/Roaming/Work", "stick/data"] {
            let other = home.join(other);
            assert_eq!(folder(&other), other.join("pasted"));
        }
    }
}
