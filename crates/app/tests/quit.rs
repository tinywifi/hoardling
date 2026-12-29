//! `hoardling quit` against a Hoardling in a process of its own, which takes a moment to end.

use hoardling::cli;
use hoardling::instance::{Claim, claim};
use hoardling::startup::{first_or_sent, send};
use hoardling::view::{self, Gate};
use std::path::Path;
use std::process::{Child, Command, exit};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

const QUIT: cli::Command = cli::Command::Quit;
const FOLDER: &str = "HOARDLING_TEST_QUIT";
const TAKES: Duration = Duration::from_millis(700);

/// Not a test of its own: the other one starts it as the Hoardling that is running.
#[test]
fn old_one() {
    let Some(dir) = env::var_os(FOLDER) else {
        return;
    };
    let dir = Path::new(&dir);
    let (Claim::First(server), ..) = claim(dir).unwrap() else {
        panic!("somebody else was first");
    };
    let ending = dir.join("ending");
    let end = move |command| {
        view::obey(command, &Gate::default(), |_| {
            fs::write(&ending, "").unwrap();
            thread::spawn(|| {
                thread::sleep(TAKES);
                exit(0);
            });
        })
    };
    server.listen(|| false, end).unwrap();
    fs::write(dir.join("ready"), "").unwrap();
    thread::sleep(Duration::from_secs(60));
}

fn start_old_one(dir: &Path) -> Child {
    for file in ["ready", "ending"] {
        let _ = fs::remove_file(dir.join(file));
    }
    let old = Command::new(env::current_exe().unwrap())
        .args(["--exact", "old_one"])
        .env(FOLDER, dir)
        .spawn()
        .unwrap();
    wait_for(&dir.join("ready"));
    old
}

fn wait_for(file: &Path) {
    let start = Instant::now();
    while !file.exists() {
        assert!(start.elapsed() < Duration::from_secs(20), "it never came");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn quit_ends_when_the_old_one_has_ended() {
    let dir = tempfile::tempdir().unwrap();
    let mut old = start_old_one(dir.path());
    let start = Instant::now();
    assert_eq!(send(dir.path(), &QUIT), Ok(Vec::new()));
    assert!(start.elapsed() >= TAKES);
    // The system can free its place a moment after it has closed the channel.
    old.wait().unwrap();
    assert!(matches!(claim(dir.path()), Ok((Claim::First(_), ..))));

    // A start that comes before the end takes the place itself.
    let mut old = start_old_one(dir.path());
    thread::scope(|scope| {
        scope.spawn(|| send(dir.path(), &QUIT));
        // Until it has the command, it answers a start like any Hoardling that runs.
        wait_for(&dir.path().join("ending"));
        let start = cli::Command::Start { hidden: false };
        assert!(first_or_sent(dir.path(), &start).0.is_ok());
    });
    old.wait().unwrap();
}

#[test]
fn without_anybody_who_runs_no_folder_is_made() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    for command in [QUIT, cli::Command::Hide] {
        assert_eq!(send(&data, &command), Ok(Vec::new()));
    }
    assert!(send(&data, &cli::Command::List).is_err());
    assert!(!data.exists());
}
