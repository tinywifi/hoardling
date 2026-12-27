// What is left when a change, a restore or a new beginning ends at any moment, or on a full drive. The
// files are laid out as an ended program leaves them, or a program is really killed.
use hoardling_core::lock::{self, DbKey, Found};
use hoardling_core::{
    Capture, Changed, Error, Format, Limits, Origin, Rescue, Store, Unlock, restore,
};
use std::collections::BTreeSet;
use std::fs;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const PASSWORD: &str = "correct horse";
const MARK: &str = "readable-mark";

fn clip(text: &str, at: i64) -> Capture {
    Capture {
        formats: vec![Format {
            name: "text/plain".into(),
            data: text.as_bytes().to_vec(),
        }],
        source_app: Some("notes".into()),
        at,
        origin: Origin::default(),
    }
}

fn body(name: &str, i: i64) -> String {
    format!("{MARK} {name} {i} {}", "lorem ipsum ".repeat(60))
}

fn fill(store: &mut Store, name: &str, clips: i64) {
    for i in 1..=clips {
        store.add(&clip(&body(name, i), i)).unwrap();
    }
    let mut big = clip("", clips + 1);
    big.formats[0].name = "win:Big".into();
    big.formats[0].data = format!("{MARK} {name} big ").repeat(4000).into_bytes();
    store.add(&big).unwrap();
}

struct Sample {
    plain: Vec<u8>,
    encrypted: Vec<u8>,
    key_file: Vec<u8>,
    key: [u8; 32],
}

fn make(name: &str) -> Sample {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let mut store = Store::open(&path).unwrap().store;
    fill(&mut store, name, 60);
    drop(store);
    let plain = fs::read(&path).unwrap();
    let mut store = Store::open(&path).unwrap().store;
    let done = store.encrypt(PASSWORD);
    assert!(done.refused.is_none() && done.closed.is_none());
    let key = *store.key().unwrap().bytes();
    drop(store);
    Sample {
        plain,
        encrypted: fs::read(&path).unwrap(),
        key_file: fs::read(dir.path().join("clips.db.key")).unwrap(),
        key,
    }
}

fn mine() -> &'static Sample {
    static MINE: OnceLock<Sample> = OnceLock::new();
    MINE.get_or_init(|| make("mine"))
}

fn backup() -> &'static Sample {
    static BACKUP: OnceLock<Sample> = OnceLock::new();
    BACKUP.get_or_init(|| make("backup"))
}

fn put(dir: &Path, name: &str, sample: &Sample, encrypted: bool) -> PathBuf {
    let path = dir.join(name);
    if encrypted {
        fs::write(&path, &sample.encrypted).unwrap();
        fs::write(dir.join(format!("{name}.key")), &sample.key_file).unwrap();
    } else {
        fs::write(&path, &sample.plain).unwrap();
    }
    path
}

fn names(dir: &Path) -> Vec<String> {
    let files = fs::read_dir(dir).unwrap();
    let mut names: Vec<String> = files
        .map(|file| file.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.ends_with(".lock"))
        .collect();
    names.sort();
    names
}

// Hoardling writes the version last.
fn unfinished(sample: &Sample) -> Vec<u8> {
    let mut copy = sample.plain.clone();
    copy[60..64].fill(0);
    copy
}

fn texts(store: &Store) -> BTreeSet<String> {
    let rows = store.recent(1000, None).unwrap();
    let texts = rows.iter().map(|row| {
        let formats = store.formats(row.id).unwrap();
        String::from_utf8(formats[0].data.clone()).unwrap()
    });
    texts.collect()
}

fn wanted(name: &str) -> BTreeSet<String> {
    let mut all: BTreeSet<String> = (1..=60).map(|i| body(name, i)).collect();
    all.insert(format!("{MARK} {name} big ").repeat(4000));
    all
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|part| part == needle)
}

// The files in which a clip can be read without a password.
fn readable(dir: &Path) -> Vec<PathBuf> {
    let files = fs::read_dir(dir).unwrap().map(|file| file.unwrap().path());
    let mut found: Vec<PathBuf> = files
        .filter(|path| path.is_file() && !path.ends_with("ballast"))
        .filter(|path| contains(&fs::read(path).unwrap(), MARK.as_bytes()))
        .collect();
    found.sort();
    found
}

