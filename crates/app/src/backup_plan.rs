//! When a scheduled backup runs and which old backups go.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::settings::{Every, ScheduledBackup};

/// In the data folder: tells our backups from those of another copy, and is locked while we work.
const ID_FILE: &str = "backup-id";
const DAY: u64 = 24 * 60 * 60;
const FIRST_PAUSE: Duration = Duration::from_secs(60);
const LONGEST_PAUSE: Duration = Duration::from_secs(60 * 60);
/// What the settings accept, and what they use for a number outside it.
const MOST_KEPT: u32 = 100;

const NO_FOLDER: &str = "Choose a folder for backups in the settings.";
const MISSING: &str = "The backup folder was not found. Connect its drive or choose another folder. It will be tried again.";
const NOT_WRITABLE: &str = "The backup folder cannot be written to. Allow writing or choose another folder. It will be tried again.";
const FULL: &str =
    "The backup folder is full. Make room or choose another folder. It will be tried again.";
const NOT_READABLE: &str =
    "The new backup could not be read back, so the older ones were kept. It will be tried again.";
const FAILED: &str = "The backup could not be made. Check the backup folder or choose another. It will be tried again.";
const OWN_FOLDER: &str = "The backup could not be made because Hoardling cannot write to its own data folder. It will be tried again.";

/// How long until a backup is due, given when the good ones were made. `None` means never.
///
/// A backup less than one interval away from `now`, before or after it, holds the next one back.
/// So one dated far in the future by a wrong clock stops nothing, and the one made now counts.
pub fn due_in(
    made: impl IntoIterator<Item = SystemTime>,
    every: Every,
    now: SystemTime,
) -> Option<Duration> {
    let interval = interval(every)?;
    let wait = made
        .into_iter()
        .filter_map(|made| match now.duration_since(made) {
            Ok(age) => interval.checked_sub(age),
            Err(ahead) => {
                let ahead = ahead.duration();
                (ahead < interval).then(|| interval + ahead)
            }
        });
    Some(wait.max().unwrap_or(Duration::ZERO))
}

