use hoardling_core::{
    Capture, Checked, CleanUp, ClipId, Format, Kind, Limits, Origin, Pin, Query, Store,
};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

const NOW: i64 = 1_800_000_000_000;
const CLIPS: i64 = 100_000;

fn clip(text: String, app: String, at: i64) -> Capture {
    Capture {
        formats: vec![Format {
            name: "text/plain".into(),
            data: text.into_bytes(),
        }],
        source_app: Some(app),
        at,
        origin: Origin::default(),
    }
}

fn report(name: &str, runs: u32, mut f: impl FnMut() -> usize) {
    let mut found = f();
    let mut times: Vec<u128> = (0..runs)
        .map(|_| {
            let t = Instant::now();
            found = f();
            t.elapsed().as_micros()
        })
        .collect();
    times.sort();
    let mid = times[times.len() / 2];
    println!(
        "{name:<22} min {:>8} median {mid:>8} us  {found} rows",
        times[0]
    );
}

// Runs a clean-up to its end; it says whether there is more to do. Nothing can
// be copied or shown during a step, so none may take long. The longest say little,
// because they wait for the drive or for a processor on a busy machine, and with
// fewer than 20 steps the longest is all there is.
fn in_steps(name: &str, mut step: impl FnMut() -> bool) {
    let mut steps = Vec::new();
    loop {
        let t = Instant::now();
        let more = step();
        steps.push(t.elapsed());
        if !more {
            break;
        }
    }
    steps.sort();
    let most = steps[(steps.len() * 95).div_ceil(100) - 1];
    println!(
        "{name:<22} {:?} in {} steps, middle {:?}, 95 % {most:?}, slowest {:?}",
        steps.iter().sum::<Duration>(),
        steps.len(),
        steps[steps.len() / 2],
        &steps[steps.len().saturating_sub(5)..]
    );
    assert!(
        steps.len() < 20 || most < Duration::from_millis(50),
        "{name}"
    );
}