// The key file is lost and the history gone. What a "Turn encryption off" that was cut short has left
// is all that can still be read, and the person restores a backup. The program ends once the backup is
// ready, before anything was moved.
#[test]
fn a_restore_that_ended_early_does_not_cost_an_unfinished_copy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    fs::write(path.with_extension("db.new"), unfinished(mine())).unwrap();
    put(dir.path(), "clips.db.restore", backup(), true);

    let said = Store::open(&path).err();
    assert!(
        matches!(said, Some(Error::NeedsPassword { .. })),
        "{said:?}"
    );
    let key = lock::unlock_with_login(&path, &backup().key).unwrap();
    let opened = Store::open_with(&path, &key).unwrap();
    assert_eq!(texts(&opened.store), wanted("backup"));
    let left = readable(dir.path());
    assert!(!left.is_empty(), "gone: {:?}", names(dir.path()));
    assert_eq!(opened.plain_copy.as_ref(), left.first());
}

#[test]
fn a_history_can_be_opened_right_after_it_could_not_be_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    // Because of this one it takes the lock before it finds no history.
    fs::write(path.with_extension("db.new"), "half a copy").unwrap();
    assert!(Store::set_aside(&path).is_err());
    assert!(path.with_extension("db.lock").exists());
    Store::open(&path).unwrap();
}

#[test]
fn an_old_history_with_a_spoiled_beginning_counts_as_unreadable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let kept = dir.path().join("clips.db.damaged-1700000000000");
    let mut bytes = mine().plain.clone();
    bytes[..4096].fill(0xa5);
    fs::write(&kept, bytes).unwrap();
    let opened = Store::open(&path).unwrap();
    assert_eq!(opened.recovered_from.as_ref(), Some(&kept));
    let said = Rescue::open(&kept, &opened.store).err();
    assert!(matches!(said, Some(Error::NotPlain)), "{said:?}");
}

#[test]
fn a_readable_history_with_a_spoiled_beginning_is_not_called_encrypted() {
    let dir = tempfile::tempdir().unwrap();
    let path = put(dir.path(), "clips.db", mine(), false);
    let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.write_all(&[0xa5; 4096]).unwrap();
    drop(file);
    let said = Store::open(&path).err();
    assert!(matches!(said, Some(Error::NotPlain)), "{said:?}");

    // So a readable backup can take its place.
    let from = tempfile::tempdir().unwrap();
    let from = put(from.path(), "backup.db", backup(), false);
    let spoiled = fs::read(&path).unwrap();
    let kept = restore(&from, None, &path).unwrap().unwrap();
    assert!(fs::read(kept).unwrap() == spoiled);
    assert_eq!(texts(&Store::open(&path).unwrap().store), wanted("backup"));
}

// Its beginning looks the same, and the person can still bring the key file back.
#[test]
fn an_encrypted_history_without_its_key_file_is_called_encrypted() {
    let dir = tempfile::tempdir().unwrap();
    let path = put(dir.path(), "clips.db", mine(), true);
    fs::remove_file(path.with_extension("db.key")).unwrap();
    let said = Store::open(&path).err();
    assert!(
        matches!(
            said,
            Some(Error::NeedsPassword {
                found: Found::Encrypted,
                ..
            })
        ),
        "{said:?}"
    );
}

// "Turn encryption on" was cut short once its copy was complete, and then the history was lost.
#[test]
fn an_encrypted_copy_that_is_all_that_is_left_gives_its_clips_back() {
    for way in ["start", "restore", "set aside"] {
        let dir = tempfile::tempdir().unwrap();
        let path = put(dir.path(), "clips.db", mine(), true);
        fs::rename(&path, path.with_extension("db.new")).unwrap();
        let said = Store::open(&path).err();
        let Some(Error::NeedsPassword {
            found: Found::KeyOnly,
            recovered_from: Some(copy),
            ..
        }) = said
        else {
            panic!("{said:?}");
        };
        let sample = if way == "restore" { backup() } else { mine() };
        let opened = match way {
            "start" => Store::open_with(&path, &key_of(&path, sample)),
            "restore" => {
                let from = tempfile::tempdir().unwrap();
                let from = put(from.path(), "backup.db", sample, true);
                restore(&from, Some(Unlock::Key(&key_of(&from, sample))), &path).unwrap();
                Store::open_with(&path, &key_of(&path, sample))
            }
            _ => {
                Store::set_aside(&path).unwrap();
                Store::open(&path)
            }
        };
        let mut store = opened.unwrap().store;
        let mut rescue = Rescue::open_with(&copy, &key_of(&copy, mine()), &store).unwrap();
        while rescue.step(&mut store).unwrap() {}
        assert!(texts(&store).is_superset(&wanted("mine")), "{way}");
    }
}