fn interval(every: Every) -> Option<Duration> {
    match every {
        Every::Off => None,
        Every::Day => Some(Duration::from_secs(DAY)),
        Every::Week => Some(Duration::from_secs(7 * DAY)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Scheduled backups are switched off.
    Off,
    /// All is well and nothing is due.
    Waiting,
    Made(PathBuf),
    /// Another run has not finished.
    Busy,
    /// `tell` is set the first time only.
    Failed {
        tell: Option<&'static str>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    pub step: Step,
    /// When to call `run` again. `None`: not before the settings change.
    pub again_in: Option<Duration>,
}

struct Failure {
    at: SystemTime,
    pause: Duration,
    folder: String,
    told: &'static str,
}

/// Keep one for as long as the app runs.
pub struct BackupPlan {
    data_dir: PathBuf,
    failure: Option<Failure>,
}

impl BackupPlan {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            failure: None,
        }
    }

    /// Makes a backup if one is due and then removes the ones that are too many.
    ///
    /// `write` writes the whole history to a path that does not exist yet. `check` says whether a
    /// path opens as a history of ours and must not change it or create anything.
    pub fn run(
        &mut self,
        settings: &ScheduledBackup,
        now: SystemTime,
        write: impl FnMut(&Path) -> io::Result<()>,
        check: impl Fn(&Path) -> bool,
    ) -> Ran {
        self.run_on(&RealDisk, settings, now, write, check)
    }

    fn run_on(
        &mut self,
        disk: &impl Disk,
        settings: &ScheduledBackup,
        now: SystemTime,
        mut write: impl FnMut(&Path) -> io::Result<()>,
        check: impl Fn(&Path) -> bool,
    ) -> Ran {
        let Some(interval) = interval(settings.every) else {
            self.failure = None;
            return Ran {
                step: Step::Off,
                again_in: None,
            };
        };
        // Another folder is another try, and is told about afresh.
        self.failure.take_if(|f| f.folder != settings.folder);
        if let Some(failure) = &self.failure {
            // Either way round, so that a clock set back does not stretch the pause.
            let since = match now.duration_since(failure.at) {
                Ok(since) => since,
                Err(ahead) => ahead.duration(),
            };
            if let Some(left) = failure.pause.checked_sub(since).filter(|d| !d.is_zero()) {
                return Ran {
                    step: Step::Failed { tell: None },
                    again_in: Some(left),
                };
            }
        }
        match self.attempt(disk, settings, interval, now, &mut write, &check) {
            Ok((step, again_in)) => {
                if step != Step::Busy {
                    self.failure = None;
                }
                Ran {
                    step,
                    again_in: Some(again_in),
                }
            }
            Err(sentence) => {
                let before = self.failure.as_ref();
                let pause = before.map_or(FIRST_PAUSE, |f| (f.pause * 2).min(LONGEST_PAUSE));
                let tell = (before.is_none_or(|f| f.told != sentence)).then_some(sentence);
                self.failure = Some(Failure {
                    at: now,
                    pause,
                    folder: settings.folder.clone(),
                    told: sentence,
                });
                Ran {
                    step: Step::Failed { tell },
                    again_in: Some(pause),
                }
            }
        }
    }

    fn attempt(
        &self,
        disk: &impl Disk,
        settings: &ScheduledBackup,
        interval: Duration,
        now: SystemTime,
        write: &mut impl FnMut(&Path) -> io::Result<()>,
        check: &impl Fn(&Path) -> bool,
    ) -> Result<(Step, Duration), &'static str> {
        // A relative path would depend on where the app was started from.
        let folder = Path::new(&settings.folder);
        if !folder.is_absolute() {
            return Err(NO_FOLDER);
        }
        // Locked until the end of this function, or until the process dies.
        let Some((_lock, tag)) = lock_and_tag(&self.data_dir).map_err(|_| OWN_FOLDER)? else {
            return Ok((Step::Busy, FIRST_PAUSE));
        };
        let prefix = format!("hoardling-backup-{tag}-");
        let names = disk.list(folder).map_err(|e| sentence(&e))?;
        // We hold the lock, so no temporary file of ours belongs to a running backup.
        for name in names.iter().filter(|name| is_leftover(name, &prefix)) {
            let _ = disk.remove(&folder.join(name));
        }
        let mut ours: Vec<Backup> = names
            .iter()
            .filter_map(|name| Backup::named(folder, name, &prefix))
            .collect();
        ours.sort_by_key(|b| std::cmp::Reverse(b.number));

        let holds_back = |b: &&Backup| {
            due_in([b.made], settings.every, now) > Some(Duration::ZERO) && check(&b.path)
        };
        let recent = ours.iter().filter(holds_back).map(|b| b.made);
        if let Some(wait) = due_in(recent, settings.every, now).filter(|d| !d.is_zero()) {
            return Ok((Step::Waiting, wait));
        }

        let number = ours.first().map_or(1, |b| b.number.saturating_add(1));
        let seconds = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let name = format!("{prefix}{number:06}-{seconds}.db");
        let path = folder.join(&name);
        let temporary = folder.join(format!("{name}.tmp"));
        let written = write(&temporary).map_err(|e| sentence(&e)).and_then(|()| {
            if !check(&temporary) {
                return Err(NOT_READABLE);
            }
            disk.flush(&temporary)
                .and_then(|()| disk.rename(&temporary, &path))
                .map_err(|e| sentence(&e))
        });
        if let Err(sentence) = written {
            for suffix in LEFTOVERS {
                let _ = disk.remove(&folder.join(format!("{name}{suffix}")));
            }
            return Err(sentence);
        }

        // Old ones go only once the new name is on the disk. Some file systems cannot say.
        let lasting = match disk.flush_folder(folder) {
            Ok(()) => true,
            Err(e) => matches!(
                e.kind(),
                io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
            ),
        };
        if lasting {
            let keep = match settings.keep {
                n @ 1..=MOST_KEPT => n,
                _ => MOST_KEPT,
            };
            let too_many = ours
                .iter()
                .filter(|b| check(&b.path))
                .skip(keep as usize - 1);
            for old in too_many {
                // One that stays now is tried again after the next backup.
                let _ = disk.remove(&old.path);
            }
        }
        Ok((Step::Made(path), interval))
    }
}