#[test]
#[ignore]
fn list_and_search_speed() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(&dir.path().join("speed.db")).unwrap().store;
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let words: Vec<String> = (0..5000u64)
        .map(|i| format!("w{:x}", i * 2654435761 % 99991))
        .collect();
    let started = Instant::now();
    for i in 0..CLIPS {
        let n = match i % 100 {
            0 => 8 * 1024,
            r => 40 + 3 * r as usize,
        };
        let mut text = String::with_capacity(n + 16);
        while text.len() < n {
            text.push_str(&words[(next() % 5000) as usize]);
            text.push(' ');
        }
        let app = format!("app{}.exe", next() % 20);
        store.add(&clip(text, app, NOW + i)).unwrap();
    }
    println!("filled in {:?}", started.elapsed());

    let middle = store.recent(1, None).unwrap()[0].seq - CLIPS / 2;
    report("first page", 2000, || {
        store.recent(100, None).unwrap().len()
    });
    report("page in the middle", 2000, || {
        store.recent(100, Some(middle)).unwrap().len()
    });
    report("every page", 20, || {
        let (mut before, mut rows) = (None, 0);
        loop {
            let page = store.recent(200, before).unwrap();
            let Some(last) = page.last() else { break rows };
            before = Some(last.seq);
            rows += page.len();
        }
    });
    store.set_search_budget(Duration::from_secs(60));
    for (name, input, runs) in [
        ("plain, some hits", words[77].as_str(), 100),
        ("plain, no hits", "zzzzzz", 500),
        ("short, many hits", "w1", 200),
        ("wildcard, no hits", "zq*zq", 5),
        ("regex, no hits", "/zq\\dzq/", 5),
        ("app and word", "app:app7 w1a", 50),
        ("app alone", "app:app7", 200),
        ("app, no hits", "app:nothing", 10),
        ("kind and date", "kind:text since:1h", 200),
    ] {
        let q = Query::parse(input, NOW, 0).unwrap();
        report(name, runs, || store.search(&q, 100).unwrap().len());
    }
    let once = |name: &str, t: Instant| println!("{name:<22} {:?}", t.elapsed());
    let path = dir.path().join("speed.db");
    let mut n = CLIPS;
    report("add a clip", 500, || {
        n += 1;
        store
            .add(&clip(format!("added later {n}"), "x".into(), NOW + n))
            .unwrap();
        1
    });
    report("copy a clip again", 500, || {
        n += 1;
        store
            .add(&clip("copied again".into(), "x".into(), NOW + n))
            .unwrap();
        1
    });
    // The app does this in a thread of its own.
    let t = Instant::now();
    store.copy_log().unwrap();
    once("copy the log", t);
    // A copy that is moved must not have the whole index written again.
    in_steps("compact after a copy", || {
        store.compact(1000).unwrap() != CleanUp::Done
    });
    drop(store);
    let t = Instant::now();
    let mut store = Store::open(&path).unwrap().store;
    once("open after a copy", t);
    store.set_search_budget(Duration::from_secs(60));

    let rows = store.recent(100_000, None).unwrap();
    let some: Vec<ClipId> = rows.iter().step_by(1000).map(|r| r.id).collect();
    let group = store.add_group(None, "work").unwrap();
    store.set_group(&some[..50], Some(group)).unwrap();
    store.set_pin(&some[50..60], Some(Pin::Top)).unwrap();
    for (name, input, runs) in [
        ("is:kept, 10 clips", "is:kept", 20),
        ("in: a group of 50", "in:work", 200),
        ("in: with a regex", "in:work /zq\\dzq/", 200),
        ("window, no hits", "window:nothing", 20),
    ] {
        let q = Query::parse(input, NOW, 0).unwrap();
        report(name, runs, || store.search(&q, 100).unwrap().len());
    }
    report("groups", 200, || store.groups().unwrap().len());
    report("pinned", 200, || store.pinned().unwrap().len());
    report("around", 500, || store.around(some[20], 50).unwrap().len());
    report("count for a clear", 20, || {
        store.clearable().unwrap() as usize
    });
    let t = Instant::now();
    store.clear_history().unwrap();
    once("clear all", t);
    report("count the deleted", 20, || {
        store.deleted_waiting().unwrap() as usize
    });
    report("list, all deleted", 500, || {
        store.recent(100, None).unwrap().len()
    });
    report("add, all deleted", 500, || {
        n += 1;
        store
            .add(&clip(format!("added last {n}"), "x".into(), NOW + n))
            .unwrap();
        1
    });
    let t = Instant::now();
    store.undo_delete().unwrap();
    once("undo all", t);
    store.clear_history().unwrap();
    drop(store);
    let t = Instant::now();
    let mut store = Store::open(&path).unwrap().store;
    once("open, all deleted", t);
    store.end_undo().unwrap();
    in_steps("purge all", || store.purge_deleted(0).unwrap());
    in_steps("compact after it", || {
        store.compact(1000).unwrap() != CleanUp::Done
    });
    assert_eq!(store.recent(1000, None).unwrap().len(), 60);
}

// Runs `expire` to its end on a copy of the history, like the app but without
// the pauses.
fn expire_speed(name: &str, filled: &Path, limits: &Limits) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("speed.db");
    std::fs::copy(filled, &path).unwrap();
    let mut store = Store::open(&path).unwrap().store;
    let over = store.over_limits(limits, NOW).unwrap();
    report(&format!("count, {name}"), 20, || {
        store.over_limits(limits, NOW).unwrap() as usize
    });
    let before = store.usage(limits, NOW).unwrap();
    in_steps(name, || store.expire(limits, NOW).unwrap());
    let after = store.usage(limits, NOW).unwrap();
    assert_eq!((before.clips - after.clips, after.over_limit), (over, 0));
}