// A restore of earlier has left its copy, and the encryption was just changing.
#[test]
fn a_backup_of_an_unfinished_restore_never_comes_back_as_the_history() {
    for was_opened in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let path = put(dir.path(), "clips.db", mine(), true);
        put(dir.path(), "clips.db.restore", backup(), true);
        if was_opened {
            fs::write(path.with_extension("db.old"), &mine().plain).unwrap();
            assert!(Store::open(&path).is_err());
            let opened = Store::open_with(&path, &key_of(&path, mine())).unwrap();
            assert_eq!(texts(&opened.store), wanted("mine"));
        }
        // The person chooses "Begin a new history".
        Store::set_aside(&path).unwrap();
        assert!(!path.exists());
        let opened = Store::open(&path).unwrap();
        assert!(opened.created && texts(&opened.store).is_empty());
    }
}

// An encrypted backup takes the place of a readable history, which is set aside as it is.
#[test]
fn a_readable_history_beside_a_restored_encrypted_one_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let path = put(dir.path(), "clips.db", mine(), false);
    let from = tempfile::tempdir().unwrap();
    let from = put(from.path(), "backup.db", backup(), true);
    let key = lock::unlock_with_login(&from, &backup().key).unwrap();
    let kept = restore(&from, Some(Unlock::Key(&key)), &path).unwrap();
    for _ in 0..2 {
        let opened = Store::open_with(&path, &key).unwrap();
        assert_eq!(opened.plain_copy, kept);
        assert_eq!(readable(dir.path()), Vec::from_iter(kept.clone()));
    }
}

const TASKS: [&str; 8] = [
    "encrypt",
    "decrypt",
    "decrypt without key file",
    "restore encrypted",
    "restore readable",
    "restore encrypted over readable",
    "set aside",
    "start anew",
];

// All of them, or those that begin with HOARDLING_ONLY.
fn tasks() -> impl Iterator<Item = &'static str> {
    let only = std::env::var("HOARDLING_ONLY").unwrap_or_default();
    let chosen = move |task: &&str| task.starts_with(&only);
    TASKS.into_iter().filter(chosen)
}

fn starts_encrypted(task: &str) -> bool {
    !matches!(
        task,
        "encrypt" | "restore readable" | "restore encrypted over readable" | "set aside"
    )
}

fn key_of(path: &Path, sample: &Sample) -> DbKey {
    lock::unlock_with_login(path, &sample.key).unwrap()
}

// Gives what went wrong. `from` holds the backups.
fn work(task: &str, path: &Path, from: &Path) -> Option<String> {
    // Another program would make samples with other keys.
    let keys = fs::read(from.join("keys")).unwrap();
    let mine = |path: &Path| lock::unlock_with_login(path, &keys[..32]).unwrap();
    let backup = |path: &Path| lock::unlock_with_login(path, &keys[32..]).unwrap();
    let said = |done: Changed| {
        let refused = done.refused.map(|e| format!("{e:?}"));
        refused.or(done.closed.map(|e| format!("closed: {e:?}")))
    };
    match task {
        "encrypt" => match Store::open(path) {
            Ok(mut opened) => said(opened.store.encrypt(PASSWORD)),
            Err(e) => Some(format!("not open: {e:?}")),
        },
        "decrypt" | "decrypt without key file" => match Store::open_with(path, &mine(path)) {
            Ok(mut opened) => {
                if task != "decrypt" {
                    fs::remove_file(path.with_extension("db.key")).unwrap();
                }
                said(opened.store.decrypt())
            }
            Err(e) => Some(format!("not open: {e:?}")),
        },
        "restore encrypted" | "restore encrypted over readable" => {
            let from = from.join("encrypted.db");
            let key = backup(&from);
            let done = restore(&from, Some(Unlock::Key(&key)), path);
            done.err().map(|e| format!("{e:?}"))
        }
        "restore readable" => {
            let done = restore(&from.join("readable.db"), None, path);
            done.err().map(|e| format!("{e:?}"))
        }
        "set aside" => Store::set_aside(path).err().map(|e| format!("{e:?}")),
        "start anew" => {
            // The key file is of another history.
            let key = backup(path);
            let done = Store::start_anew(path, &key);
            done.err().map(|e| format!("{e:?}"))
        }
        _ => unreachable!("{task}"),
    }
}

