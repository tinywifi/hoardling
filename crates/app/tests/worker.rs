use hoardling::clipboard::Aim;
use hoardling::lang::Lang;
use hoardling::log;
use hoardling::preview::Content;
use hoardling::recording::Recording;
use hoardling::settings::Settings;
use hoardling::worker::{self, Job, Reply};
use hoardling_core::{Capture, ClipId, Format, Origin, Row, Source, Store};
use hoardling_sys::Copied;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use std::{fs, thread};

const PATIENCE: Duration = Duration::from_secs(20);
const ROOM: (u32, u32) = (800, 400);

struct Worker {
    jobs: Sender<Job>,
    replies: Receiver<Reply>,
}

impl Worker {
    fn new(settings: &Settings) -> Worker {
        Worker::with(Store::in_memory().unwrap(), settings)
    }

    fn with(store: Store, settings: &Settings) -> Worker {
        let (send, replies) = mpsc::channel();
        let reply = move |reply| {
            let _ = send.send(reply);
        };
        let jobs = worker::spawn(store, settings, reply).unwrap();
        Worker { jobs, replies }
    }

    fn send(&self, job: Job) {
        self.jobs.send(job).unwrap();
    }

    fn next(&self) -> Reply {
        self.replies.recv_timeout(PATIENCE).expect("a reply")
    }

    fn store(&self, formats: &[(&str, &[u8])]) {
        self.send(copy(formats));
        assert!(matches!(self.next(), Reply::Saved));
    }

    fn list(&self, input: &str) -> Vec<Row> {
        self.send(list(input, 7));
        match self.next() {
            Reply::Rows {
                ticket: 7, rows, ..
            } => rows,
            _ => panic!("no rows for {input}"),
        }
    }

    fn lines(&self, input: &str) -> Vec<String> {
        self.list(input).into_iter().map(|r| r.preview).collect()
    }
}

fn paste(id: ClipId, plain: bool) -> Job {
    let aim = Aim {
        target: None,
        at: Instant::now(),
        opening: 0,
    };
    Job::Paste { id, plain, aim }
}

fn capture(formats: &[(&str, &[u8])]) -> Capture {
    let formats = formats.iter().map(|(name, data)| Format {
        name: name.to_string(),
        data: data.to_vec(),
    });
    Capture {
        formats: formats.collect(),
        source_app: None,
        at: now(),
        origin: Origin::default(),
    }
}

fn copy(formats: &[(&str, &[u8])]) -> Job {
    let loaded = Settings::load(Path::new("no such folder"));
    let recording = Recording::new(&loaded, Arc::new(Lang::new("en", &[])));
    let copied = Copied {
        capture: capture(formats),
        source: Source::default(),
        others: Vec::new(),
        number: 0,
        too_large: Vec::new(),
        missing: Vec::new(),
    };
    Job::Capture(Box::new(copied), Arc::new(recording))
}

fn now() -> i64 {
    let since = std::time::UNIX_EPOCH.elapsed().unwrap();
    since.as_millis() as i64
}

fn list(input: &str, ticket: u64) -> Job {
    Job::List {
        input: input.into(),
        limit: 100,
        ticket,
    }
}

#[test]
fn copies_are_stored_and_found() {
    let worker = Worker::new(&Settings::default());
    worker.store(&[("text/plain", b"one")]);
    worker.store(&[("text/plain", b"two")]);
    worker.store(&[("text/plain", b"one")]);
    assert_eq!(worker.lines(""), ["one", "two"]);
    assert_eq!(worker.lines("tw"), ["two"]);
}

#[test]
fn a_copy_is_found_by_the_name_and_by_the_identifier_of_its_app() {
    let worker = Worker::new(&Settings::default());
    let Job::Capture(mut copied, recording) = copy(&[("text/plain", b"a drawing")]) else {
        unreachable!()
    };
    copied.capture.source_app = Some("com.example.draw".into());
    copied.source.program = Some("Sketch Pad".into());
    worker.send(Job::Capture(copied, recording));
    assert!(matches!(worker.next(), Reply::Saved));
    for input in ["app:sketch", "app:com.example"] {
        assert_eq!(worker.lines(input), ["a drawing"]);
    }
}

