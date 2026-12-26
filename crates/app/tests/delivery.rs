//! Programs that promise a copy with OLE and deliver it later, on the real clipboard. Overwrites it.
#![cfg(windows)]

use hoardling::clipboard::{Done, Requests, spawn};
use hoardling::lang::Lang;
use hoardling::recording::Recording;
use hoardling::settings::Settings;
use hoardling::worker::Job;
use hoardling_sys::{Event, Platform};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW};

#[path = "../../sys/tests/windows_clipboard/ole.rs"]
mod ole;

const PATIENCE: Duration = Duration::from_secs(60);

fn recording(left_out: &[&str]) -> Arc<Recording> {
    let mut loaded = Settings::load(Path::new("no such folder"));
    loaded.settings.skip_apps = left_out.iter().map(|app| app.to_string()).collect();
    Arc::new(Recording::new(&loaded, Arc::new(Lang::new("en", &[]))))
}

/// The part of the app between the system and the history.
struct Desk {
    platform: Box<dyn Platform>,
    events: Receiver<Event>,
    requests: Requests,
    jobs: Receiver<Job>,
    done: Receiver<Done>,
}

impl Desk {
    fn new() -> Desk {
        let (send, events) = mpsc::channel();
        let platform = hoardling_sys::start(move |event| {
            let _ = send.send(event);
        })
        .unwrap();
        let (send, jobs) = mpsc::channel();
        let (tell, done) = mpsc::channel();
        let done_with = move |done| {
            let _ = tell.send(done);
        };
        let requests = spawn(platform.clipboard(), recording(&[]), send, done_with).unwrap();
        Desk {
            platform,
            events,
            requests,
            jobs,
            done,
        }
    }

    /// What the event loop does.
    fn turn(&self) {
        let mut msg = MSG::default();
        // SAFETY: the message outlives the calls, and its window belongs to this thread.
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&msg) };
        }
        for event in self.events.try_iter() {
            if event == Event::ClipboardChanged {
                self.requests.read();
            }
        }
        thread::sleep(Duration::from_millis(5));
    }

    fn wait_for(&self, what: &str, mut done: impl FnMut() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < PATIENCE, "still waiting: {what}");
            self.turn();
        }
    }

    fn start(&self, steps: &[&str]) -> ole::Program {
        let program = ole::Program::start(steps);
        self.wait_for("the first step", || program.has_done_it());
        program
    }

    fn go_on(&self, program: &mut ole::Program) {
        program.go_on();
        self.wait_for("the next step", || program.has_done_it());
    }

    fn end(&self, mut program: ole::Program) {
        program.go_on();
        self.wait_for("its end", || program.has_ended());
    }

    /// The texts that went to the history since the last look.
    fn saved(&self) -> Vec<String> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(1) {
            self.turn();
        }
        let copies = self.jobs.try_iter().map(|job| match job {
            Job::Capture(copied, ..) => copied.capture.text().unwrap_or("no text").to_string(),
            _ => "another job".to_string(),
        });
        copies.collect()
    }

    /// As `View` does it.
    fn pause(&self) {
        self.requests.pause();
        self.platform.set_paused(true).unwrap();
    }

    fn resume(&self) {
        let number = self.platform.clipboard().number();
        self.platform.set_paused(false).unwrap();
        self.requests.resume(number, recording(&[]));
    }
}

#[test]
fn a_delivery_brings_no_copy_and_a_copy_is_never_lost_for_one() {
    let desk = Desk::new();
    let none = [""; 0];

    for copy in [ole::text("one", false), ole::all_kinds("one", false)] {
        let mut program = desk.start(&[&copy, ole::DELIVER]);
        assert_eq!(desk.saved(), ["one"], "{copy}");
        desk.go_on(&mut program);
        assert_eq!(desk.saved(), none, "delivered: {copy}");
        desk.end(program);
        assert_eq!(desk.saved(), none, "ended: {copy}");
    }

    // It has delivered only what we asked for, and that stays there.
    let program = desk.start(&[&ole::text("not delivered", false)]);
    assert_eq!(desk.saved(), ["not delivered"]);
    desk.end(program);
    assert_eq!(desk.saved(), none);

    let program = desk.start(&[&ole::text("at once", true)]);
    assert_eq!(desk.saved(), ["at once"]);
    desk.end(program);
    assert_eq!(desk.saved(), none);

    for (first, second) in [(false, false), (false, true), (true, false), (true, true)] {
        let (one, two) = (ole::text("first", first), ole::text("second", second));
        let mut program = desk.start(&[&one, &two, ole::DELIVER]);
        assert_eq!(desk.saved(), ["first"], "{first} {second}");
        desk.go_on(&mut program);
        assert_eq!(desk.saved(), ["second"], "{first} {second}");
        desk.go_on(&mut program);
        desk.end(program);
        assert_eq!(desk.saved(), none, "{first} {second}");
    }

    // The next copy after a pause counts, but not what was copied during it.
    for delivers in [true, false] {
        desk.pause();
        let next = ole::text("after the pause", true);
        let secret = ole::text("secret", false);
        let step = if delivers { ole::DELIVER } else { &next };
        let mut program = desk.start(&[&secret, step]);
        desk.resume();
        assert_eq!(desk.saved(), none);
        desk.go_on(&mut program);
        let after = desk.saved();
        assert_eq!(
            after,
            if delivers {
                vec![]
            } else {
                vec!["after the pause"]
            }
        );
        desk.end(program);
        assert_eq!(desk.saved(), none, "{delivers}");
    }
    assert!(desk.done.try_recv().is_err(), "something was left out");

    // A rule leaves it out and says so once.
    desk.requests.set_recording(recording(&["powershell.exe"]));
    let mut program = desk.start(&[&ole::text("secret", false), ole::DELIVER]);
    assert_eq!(desk.saved(), none);
    assert!(matches!(desk.done.try_recv(), Ok(Done::LeftOut(_))));
    desk.go_on(&mut program);
    desk.end(program);
    assert_eq!(desk.saved(), none);
    assert!(desk.done.try_recv().is_err(), "it was told again");
}