fn backups() -> tempfile::TempDir {
    let from = tempfile::tempdir().unwrap();
    put(from.path(), "encrypted.db", backup(), true);
    put(from.path(), "readable.db", backup(), false);
    let keys = [mine().key, backup().key].concat();
    fs::write(from.path().join("keys"), keys).unwrap();
    from
}

fn prepared(dir: &Path, task: &str) -> PathBuf {
    let path = put(dir, "clips.db", mine(), starts_encrypted(task));
    if task == "start anew" {
        fs::write(dir.join("clips.db.key"), &backup().key_file).unwrap();
    }
    path
}

// Every file that anybody can open, with one of the two keys or with the password, and its clips.
fn all_histories(dir: &Path) -> Vec<(String, BTreeSet<String>)> {
    let mut found = Vec::new();
    for name in names(dir) {
        let path = dir.join(&name);
        let is_beside = ["-wal", "-shm", "-journal", ".key", ".key-new"];
        let len = fs::metadata(&path).map_or(0, |file| file.len());
        if is_beside.iter().any(|end| name.ends_with(end)) || name == "ballast" || len == 0 {
            continue;
        }
        // On copies, so that nothing here changes what is looked at.
        let aside = tempfile::tempdir().unwrap();
        let copy = aside.path().join("clips.db");
        for end in ["", "-wal"] {
            let _ = fs::copy(
                dir.join(format!("{name}{end}")),
                aside.path().join(format!("clips.db{end}")),
            );
        }
        let read = |key: Option<[u8; 32]>, key_file: Option<Vec<u8>>| {
            if let Some(bytes) = key_file {
                fs::write(aside.path().join("clips.db.key"), bytes).unwrap();
            }
            let opened = match key {
                None => Store::open(&copy),
                Some(key) => {
                    let key = lock::unlock_with_login(&copy, &key).map_err(Error::from)?;
                    Store::open_with(&copy, &key)
                }
            };
            opened.map(|opened| match opened.created {
                true => BTreeSet::new(),
                false => texts(&opened.store),
            })
        };
        if !lock::is_encrypted(&path).unwrap() {
            if let Ok(texts) = read(None, None) {
                found.push((name, texts));
            }
            continue;
        }
        for sample in [mine(), backup()] {
            if let Ok(texts) = read(Some(sample.key), Some(sample.key_file.clone())) {
                found.push((name.clone(), texts));
                break;
            }
        }
        // "encrypt" makes a key that only the password gives.
        let key_file = fs::read(dir.join(format!("{name}.key")));
        if let Ok(key_file) = key_file
            && found.last().is_none_or(|(last, _)| *last != name)
        {
            fs::write(aside.path().join("clips.db.key"), key_file).unwrap();
            if let Ok(key) = lock::unlock(&copy, PASSWORD)
                && let Ok(opened) = Store::open_with(&copy, &key)
            {
                found.push((name, texts(&opened.store)));
            }
        }
    }
    found
}

// Opens the history as the app does, with whatever opens it, and gives the names of the readable
// files that somebody tells the person about.
fn opened_again(path: &Path) -> Result<(BTreeSet<String>, Vec<PathBuf>), String> {
    let mut opened = Store::open(path);
    if let Err(Error::NotEncrypted { .. }) = opened {
        lock::stay_readable(path).unwrap();
        opened = Store::open(path);
    }
    let mut named = Vec::new();
    if let Err(Error::NeedsPassword {
        plain_copy,
        recovered_from,
        ..
    }) = &opened
    {
        named.extend(plain_copy.clone());
        named.extend(recovered_from.clone());
        let keys = [mine(), backup()].map(|sample| lock::unlock_with_login(path, &sample.key));
        let keys = keys.into_iter().chain([lock::unlock(path, PASSWORD)]);
        for key in keys.flatten() {
            opened = Store::open_with(path, &key);
            if opened.is_ok() {
                break;
            }
        }
    }
    match opened {
        Ok(opened) => {
            named = opened
                .store
                .copies_before_update()
                .unwrap()
                .into_iter()
                .map(|copy| copy.path)
                .collect();
            named.extend(opened.plain_copy);
            named.extend(opened.recovered_from);
            // It is meant to be readable.
            if opened.store.key().is_none() {
                named.push(path.to_path_buf());
            }
            Ok((texts(&opened.store), named))
        }
        Err(e) => Err(format!("{e:?} {named:?}")),
    }
}