/// What a backup in the making can leave behind, the database's own side files included.
const LEFTOVERS: [&str; 4] = [".tmp", ".tmp-journal", ".tmp-wal", ".tmp-shm"];

/// A file that has a name we gave. Whether it is one of ours is for `check` to say.
struct Backup {
    /// Counts up with each backup, so that the order does not depend on the clock.
    number: u64,
    made: SystemTime,
    path: PathBuf,
}

impl Backup {
    fn named(folder: &Path, name: &str, prefix: &str) -> Option<Backup> {
        let (number, seconds) = name
            .strip_prefix(prefix)?
            .strip_suffix(".db")?
            .split_once('-')?;
        let digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
        if !digits(number) || !digits(seconds) {
            return None;
        }
        Some(Backup {
            number: number.parse().ok()?,
            made: UNIX_EPOCH.checked_add(Duration::from_secs(seconds.parse().ok()?))?,
            path: folder.join(name),
        })
    }
}

fn is_leftover(name: &str, prefix: &str) -> bool {
    name.starts_with(prefix)
        && LEFTOVERS
            .iter()
            .any(|suffix| name.ends_with(&format!(".db{suffix}")))
}

/// Unlocks by name: a program that another thread is starting holds a copy of the handle for a
/// moment, and closing ours alone would leave the lock taken.
struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// `None` when another run holds the lock. The tag depends on the data folder's own path too, so
/// that a copy of that folder is a different copy of the app.
fn lock_and_tag(data_dir: &Path) -> io::Result<Option<(Lock, String)>> {
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(data_dir.join(ID_FILE))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(None),
        Err(TryLockError::Error(e)) => return Err(e),
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    if bytes.len() != 16 || !bytes.iter().all(u8::is_ascii_hexdigit) {
        bytes = format!("{:016x}", RandomState::new().hash_one(SystemTime::now())).into_bytes();
        file.set_len(0)?;
        file.rewind()?;
        file.write_all(&bytes)?;
        file.sync_all()?;
    }
    bytes.extend_from_slice(data_dir.as_os_str().as_encoded_bytes());
    let tag = blake3::hash(&bytes).to_hex()[..16].to_string();
    Ok(Some((Lock(file), tag)))
}

fn sentence(error: &io::Error) -> &'static str {
    use io::ErrorKind::*;
    match error.kind() {
        NotFound | NotADirectory => MISSING,
        PermissionDenied | ReadOnlyFilesystem => NOT_WRITABLE,
        StorageFull | QuotaExceeded | FileTooLarge => FULL,
        _ => FAILED,
    }
}

/// The calls on the backup folder, so that a test can make each of them fail.
trait Disk {
    /// The file names in a folder.
    fn list(&self, folder: &Path) -> io::Result<Vec<String>>;
    fn flush(&self, file: &Path) -> io::Result<()>;
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn flush_folder(&self, folder: &Path) -> io::Result<()>;
    fn remove(&self, file: &Path) -> io::Result<()>;
}

struct RealDisk;

