//! The files behind the paths that are pasted in place of pictures. The worker of the history owns them.

use crate::data_folder::resolve;
use crate::external;
use crate::images::suggested_name;
use crate::peers::private_folder;
use hoardling_core::{Capture, Format, Origin};
use hoardling_sys::utc_offset_minutes;
use hoardling_sys::volume::create_private_file;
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
}

/// Where they lie for a Hoardling that has its history in `data`. What we choose of the path has no
/// space in it, since it often goes into a terminal.
pub fn folder(data: &Path) -> PathBuf {
    let home = std::env::var_os("HOME").filter(|_| cfg!(target_os = "macos"));
    let folder = folder_with(data, home.map(PathBuf::from));
    std::path::absolute(&folder).unwrap_or(folder)
}

/// `home` is only for macOS, where the usual data folder has a space in its path.
fn folder_with(data: &Path, home: Option<PathBuf>) -> PathBuf {
    let is_usual = |home: &PathBuf| {
        let usual = home.join("Library/Application Support/Hoardling");
        resolve(&usual).is_ok_and(|usual| usual == data)
    };
    let place = match home.filter(is_usual) {
        Some(home) => home.join("Library/Caches/cc.tinywifi.hoardling"),
        None => external::folder(data),
    };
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
        let clip = Capture {
            formats: vec![Format {
                name: "image/png".into(),
                data: png,
            }],
            source_app: None,
            at: 0,
            origin: Origin::default(),
        };
        let mark = mark_of(&clip.hash());
        let png = &clip.formats[0].data;
        let same =
            |file: &&mut File| file.mark == mark && holds(&self.folder.join(&file.name), png);
        if let Some(file) = self.files.iter_mut().find(same) {
            let path = self.folder.join(&file.name);
            file.pasted = now;
            file.wiped = false;
            // For the next start. Without it the file goes earlier.
            let open = fs::File::options().write(true).open(&path);
            let _ = open.and_then(|open| open.set_modified(now));
            return Ok(path);
        }
        if let Some(parent) = self.folder.parent() {
            fs::create_dir_all(parent)?;
        }
        private_folder(&self.folder, &self.is_private)?;
        let name = name_of(&mark, now);
        let path = self.folder.join(&name);
        let mut file = create_private_file(&path)?;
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
        });
        Ok(path)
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
        self.remove(|_| true);
    }

    fn remove(&mut self, mut goes: impl FnMut(&File) -> bool) {
        let before = self.files.len();
        let files = mem::take(&mut self.files).into_iter();
        let stays = |file: &File| !goes(file) || !is_removed(&self.folder.join(&file.name));
        self.files = files.filter(stays).collect();
        if self.files.is_empty() && before > 0 {
            external::remove_empty(&self.folder);
        }
    }
}

/// `false` if it is still there.
fn is_removed(path: &Path) -> bool {
    match path.symlink_metadata() {
        Ok(found) if found.is_file() => fs::remove_file(path).is_ok(),
        // Something else has taken its name, and that is not ours.
        Ok(_) => true,
        Err(e) => e.kind() == io::ErrorKind::NotFound,
    }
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
            pasted: meta.modified().map_or(now, |at| at.min(now)),
            wiped: false,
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
        let formats = vec![Format {
            name: "image/png".into(),
            data: png.to_vec(),
        }];
        let clip = Capture {
            formats,
            source_app: None,
            at: 0,
            origin: Origin::default(),
        };
        clip.hash()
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
    fn the_folder_is_in_the_caches_of_a_mac_and_in_the_data_folder_of_a_portable_copy() {
        let dir = tempfile::tempdir().unwrap();
        let home = resolve(dir.path()).unwrap();
        let usual = home.join("Library/Application Support/Hoardling");
        fs::create_dir_all(&usual).unwrap();
        let caches = home.join("Library/Caches/cc.tinywifi.hoardling/pasted");
        assert_eq!(folder_with(&usual, Some(home.clone())), caches);
        let portable = home.join("stick/data");
        assert_eq!(folder_with(&portable, Some(home)), portable.join("pasted"));
        assert_eq!(folder_with(&portable, None), portable.join("pasted"));
    }
}