#[test]
#[ignore]
fn limits_speed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("speed.db");
    let mut store = Store::open(&path).unwrap().store;
    // 100 days, and of ten clips one image and one list of files.
    let between = 100 * 86_400_000 / CLIPS;
    for i in 0..CLIPS {
        let (name, data) = match i % 10 {
            3 => ("image/png", format!("\u{89}PNG {i} ").repeat(100)),
            7 => ("text/uri-list", format!("file:///C:/Users/me/{i}.txt\r\n")),
            _ => (
                "text/plain",
                format!("clip {i} {:x} ", i * 2_654_435_761).repeat(8),
            ),
        };
        let mut clip = clip(String::new(), "app.exe".into(), NOW - (CLIPS - i) * between);
        clip.formats = vec![Format {
            name: name.into(),
            data: data.into_bytes(),
        }];
        store.add(&clip).unwrap();
    }
    while store.compact(256).unwrap() == CleanUp::More {}
    let none = Limits::default();
    let usage = store.usage(&none, NOW).unwrap();
    println!("{usage:?}");
    report("usage", 20, || {
        store.usage(&none, NOW).unwrap().clips as usize
    });
    report("largest", 20, || store.largest(20).unwrap().len());
    let (largest, stop) = (store.largest(1).unwrap()[0].id, Arc::default());
    report("sizes of the formats", 2000, || {
        store.format_sizes(largest).unwrap().len()
    });
    report("check", 5, || {
        assert_eq!(store.check(&stop).unwrap(), Checked::Fine);
        1
    });
    let mut waits = Vec::new();
    for after in (0..40).map(|i| Duration::from_millis(i * 10)) {
        stop.store(false, Ordering::Relaxed);
        let other = stop.clone();
        let stopped = thread::spawn(move || {
            thread::sleep(after);
            other.store(true, Ordering::Relaxed);
            Instant::now()
        });
        if store.check(&stop).unwrap() == Checked::Interrupted {
            waits.push(stopped.join().unwrap().elapsed());
        }
    }
    println!(
        "{} checks stopped, at most {:?} late",
        waits.len(),
        waits.iter().max()
    );
    let half = usage.limited_bytes / 2;
    drop(store);

    let limits = |max_clips, max_age_days, max_total_bytes, kind_age_days| Limits {
        max_clips,
        max_age_days,
        max_total_bytes,
        kind_age_days,
    };
    let images = |days| vec![(Kind::Image, days)];
    for (name, limits) in [
        (
            "nothing to remove",
            limits(Some(200_000), Some(200), Some(1 << 40), images(200)),
        ),
        ("number, 5,000 stay", limits(Some(5000), None, None, vec![])),
        (
            "number, 50,000 stay",
            limits(Some(50_000), None, None, vec![]),
        ),
        ("number, 1 goes", limits(Some(99_999), None, None, vec![])),
        ("age, half goes", limits(None, Some(50), None, vec![])),
        ("size, half goes", limits(None, None, Some(half), vec![])),
        ("images of 1 day", limits(None, None, None, images(1))),
    ] {
        expire_speed(name, &path, &limits);
    }
}

// The first start after an update that changes the layout.
#[test]
#[ignore]
fn update_speed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("speed.db");
    let old = rusqlite::Connection::open(&path).unwrap();
    old.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; PRAGMA journal_mode = WAL;")
        .unwrap();
    old.execute_batch(include_str!("fixtures/layout-1.sql"))
        .unwrap();
    old.execute_batch(&format!(
        "BEGIN;
         CREATE TEMP TABLE new AS WITH RECURSIVE n(i) AS
             (SELECT 100 UNION ALL SELECT i + 1 FROM n WHERE i < {CLIPS} + 99)
             SELECT i, 'clip ' || i || ' ' || hex(randomblob(100)) AS text FROM n;
         INSERT INTO clips SELECT i, i, randomblob(32), 0, text, 'app.exe', i, i, 210, 0 FROM new;
         INSERT INTO formats SELECT i, i, 'text/plain', CAST(text AS BLOB) FROM new;
         INSERT INTO clip_text (rowid, text) SELECT i, text FROM new;
         COMMIT;"
    ))
    .unwrap();
    drop(old);
    let bytes = std::fs::metadata(&path).unwrap().len();
    let t = Instant::now();
    std::fs::copy(&path, dir.path().join("plain copy")).unwrap();
    println!("{bytes} bytes, copied alone in {:?}", t.elapsed());
    let t = Instant::now();
    let opened = Store::open(&path).unwrap();
    println!("copied, changed and opened in {:?}", t.elapsed());
    assert!(opened.saved_before_update.is_some());
    let store = opened.store;
    assert_eq!(store.usage(&Limits::default(), 0).unwrap().clips, 100_003);
}