#[test]
fn stale_searches_are_dropped() {
    let (send, replies) = mpsc::channel();
    let (go, gate) = mpsc::channel::<()>();
    let reply = move |reply| {
        let _ = send.send(reply);
        let _ = gate.recv();
    };
    let settings = Settings::default();
    let jobs = worker::spawn(Store::in_memory().unwrap(), &settings, reply).unwrap();

    // The worker is held in its first reply while the others pile up.
    jobs.send(list("a", 1)).unwrap();
    assert!(matches!(
        replies.recv_timeout(PATIENCE),
        Ok(Reply::Rows { ticket: 1, .. })
    ));
    for ticket in 2..=5 {
        jobs.send(list("a", ticket)).unwrap();
        let id = ClipId(ticket as i64);
        jobs.send(Job::Preview { id, room: ROOM }).unwrap();
    }
    jobs.send(Job::Stop).unwrap();
    drop(go);

    let rest: Vec<Reply> = replies.iter().collect();
    assert!(matches!(
        rest[..],
        [
            Reply::Rows { ticket: 5, .. },
            Reply::Preview(ClipId(5), _),
            Reply::Stopped
        ]
    ));
}

#[test]
fn bad_query_reports_a_problem() {
    let worker = Worker::new(&Settings::default());
    worker.store(&[("text/plain", b"one")]);
    for input in ["/[/", "since:never"] {
        worker.send(list(input, 1));
        match worker.next() {
            Reply::NoRows { ticket: 1, why } => assert!(why.starts_with("bad "), "{why}"),
            _ => panic!("{input} was accepted"),
        }
    }
    assert_eq!(worker.lines(""), ["one"]);
}

#[test]
fn plain_paste_keeps_only_text() {
    let worker = Worker::new(&Settings::default());
    worker.store(&[("text/plain", b"one"), ("text/html", b"<b>one</b>")]);
    let id = worker.list("")[0].id;

    for (plain, want) in [
        (true, vec!["text/plain"]),
        (false, vec!["text/plain", "text/html"]),
    ] {
        worker.send(paste(id, plain));
        let Reply::Ready(formats, _) = worker.next() else {
            panic!("nothing to paste");
        };
        let names: Vec<_> = formats.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, want);
        assert!(matches!(worker.next(), Reply::Changed));
    }
}

#[test]
fn plain_paste_of_an_image_keeps_it() {
    let worker = Worker::new(&Settings::default());
    worker.store(&[("image/png", b"png")]);
    let id = worker.list("")[0].id;
    worker.send(paste(id, true));
    assert!(matches!(worker.next(), Reply::Ready(formats, _) if formats.len() == 1));
}

#[test]
fn pasting_moves_a_clip_to_the_top_unless_switched_off() {
    for (paste_moves_up, want) in [(true, ["one", "two"]), (false, ["two", "one"])] {
        let worker = Worker::new(&Settings {
            paste_moves_up,
            ..Settings::default()
        });
        worker.store(&[("text/plain", b"one")]);
        worker.store(&[("text/plain", b"two")]);
        let id = worker.list("")[1].id;
        worker.send(paste(id, false));
        assert!(matches!(worker.next(), Reply::Ready(..)));
        if paste_moves_up {
            assert!(matches!(worker.next(), Reply::Changed));
        }
        assert_eq!(worker.lines(""), want);
    }
}

#[test]
fn a_deleted_clip_is_not_pasted() {
    let worker = Worker::new(&Settings::default());
    worker.send(paste(ClipId(9), false));
    assert!(matches!(worker.next(), Reply::NotPasted(..)));
}

#[test]
fn too_large_a_copy_is_told() {
    let worker = Worker::new(&Settings {
        max_clip_mb: 1,
        ..Settings::default()
    });
    worker.send(copy(&[("text/plain", &vec![b'a'; (1 << 20) + 1])]));
    match worker.next() {
        Reply::Problem(text) => assert!(text.contains("1 MB"), "{text}"),
        _ => panic!("nothing was said"),
    }
    assert!(worker.list("").is_empty());
}

#[test]
fn limits_are_applied() {
    let worker = Worker::new(&Settings {
        max_clips: Some(1),
        ..Settings::default()
    });
    worker.store(&[("text/plain", b"one")]);
    worker.store(&[("text/plain", b"two")]);
    assert_eq!(worker.lines(""), ["two", "one"]);
    worker.send(Job::Expire);
    assert!(matches!(worker.next(), Reply::Changed));
    assert_eq!(worker.lines(""), ["two"]);
}