// What must hold however a task ended: some file has all clips of the history, and the history can be
// opened unless its key file was lost on purpose.
fn assert_kept(what: &str, task: &str, dir: &Path, path: &Path) {
    let before = names(dir);
    let histories = all_histories(dir);
    let is_whole = |clips: &BTreeSet<String>| clips.is_superset(&wanted("mine"));
    let whole = histories.iter().filter(|(_, clips)| is_whole(clips));
    let whole: Vec<_> = whole.map(|(name, _)| name).collect();
    assert!(!whole.is_empty(), "{what}: lost before opening, {before:?}");
    for round in 0..2 {
        let again = opened_again(path);
        let now = names(dir);
        let kept = all_histories(dir);
        assert!(
            kept.iter().any(|(_, clips)| is_whole(clips)),
            "{what}, opening {round}: lost, {before:?} became {now:?}"
        );
        match again {
            Ok((clips, named)) => {
                let is_one = clips.is_empty() || is_whole(&clips) || clips == wanted("backup");
                assert!(is_one, "{what}: {} clips, {now:?}", clips.len());
                // Beside a readable history nobody has asked for secrecy.
                let is_readable = named.contains(&path.to_path_buf());
                for file in readable(dir) {
                    assert!(
                        is_readable || named.contains(&file),
                        "{what}: nobody names {file:?} of {now:?}, only {named:?}"
                    );
                }
            }
            Err(e) => assert!(
                matches!(task, "decrypt without key file" | "start anew"),
                "{what}: {e} {now:?}"
            ),
        }
    }
}

#[test]
fn the_other_program() {
    let Ok(task) = std::env::var("HOARDLING_TASK") else {
        return;
    };
    let [path, from] =
        ["HOARDLING_PATH", "HOARDLING_FROM"].map(|name| std::env::var(name).unwrap());
    fs::write(format!("{path}.begun"), "").unwrap();
    let said = work(&task, Path::new(&path), Path::new(&from));
    println!("said {said:?}");
}

// Kills a program at times spread over all of its work.
#[test]
#[ignore = "takes minutes"]
fn nothing_is_lost_whenever_the_program_ends() {
    let rounds: u32 = std::env::var("HOARDLING_ROUNDS").map_or(40, |n| n.parse().unwrap());
    let from = backups();
    for task in tasks() {
        let run = |dir: &Path, until: Option<Duration>| {
            let path = prepared(dir, task);
            let begun = path.with_extension("db.begun");
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "the_other_program"])
                .env("HOARDLING_TASK", task)
                .env("HOARDLING_PATH", &path)
                .env("HOARDLING_FROM", from.path())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            while !begun.exists() {
                std::thread::sleep(Duration::from_micros(200));
            }
            let at = Instant::now();
            match until {
                Some(until) => {
                    std::thread::sleep(until);
                    child.kill().unwrap();
                    child.wait().unwrap();
                }
                None => assert!(child.wait().unwrap().success()),
            }
            let took = at.elapsed();
            fs::remove_file(begun).unwrap();
            (path, took)
        };
        let dir = tempfile::tempdir().unwrap();
        let (path, whole) = run(dir.path(), None);
        assert_kept(task, task, dir.path(), &path);
        let mut states = BTreeSet::new();
        for round in 0..rounds {
            let dir = tempfile::tempdir().unwrap();
            let until = whole * round / rounds;
            let (path, _) = run(dir.path(), Some(until));
            let state: Vec<String> = names(dir.path())
                .iter()
                .map(|name| name.trim_end_matches(|c: char| c.is_ascii_digit()).into())
                .collect();
            states.insert(state);
            assert_kept(&format!("{task} after {until:?}"), task, dir.path(), &path);
        }
        eprintln!("{task}: {whole:?}, {} states seen", states.len());
    }
}

