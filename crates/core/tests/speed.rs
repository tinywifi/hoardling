use hoardling_core::{Capture, CleanUp, ClipId, Format, Origin, Pin, Query, Store};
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