#[test]
fn deleting_removes_the_clip() {
    let worker = Worker::new(&Settings::default());
    worker.store(&[("text/plain", b"one")]);
    let id = worker.list("")[0].id;
    worker.send(Job::Delete(vec![id]));
    assert!(matches!(worker.next(), Reply::Changed));
    assert!(worker.list("").is_empty());
}

#[test]
fn previews_are_made_from_the_stored_clip() {
    let worker = Worker::new(&Settings::default());
    worker.store(&[("text/plain", b"one\ntwo")]);
    let id = worker.list("")[0].id;
    worker.send(Job::Preview { id, room: ROOM });
    match worker.next() {
        Reply::Preview(of, preview) => {
            assert_eq!(of, id);
            assert!(matches!(preview.content, Content::Text(text) if text == "one\ntwo"));
        }
        _ => panic!("no preview"),
    }
}

#[test]
fn a_paste_does_not_wait_for_a_preview() {
    let mut png = Vec::new();
    let (width, height) = (5000, 5000);
    let mut encoder = png::Encoder::new(&mut png, width, height);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&vec![9; 100_000_000]).unwrap();
    writer.finish().unwrap();

    let worker = Worker::new(&Settings::default());
    worker.store(&[("image/png", &png)]);
    let id = worker.list("")[0].id;
    worker.send(Job::Preview { id, room: ROOM });
    worker.send(paste(id, false));
    assert!(matches!(worker.next(), Reply::Ready(..)));
    assert!(matches!(worker.next(), Reply::Changed));
    assert!(matches!(worker.next(), Reply::Preview(of, _) if of == id));

    // One that is no longer wanted does not come back.
    worker.store(&[("text/plain", b"one")]);
    let text = worker.list("")[0].id;
    worker.send(Job::Preview { id, room: ROOM });
    thread::sleep(Duration::from_millis(50));
    worker.send(Job::Preview {
        id: text,
        room: ROOM,
    });
    assert!(matches!(worker.next(), Reply::Preview(of, _) if of == text));
}

#[test]
fn everything_copied_before_the_end_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let (send, replies) = mpsc::channel();
    let reply = move |reply| {
        let _ = send.send(reply);
    };
    let store = Store::open(&path).unwrap().store;
    let jobs = worker::spawn(store, &Settings::default(), reply).unwrap();
    for n in 0..20 {
        let text = format!("clip {n}");
        jobs.send(copy(&[("text/plain", text.as_bytes())])).unwrap();
    }
    jobs.send(Job::Stop).unwrap();
    let last = replies.iter().last();
    assert!(matches!(last, Some(Reply::Stopped)));

    let store = Store::open(&path).unwrap().store;
    assert_eq!(store.recent(100, None).unwrap().len(), 20);
}

#[test]
fn a_copy_waits_for_a_locked_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let other = rusqlite::Connection::open(&path).unwrap();
    let worker = Worker::with(Store::open(&path).unwrap().store, &Settings::default());
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    for text in ["one", "two"] {
        worker.send(copy(&[("text/plain", text.as_bytes())]));
    }
    // Everything else goes on meanwhile.
    let start = Instant::now();
    assert!(worker.list("").is_empty());
    assert!(start.elapsed() < Duration::from_secs(1));
    other.execute_batch("COMMIT").unwrap();
    for _ in 0..2 {
        assert!(matches!(worker.next(), Reply::Saved));
    }
    assert_eq!(worker.lines(""), ["two", "one"]);
}

#[test]
fn the_end_waits_a_moment_for_a_locked_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let other = rusqlite::Connection::open(&path).unwrap();
    let worker = Worker::with(Store::open(&path).unwrap().store, &Settings::default());
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    worker.send(copy(&[("text/plain", b"last")]));
    worker.send(Job::Stop);
    thread::sleep(Duration::from_millis(500));
    other.execute_batch("COMMIT").unwrap();
    assert!(matches!(worker.next(), Reply::Stopped));
    let store = Store::open(&path).unwrap().store;
    assert_eq!(store.recent(9, None).unwrap()[0].preview, "last");
}

const SECRET: &str = "correct horse battery staple";

fn holds_secret(dir: &Path) -> bool {
    // The third file holds only page numbers, and Windows refuses to read it while it is locked.
    let contents = ["clips.db", "clips.db-wal"].map(|name| match fs::read(dir.join(name)) {
        // The log is gone while no history is open.
        Err(e) if e.kind() == ErrorKind::NotFound && name != "clips.db" => Vec::new(),
        data => data.unwrap(),
    });
    contents
        .iter()
        .any(|data| data.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()))
}

