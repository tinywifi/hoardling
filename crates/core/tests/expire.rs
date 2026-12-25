use hoardling_core::{Capture, ClipId, Expiry, Format, Origin, Store};
use std::time::{Duration, Instant};

const DAY: i64 = 86_400_000;

fn text(s: &str, at: i64) -> Capture {
    Capture {
        formats: vec![Format {
            name: "text/plain".into(),
            data: s.as_bytes().to_vec(),
        }],
        source_app: None,
        at,
        origin: Origin::default(),
    }
}

fn add(store: &mut Store, s: &str, at: i64) -> ClipId {
    match store.add(&text(s, at)).unwrap() {
        hoardling_core::Added::New(id) => id,
        other => panic!("unexpected {other:?}"),
    }
}

fn previews(store: &Store) -> Vec<String> {
    let rows = store.recent(100, None).unwrap();
    rows.into_iter().map(|r| r.preview).collect()
}

fn rule(max_clips: Option<u32>, max_age_days: Option<u32>) -> Expiry {
    Expiry {
        max_clips,
        max_age_days,
    }
}

// Returns how many clips went.
fn expire_all(store: &mut Store, rule: &Expiry, now: i64) -> usize {
    let count = |store: &Store| store.recent(u32::MAX, None).unwrap().len();
    let before = count(store);
    let mut steps = 0;
    while store.expire(rule, now).unwrap() {
        steps += 1;
        assert!(steps < 5000, "expiry never ends");
    }
    before - count(store)
}

#[test]
fn count_limit_drops_oldest() {
    let mut store = Store::in_memory().unwrap();
    for i in 0..12 {
        add(&mut store, &format!("clip {i}"), i);
    }
    assert_eq!(expire_all(&mut store, &rule(Some(10), None), 100), 2);
    let left = previews(&store);
    assert_eq!(left.len(), 10);
    assert_eq!(left.last().unwrap(), "clip 2");
}

#[test]
fn age_limit_uses_last_use() {
    let mut store = Store::in_memory().unwrap();
    let old = add(&mut store, "old but used", 0);
    add(&mut store, "old", 1);
    add(&mut store, "recent", 29 * DAY);
    store.touch(old, 29 * DAY).unwrap();

    let now = 31 * DAY;
    assert_eq!(expire_all(&mut store, &rule(None, Some(30)), now), 1);
    assert_eq!(previews(&store), ["old but used", "recent"]);
}

#[test]
fn age_limit_is_exclusive_at_the_edge() {
    let mut store = Store::in_memory().unwrap();
    add(&mut store, "edge", 0);
    add(&mut store, "just over", -1);
    assert_eq!(expire_all(&mut store, &rule(None, Some(1)), DAY), 1);
    assert_eq!(previews(&store), ["edge"]);
}

#[test]
fn kept_clips_never_expire() {
    let mut store = Store::in_memory().unwrap();
    let mut ids = Vec::new();
    for i in 0..12 {
        ids.push(add(&mut store, &format!("clip {i}"), i));
    }
    for id in &ids[0..3] {
        store.set_keep(*id, true).unwrap();
    }
    // Nine clips are not kept; the three kept ones sit outside the limit.
    assert_eq!(
        expire_all(&mut store, &rule(Some(5), Some(1)), 400 * DAY),
        9
    );
    assert_eq!(previews(&store), ["clip 2", "clip 1", "clip 0"]);

    store.set_keep(ids[0], false).unwrap();
    assert_eq!(expire_all(&mut store, &rule(None, Some(1)), 400 * DAY), 1);
}

#[test]
fn kept_clips_do_not_count_toward_the_limit() {
    let mut store = Store::in_memory().unwrap();
    let first = add(&mut store, "kept", 0);
    store.set_keep(first, true).unwrap();
    for i in 1..=5 {
        add(&mut store, &format!("clip {i}"), i);
    }
    assert_eq!(expire_all(&mut store, &rule(Some(5), None), 100), 0);
    assert_eq!(previews(&store).len(), 6);
}

#[test]
fn no_limits_removes_nothing() {
    let mut store = Store::in_memory().unwrap();
    for i in 0..5 {
        add(&mut store, &format!("clip {i}"), i);
    }
    assert_eq!(expire_all(&mut store, &rule(None, None), i64::MAX), 0);
    assert_eq!(previews(&store).len(), 5);
}

#[test]
fn a_zero_count_limit_removes_every_unkept_clip() {
    let mut store = Store::in_memory().unwrap();
    let a = add(&mut store, "a", 1);
    add(&mut store, "b", 2);
    store.set_keep(a, true).unwrap();
    assert_eq!(expire_all(&mut store, &rule(Some(0), None), 10), 1);
    assert_eq!(previews(&store), ["a"]);
}

#[test]
fn many_clips_expire_in_short_steps_from_the_oldest() {
    let mut store = Store::in_memory().unwrap();
    for i in 0..500 {
        add(&mut store, &format!("clip {i}"), i);
    }
    let limit = rule(Some(50), Some(30));
    assert!(store.expire(&limit, 1000).unwrap());
    let left = store.recent(u32::MAX, None).unwrap();
    let gone = 500 - left.len();
    assert!((1..=100).contains(&gone), "{gone} clips in one step");
    assert_eq!(left.last().unwrap().preview, format!("clip {gone}"));

    assert_eq!(expire_all(&mut store, &limit, 1000), 450 - gone);
    assert!(!store.expire(&limit, 1000).unwrap());
}

#[test]
fn expire_does_not_wait_for_a_lock() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let mut store = Store::open(&path).unwrap().store;
    add(&mut store, "a", 1);
    let side = rusqlite::Connection::open(&path).unwrap();
    side.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = Instant::now();
    assert!(store.expire(&rule(Some(0), None), 10).unwrap());
    assert!(started.elapsed() < Duration::from_millis(1000));
    side.execute_batch("COMMIT").unwrap();
    assert_eq!(expire_all(&mut store, &rule(Some(0), None), 10), 1);
}

#[test]
fn a_clip_kept_or_used_during_expiry_stays() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let mut store = Store::open(&path).unwrap().store;
    let ids: Vec<ClipId> = (0..1000)
        .map(|i| add(&mut store, &format!("clip {i}"), i))
        .collect();
    let mut other = Store::open(&path).unwrap().store;
    let safe = std::thread::scope(|s| {
        let user = s.spawn(|| {
            let mut safe = Vec::new();
            for id in ids[..990].iter().step_by(3) {
                if id.0 % 2 == 0 {
                    other.set_keep(*id, true).unwrap();
                } else {
                    other.touch(*id, 100 * DAY).unwrap();
                }
                // It was not gone yet, so from here on it has to stay.
                if !other.formats(*id).unwrap().is_empty() {
                    safe.push(*id);
                }
            }
            safe
        });
        while store.expire(&rule(None, Some(30)), 100 * DAY).unwrap() {
            std::thread::sleep(Duration::from_millis(2));
        }
        user.join().unwrap()
    });
    assert!(!safe.is_empty());
    for id in safe {
        assert!(!store.formats(id).unwrap().is_empty(), "{id:?} is gone");
    }
}