impl Disk for RealDisk {
    fn list(&self, folder: &Path) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in fs::read_dir(folder)? {
            // A name that is not text is none of ours.
            if let Ok(name) = entry?.file_name().into_string() {
                names.push(name);
            }
        }
        Ok(names)
    }

    fn flush(&self, file: &Path) -> io::Result<()> {
        OpenOptions::new().write(true).open(file)?.sync_all()
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    // Windows cannot open a folder this way.
    fn flush_folder(&self, folder: &Path) -> io::Result<()> {
        if cfg!(unix) {
            File::open(folder)?.sync_all()?;
        }
        Ok(())
    }

    fn remove(&self, file: &Path) -> io::Result<()> {
        fs::remove_file(file)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io::ErrorKind;

    use super::*;

    const GOOD: &str = "ours";

    fn at(days: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs((1000 + days) * DAY)
    }

    fn days(n: u64) -> Duration {
        Duration::from_secs(n * DAY)
    }

    fn check(path: &Path) -> bool {
        fs::read_to_string(path).is_ok_and(|text| text.starts_with(GOOD))
    }

    fn write(path: &Path) -> io::Result<()> {
        fs::write(path, GOOD)
    }

    struct Setup {
        data: tempfile::TempDir,
        folder: tempfile::TempDir,
        plan: BackupPlan,
        settings: ScheduledBackup,
    }

    impl Setup {
        fn new(keep: u32) -> Self {
            let data = tempfile::tempdir().unwrap();
            let folder = tempfile::tempdir().unwrap();
            Setup {
                plan: BackupPlan::new(data.path().to_path_buf()),
                settings: ScheduledBackup {
                    every: Every::Day,
                    folder: folder.path().to_str().unwrap().to_string(),
                    keep,
                },
                data,
                folder,
            }
        }

        fn run(&mut self, day: u64) -> Ran {
            self.plan.run(&self.settings, at(day), write, check)
        }

        fn made(&mut self, day: u64) -> PathBuf {
            match self.run(day).step {
                Step::Made(path) => path,
                other => panic!("day {day}: {other:?}"),
            }
        }

        fn names(&self) -> Vec<String> {
            let mut names = RealDisk.list(self.folder.path()).unwrap();
            names.sort();
            names
        }
    }

    #[test]
    fn due_after_one_interval_and_never_when_off() {
        assert_eq!(due_in([], Every::Off, at(0)), None);
        assert_eq!(due_in([], Every::Day, at(0)), Some(Duration::ZERO));
        assert_eq!(due_in([at(0)], Every::Day, at(0)), Some(days(1)));
        assert_eq!(due_in([at(0)], Every::Day, at(1)), Some(Duration::ZERO));
        assert_eq!(due_in([at(0), at(3)], Every::Week, at(4)), Some(days(6)));
    }

    #[test]
    fn wrong_clocks_neither_stop_nor_repeat_backups() {
        // Far ahead: ignored. Slightly ahead: waits less than two intervals.
        assert_eq!(due_in([at(400)], Every::Day, at(0)), Some(Duration::ZERO));
        assert_eq!(due_in([at(400), at(0)], Every::Day, at(0)), Some(days(1)));
        let slightly = at(0) + Duration::from_secs(60);
        assert_eq!(
            due_in([slightly], Every::Day, at(0)),
            Some(days(1) + Duration::from_secs(60))
        );
    }

    #[test]
    fn backup_runs_when_due() {
        let mut s = Setup::new(5);
        s.made(0);
        assert_eq!(s.run(0).step, Step::Waiting);
        assert_eq!(s.run(0).again_in, Some(days(1)));
        s.made(1);
        assert_eq!(s.names().len(), 2);
    }

    #[test]
    fn off_touches_nothing() {
        let mut s = Setup::new(5);
        s.settings.every = Every::Off;
        let ran = s.run(0);
        assert_eq!((ran.step, ran.again_in), (Step::Off, None));
        assert!(s.names().is_empty());
        assert!(!s.data.path().join(ID_FILE).exists());
    }

    #[test]
    fn old_backups_go_but_the_newest_stays() {
        let mut s = Setup::new(2);
        let made: Vec<_> = (0..4).map(|day| s.made(day)).collect();
        assert!(!made[0].exists() && !made[1].exists());
        assert!(made[2].exists() && made[3].exists());
    }

    #[test]
    fn a_clock_set_back_keeps_the_latest_written() {
        let mut s = Setup::new(1);
        s.made(500);
        let after = s.made(3);
        assert_eq!(s.names(), [after.file_name().unwrap().to_str().unwrap()]);
        assert_eq!(s.run(3).step, Step::Waiting);
    }

    #[test]
    fn a_wrong_number_to_keep_removes_nothing() {
        for keep in [0, MOST_KEPT + 1, u32::MAX] {
            let mut s = Setup::new(keep);
            for day in 0..3 {
                s.made(day);
            }
            assert_eq!(s.names().len(), 3, "{keep}");
        }
    }

    #[test]
    fn foreign_files_in_the_folder_are_left_alone() {
        let mut s = Setup::new(1);
        let first = s.made(0);
        let name = first.file_name().unwrap().to_str().unwrap();
        let foreign = [
            "notes.txt".to_string(),
            "history.db".to_string(),
            "x.tmp".to_string(),
            format!("copy of {name}"),
            name.replace(".db", " (2).db"),
        ];
        for other in &foreign {
            fs::write(s.folder.path().join(other), GOOD).unwrap();
        }
        // Our name on something that does not open as ours.
        let broken = s.folder.path().join(name.replace("-000001-", "-000000-"));
        fs::write(&broken, "something else").unwrap();
        s.made(1);
        s.made(2);
        assert!(foreign.iter().all(|f| s.folder.path().join(f).exists()));
        assert!(broken.exists() && !first.exists());
        assert_eq!(s.names().len(), foreign.len() + 2);
    }

    #[test]
    fn a_broken_backup_does_not_hold_the_next_one_back() {
        let mut s = Setup::new(5);
        fs::write(s.made(0), "damaged").unwrap();
        s.made(0);
    }

    #[test]
    fn two_copies_keep_their_own_backups() {
        let mut one = Setup::new(1);
        let mut two = Setup::new(1);
        two.settings.folder = one.settings.folder.clone();
        let first = one.made(0);
        let other = two.made(0);
        let second = one.made(1);
        assert!(other.exists() && second.exists() && !first.exists());
    }

    #[test]
    fn a_copied_data_folder_is_another_copy() {
        let mut one = Setup::new(1);
        let mut two = Setup::new(1);
        two.settings.folder = one.settings.folder.clone();
        let first = one.made(0);
        fs::copy(one.data.path().join(ID_FILE), two.data.path().join(ID_FILE)).unwrap();
        two.made(0);
        assert!(first.exists());
    }

    #[test]
    fn leftovers_go_but_not_those_of_a_running_backup() {
        let mut s = Setup::new(5);
        let made = s.made(0);
        let ours = format!("{}.tmp", made.display());
        let journal = format!("{ours}-journal");
        fs::write(&ours, "half").unwrap();
        fs::write(&journal, "half").unwrap();

        let running = File::open(s.data.path().join(ID_FILE)).unwrap();
        running.lock().unwrap();
        assert_eq!(s.run(5).step, Step::Busy);
        assert!(Path::new(&ours).exists());
        drop(running);

        assert_eq!(s.run(0).step, Step::Waiting);
        assert!(!Path::new(&ours).exists() && !Path::new(&journal).exists());
        assert!(made.exists());
    }

    #[test]
    fn missing_folder_is_reported_once() {
        let mut s = Setup::new(5);
        let folder = s.folder.path().join("unplugged");
        s.settings.folder = folder.to_str().unwrap().to_string();
        let mut now = at(0);
        let mut pauses = Vec::new();
        for attempt in 0..9 {
            let ran = s.plan.run(&s.settings, now, write, check);
            let tell = (attempt == 0).then_some(MISSING);
            assert_eq!(ran.step, Step::Failed { tell }, "{attempt}");
            let pause = ran.again_in.unwrap();
            // Asking early changes nothing.
            let early = s.plan.run(&s.settings, now + pause / 2, write, check);
            assert_eq!(early.again_in, Some(pause - pause / 2));
            pauses.push(pause.as_secs() / 60);
            now += pause;
        }
        assert_eq!(pauses, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
        assert!(!folder.exists());
        fs::create_dir(&folder).unwrap();
        let ran = s.plan.run(&s.settings, now, write, check);
        assert!(matches!(ran.step, Step::Made(_)));
    }

    #[test]
    fn a_new_folder_or_a_clock_set_back_ends_the_pause() {
        let mut s = Setup::new(5);
        let good = s.settings.folder.clone();
        s.settings.folder = format!("{good}/gone");
        s.run(10);
        assert!(matches!(s.run(3).step, Step::Failed { .. }));
        assert_eq!(s.run(3).again_in, Some(FIRST_PAUSE * 2));
        s.settings.folder = good;
        s.made(3);
    }

    #[test]
    fn a_folder_that_is_not_chosen_is_not_guessed() {
        for folder in ["", "backups"] {
            let mut s = Setup::new(5);
            s.settings.folder = folder.to_string();
            assert_eq!(
                s.run(0).step,
                Step::Failed {
                    tell: Some(NO_FOLDER)
                }
            );
        }
    }

    #[test]
    fn a_failed_write_keeps_the_old_ones_and_says_why() {
        let cases = [
            (ErrorKind::StorageFull, FULL),
            (ErrorKind::PermissionDenied, NOT_WRITABLE),
            (ErrorKind::Other, FAILED),
        ];
        for (kind, sentence) in cases {
            let mut s = Setup::new(1);
            let old = s.made(0);
            let failing = |path: &Path| {
                fs::write(path, "half")?;
                Err(kind.into())
            };
            let ran = s.plan.run(&s.settings, at(1), failing, check);
            assert_eq!(
                ran.step,
                Step::Failed {
                    tell: Some(sentence)
                }
            );
            assert!(old.exists());
            assert_eq!(s.names().len(), 1);
        }
    }

    #[test]
    fn a_backup_that_does_not_open_is_not_kept() {
        let mut s = Setup::new(1);
        let old = s.made(0);
        let garbage = |path: &Path| fs::write(path, "garbage");
        let ran = s.plan.run(&s.settings, at(1), garbage, check);
        assert_eq!(
            ran.step,
            Step::Failed {
                tell: Some(NOT_READABLE)
            }
        );
        assert!(old.exists());
        assert_eq!(s.names().len(), 1);
    }

    /// Fails the nth call, or with `dead` every call from the nth on, as after a crash.
    struct FailingDisk {
        nth: usize,
        dead: bool,
        calls: Cell<usize>,
    }

    impl FailingDisk {
        fn step(&self) -> io::Result<()> {
            let call = self.calls.replace(self.calls.get() + 1);
            if call == self.nth || (self.dead && call > self.nth) {
                return Err(io::Error::other("injected"));
            }
            Ok(())
        }
    }

    impl Disk for FailingDisk {
        fn list(&self, folder: &Path) -> io::Result<Vec<String>> {
            self.step()?;
            RealDisk.list(folder)
        }
        fn flush(&self, file: &Path) -> io::Result<()> {
            self.step()?;
            RealDisk.flush(file)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.step()?;
            RealDisk.rename(from, to)
        }
        fn flush_folder(&self, folder: &Path) -> io::Result<()> {
            self.step()?;
            RealDisk.flush_folder(folder)
        }
        fn remove(&self, file: &Path) -> io::Result<()> {
            self.step()?;
            RealDisk.remove(file)
        }
    }

    #[test]
    fn no_failure_loses_the_newest_good_backup() {
        // Steps: each call on the folder, then the write, then each check.
        for dead in [false, true] {
            for nth in 0..20 {
                let mut s = Setup::new(1);
                let old = s.made(0);
                let disk = FailingDisk {
                    nth,
                    dead,
                    calls: Cell::new(0),
                };
                let writes = |path: &Path| {
                    fs::write(path, "ha")?;
                    disk.step()?;
                    write(path)
                };
                let checks = |path: &Path| disk.step().is_ok() && check(path);
                let ran = s.plan.run_on(&disk, &s.settings, at(1), writes, checks);
                let new = match &ran.step {
                    Step::Made(path) => Some(path.clone()),
                    _ => None,
                };
                assert!(
                    new.as_deref().is_some_and(check) || check(&old),
                    "{nth} {dead}"
                );
                // The next good run tidies up and leaves exactly the newest one.
                s.made(3);
                assert_eq!(s.names().len(), 1, "{nth} {dead}: {:?}", s.names());
            }
        }
    }
}