fn wait_until_gone(dir: &Path) {
    let start = Instant::now();
    while holds_secret(dir) {
        assert!(start.elapsed() < PATIENCE, "the text is still in the file");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn text_that_was_deleted_leaves_the_file_with_the_next_start() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let worker = Worker::with(Store::open(&path).unwrap().store, &Settings::default());
    worker.store(&[("text/plain", SECRET.as_bytes())]);
    let id = worker.list("")[0].id;
    worker.send(Job::Delete(vec![id]));
    assert!(matches!(worker.next(), Reply::Changed));
    worker.send(Job::Stop);
    assert!(matches!(worker.next(), Reply::Stopped));
    // Until then the person can take it back.
    assert!(holds_secret(dir.path()));
    let _worker = Worker::with(Store::open(&path).unwrap().store, &Settings::default());
    wait_until_gone(dir.path());
}

#[test]
fn a_start_finishes_the_clean_up_of_the_last_run() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let mut store = Store::open(&path).unwrap().store;
    for n in 0..20u8 {
        let image = vec![n; 100_000];
        store.add(&capture(&[("image/png", &image)])).unwrap();
    }
    let rows = store.recent(100, None).unwrap();
    let ids: Vec<ClipId> = rows.iter().map(|row| row.id).collect();
    store.delete(&ids).unwrap();
    drop(store);
    let size = || fs::metadata(&path).unwrap().len();
    assert!(size() > 900_000, "{}", size());

    let store = Store::open(&path).unwrap().store;
    let _worker = Worker::with(store, &Settings::default());
    let start = Instant::now();
    while size() > 500_000 {
        assert!(start.elapsed() < 3 * PATIENCE, "still {} bytes", size());
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn what_work_removes_for_good_leaves_the_file_at_once_if_it_asks_for_that() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let worker = Worker::with(Store::open(&path).unwrap().store, &Settings::default());
    worker.store(&[("text/plain", SECRET.as_bytes())]);
    let id = worker.list("")[0].id;
    worker.send(Job::With(Box::new(move |store| {
        assert_eq!(store.delete_now(&[id]).unwrap(), 1);
        Box::new(|_| {})
    })));
    worker.send(Job::Purge);
    assert!(matches!(worker.next(), Reply::Then(_)));
    wait_until_gone(dir.path());
}

fn nothing() -> hoardling::view::Call {
    Box::new(|_| {})
}

#[test]
fn copies_wait_while_the_history_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let worker = Worker::with(Store::open(&path).unwrap().store, &Settings::default());
    worker.store(&[("text/plain", b"before")]);
    let (go_on, may_go_on) = mpsc::channel::<()>();
    worker.send(Job::Reopen(Box::new(move || {
        let _ = may_go_on.recv();
        // Nobody else has it open.
        let alone = rusqlite::Connection::open(&path).unwrap();
        alone.pragma_update(None, "journal_mode", "delete").unwrap();
        drop(alone);
        (Some(Store::open(&path).unwrap().store), nothing())
    })));
    for text in ["one", "two", "three"] {
        worker.send(copy(&[("text/plain", text.as_bytes())]));
    }
    // Everything else is refused and not kept waiting.
    worker.send(list("", 7));
    assert!(matches!(worker.next(), Reply::NoRows { ticket: 7, .. }));
    worker.send(paste(ClipId(1), false));
    assert!(matches!(worker.next(), Reply::NotPasted(..)));
    worker.send(Job::With(Box::new(|_| panic!("there is no history"))));
    assert!(matches!(worker.next(), Reply::Problem(why) if why.contains("not done")));
    let second = Job::Reopen(Box::new(|| panic!("there is one at work")));
    worker.send(Job::OrElse(Box::new(second), nothing()));
    assert!(matches!(worker.next(), Reply::Problem(why) if why.contains("not done")));
    assert!(matches!(worker.next(), Reply::Then(_)));
    drop(go_on);
    assert!(matches!(worker.next(), Reply::Then(_)));
    assert!(matches!(worker.next(), Reply::Changed));
    for _ in 0..3 {
        assert!(matches!(worker.next(), Reply::Saved));
    }
    assert_eq!(worker.lines(""), ["three", "two", "one", "before"]);
}