// The program is killed as soon as the backup is ready.
#[test]
#[ignore = "takes a while"]
fn a_restore_that_is_killed_once_its_copy_is_ready_costs_nothing() {
    let from = backups();
    let (mut lost, mut ready) = (0, 0);
    for _ in 0..60 {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        fs::write(path.with_extension("db.new"), unfinished(mine())).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "the_other_program"])
            .env("HOARDLING_TASK", "restore encrypted")
            .env("HOARDLING_PATH", &path)
            .env("HOARDLING_FROM", from.path())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let copy = path.with_extension("db.restore");
        while !copy.exists() && child.try_wait().unwrap().is_none() {}
        child.kill().unwrap();
        child.wait().unwrap();
        ready += u32::from(copy.exists());
        let _ = Store::open(&path).err();
        let key = key_of(&path, backup());
        drop(Store::open_with(&path, &key).unwrap());
        lost += u32::from(readable(dir.path()).is_empty());
    }
    assert_ne!(ready, 0);
    assert_eq!(lost, 0, "of 60, {ready} ended with the backup ready");
}

// Needs a small drive of its own, whose folder is in HOARDLING_DRIVE. Leaves ever more room on it.
#[test]
#[ignore = "needs a small drive"]
fn nothing_is_lost_however_little_room_there_is() {
    let drive = PathBuf::from(std::env::var("HOARDLING_DRIVE").unwrap());
    let from = backups();
    for task in tasks() {
        let mut said = Vec::new();
        for free in (0..=1000).step_by(40) {
            let dir = tempfile::tempdir_in(&drive).unwrap();
            let path = prepared(dir.path(), task);
            // Everybody has opened it before.
            fs::write(path.with_extension("db.lock"), "").unwrap();
            let ballast = dir.path().join("ballast");
            let mut file = fs::File::create(&ballast).unwrap();
            while file.write_all(&[1; 4096]).is_ok() {}
            let size = file.seek(SeekFrom::End(0)).unwrap();
            file.set_len(size.saturating_sub(free * 1024)).unwrap();
            drop(file);

            let done = work(task, &path, from.path());
            // The program goes on, or it starts again while the drive is still full.
            let full = opened_again(&path);
            if let Ok((clips, _)) = &full {
                assert!(!clips.is_empty() || matches!(task, "set aside" | "start anew"));
            }
            fs::remove_file(&ballast).unwrap();
            let what = format!("{task} with {free} KB");
            assert_kept(&what, task, dir.path(), &path);
            let short = done.map_or("done".into(), |e| e.chars().take(60).collect::<String>());
            if said.last().is_none_or(|(_, last)| *last != short) {
                said.push((free, short));
            }
        }
        eprintln!("{task}: {said:?}");
    }
}

// The daily work on a full drive: what was there stays, with and without encryption.
#[test]
#[ignore = "needs a small drive"]
fn the_daily_work_on_a_full_drive_loses_nothing() {
    let drive = PathBuf::from(std::env::var("HOARDLING_DRIVE").unwrap());
    for encrypted in [false, true] {
        for free in (0..=600).step_by(20) {
            let dir = tempfile::tempdir_in(&drive).unwrap();
            let path = put(dir.path(), "clips.db", mine(), encrypted);
            let open = || match encrypted {
                false => Store::open(&path).unwrap().store,
                true => {
                    Store::open_with(&path, &key_of(&path, mine()))
                        .unwrap()
                        .store
                }
            };
            let mut store = open();
            let ballast = dir.path().join("ballast");
            let mut file = fs::File::create(&ballast).unwrap();
            while file.write_all(&[1; 4096]).is_ok() {}
            let size = file.seek(SeekFrom::End(0)).unwrap();
            file.set_len(size.saturating_sub(free * 1024)).unwrap();
            drop(file);
            let mut added = BTreeSet::new();
            let limits = Limits {
                max_clips: Some(1000),
                ..Limits::default()
            };
            for i in 0..40 {
                let text = body("new", i);
                if store.add(&clip(&text, 1000 + i)).is_ok() {
                    added.insert(text);
                }
                let _ = store.expire(&limits, 2000);
            }
            assert!(texts(&store).is_superset(&wanted("mine")));
            assert!(texts(&store).is_superset(&added));
            drop(store);
            fs::remove_file(&ballast).unwrap();
            let store = open();
            let there = texts(&store);
            assert!(there.is_superset(&wanted("mine")), "{encrypted} {free}");
            assert!(there.is_superset(&added), "{encrypted} {free}");
        }
    }
}
