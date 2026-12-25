//! What the encryption costs. Run it alone and in a release build:
//! `cargo test --release -p hoardling-core --test encrypted_speed -- --ignored --nocapture`
use hoardling_core::lock::{self, DbKey};
use hoardling_core::{Capture, Format, Origin, Query, Store};
use std::path::Path;
use std::time::{Duration, Instant};

const NOW: i64 = 1_800_000_000_000;
const CLIPS: i64 = 20_000;

fn clip(text: String, at: i64) -> Capture {
    Capture {
        formats: vec![Format {
            name: "text/plain".into(),
            data: text.into_bytes(),
        }],
        source_app: Some(format!("app{}.exe", at % 20)),
        at,
        origin: Origin::default(),
    }
}

fn word(n: u64) -> String {
    format!("w{:x}", n * 2654435761 % 99991)
}

fn fill(store: &mut Store) {
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    for i in 0..CLIPS {
        let long = if i % 100 == 0 {
            8 * 1024
        } else {
            40 + 3 * (i % 100) as usize
        };
        let mut text = String::new();
        while text.len() < long {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            text += &word(seed % 5000);
            text += " ";
        }
        store.add(&clip(text, NOW + i)).unwrap();
    }
}

fn report(what: &str, runs: usize, mut work: impl FnMut()) {
    let mut times: Vec<Duration> = (0..runs)
        .map(|_| {
            let started = Instant::now();
            work();
            started.elapsed()
        })
        .collect();
    times.sort();
    let [middle, most] = [runs / 2, runs * 95 / 100].map(|i| times[i]);
    let (least, longest) = (times[0], times[runs - 1]);
    println!("{what:<34} {least:>10.1?} {middle:>10.1?} {most:>10.1?} {longest:>10.1?}");
}

fn measure(kind: &str, path: &Path, key: Option<&DbKey>, round: i64) {
    let open = || match key {
        Some(key) => Store::open_with(path, key).unwrap().store,
        None => Store::open(path).unwrap().store,
    };
    let what = |name: &str| format!("{kind}, {name}");
    report(&what("open and close"), 50, || drop(open()));
    let mut store = open();
    store.set_search_budget(Duration::from_secs(60));
    report(&what("first 1,000 rows"), 200, || {
        assert_eq!(store.recent(1000, None).unwrap().len(), 1000);
    });
    for (name, words) in [
        ("search, some hits", &*word(77)),
        ("search, no hits", "zzzzzz"),
        ("search, two letters", "zq"),
    ] {
        let query = Query::parse(words, NOW, 0).unwrap();
        report(&what(name), 50, || {
            store.search(&query, 100).unwrap();
        });
    }
    let mut n = round * 1_000_000;
    report(&what("add"), 500, || {
        n += 1;
        store
            .add(&clip(format!("added later {n}"), NOW + n))
            .unwrap();
    });
}

#[test]
#[ignore]
fn readable_and_encrypted() {
    let dir = tempfile::tempdir().unwrap();
    let [readable, encrypted] = ["readable.db", "encrypted.db"].map(|name| dir.path().join(name));
    let mut store = Store::open(&readable).unwrap().store;
    fill(&mut store);
    drop(store);
    std::fs::copy(&readable, &encrypted).unwrap();
    let mut store = Store::open(&encrypted).unwrap().store;
    for (what, password) in [("encrypt", "a"), ("decrypt", ""), ("encrypt again", "a")] {
        let started = Instant::now();
        let done = match password {
            "" => store.decrypt(),
            password => store.encrypt(password),
        };
        println!("{what:<34} {:>10.1?}", started.elapsed());
        assert!(done.refused.is_none() && done.closed.is_none());
    }
    drop(store);
    let size = std::fs::metadata(&encrypted).unwrap().len();
    println!("{} clips, {} KB", CLIPS, size / 1024);
    println!(
        "{:<34} {:>10} {:>10} {:>10} {:>10}",
        "", "least", "middle", "95 %", "most"
    );
    let key = lock::unlock(&encrypted, "a").unwrap();
    report("unlock with the password", 10, || {
        lock::unlock(&encrypted, "a").unwrap();
    });
    for round in 1..=3 {
        measure("readable", &readable, None, round);
        measure("encrypted", &encrypted, Some(&key), round);
    }
}