#[test]
fn a_history_that_cannot_be_opened_again_is_said_and_the_copies_are_kept() {
    let worker = Worker::new(&Settings::default());
    let (go_on, may_go_on) = mpsc::channel::<()>();
    worker.send(Job::Reopen(Box::new(move || {
        let _ = may_go_on.recv();
        (None, nothing())
    })));
    worker.send(copy(&[("text/plain", b"kept")]));
    worker.send(list("", 7));
    assert!(matches!(worker.next(), Reply::NoRows { .. }));
    drop(go_on);
    assert!(matches!(worker.next(), Reply::Then(_)));
    assert!(matches!(worker.next(), Reply::Changed));
    assert!(matches!(worker.next(), Reply::Problem(why) if why.ends_with("wait for it: 1")));

    // From here on the window says that nothing is recorded.
    worker.send(copy(&[("text/plain", b"a password")]));
    assert!(matches!(worker.next(), Reply::NoHistory));
    worker.send(Job::Reopen(Box::new(|| (None, nothing()))));
    assert!(matches!(worker.next(), Reply::Then(_)));
    assert!(matches!(worker.next(), Reply::Changed));
    assert!(matches!(worker.next(), Reply::Problem(why) if why.ends_with("wait for it: 1")));
    worker.send(Job::Reopen(Box::new(|| {
        (Store::in_memory().ok(), nothing())
    })));
    assert!(matches!(worker.next(), Reply::Then(_)));
    assert!(matches!(worker.next(), Reply::Changed));
    assert!(matches!(worker.next(), Reply::Saved));
    assert_eq!(worker.lines(""), ["kept"]);
}

#[test]
fn a_damaged_history_is_told_and_a_new_one_ends_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let store = Store::open(&path).unwrap().store;
    let other = rusqlite::Connection::open(&path).unwrap();
    // As the store notes it when it meets the damage.
    let noted = "INSERT INTO meta (key, value) VALUES ('damaged', 1)";
    other.execute(noted, []).unwrap();
    let worker = Worker::with(store, &Settings::default());
    assert!(matches!(worker.next(), Reply::Damaged(true)));
    for damaged in [true, false] {
        let path = path.clone();
        worker.send(Job::Reopen(Box::new(move || {
            let store = match damaged {
                true => Store::open(&path).unwrap().store,
                false => Store::in_memory().unwrap(),
            };
            (Some(store), nothing())
        })));
        // Not twice.
        if !damaged {
            assert!(matches!(worker.next(), Reply::Damaged(false)));
        }
        assert!(matches!(worker.next(), Reply::Then(_)));
        assert!(matches!(worker.next(), Reply::Changed));
    }
}

#[test]
fn work_that_breaks_off_does_not_take_the_worker_with_it() {
    let worker = Worker::new(&Settings::default());
    worker.send(Job::Reopen(Box::new(|| panic!("on purpose"))));
    assert!(matches!(worker.next(), Reply::Problem(why) if why.contains("broke off")));
    assert!(matches!(worker.next(), Reply::Changed));
    worker.send(copy(&[("text/plain", b"lost")]));
    assert!(matches!(worker.next(), Reply::NoHistory));
    worker.send(Job::Stop);
    assert!(matches!(worker.next(), Reply::Stopped));
}

#[test]
fn work_that_comes_after_the_end_is_in_the_log() {
    let worker = Worker::new(&Settings::default());
    let (go_on, may_go_on) = mpsc::channel::<()>();
    worker.send(Job::With(Box::new(move |_| {
        let _ = may_go_on.recv();
        nothing()
    })));
    worker.send(Job::Stop);
    worker.send(copy(&[("text/plain", b"late")]));
    drop(go_on);
    while !matches!(worker.next(), Reply::Stopped) {}
    let lines = log::recent();
    assert!(lines.iter().any(|line| line.contains("may be lost")));
}

#[test]
fn the_end_waits_for_the_work_on_the_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let worker = Worker::with(Store::open(&path).unwrap().store, &Settings::default());
    let again = path.clone();
    worker.send(Job::Reopen(Box::new(move || {
        thread::sleep(Duration::from_millis(300));
        (Some(Store::open(&again).unwrap().store), nothing())
    })));
    worker.send(copy(&[("text/plain", b"last")]));
    worker.send(Job::Stop);
    while !matches!(worker.next(), Reply::Stopped) {}
    let store = Store::open(&path).unwrap().store;
    assert_eq!(store.recent(9, None).unwrap()[0].preview, "last");
}
