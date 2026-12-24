use hoardling_core::{Capture, ClipId, Expiry, Format, Origin, Store};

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

#[test]
fn count_limit_drops_oldest() {
    let mut store = Store::in_memory().unwrap();
    for i in 0..12 {
        add(&mut store, &format!("clip {i}"), i);
    }
    assert_eq!(store.expire(&rule(Some(10), None), 100).unwrap(), 2);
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
    assert_eq!(store.expire(&rule(None, Some(30)), now).unwrap(), 1);
    assert_eq!(previews(&store), ["old but used", "recent"]);
}

#[test]
fn age_limit_is_exclusive_at_the_edge() {
    let mut store = Store::in_memory().unwrap();
    add(&mut store, "edge", 0);
    add(&mut store, "just over", -1);
    assert_eq!(store.expire(&rule(None, Some(1)), DAY).unwrap(), 1);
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
    assert_eq!(store.expire(&rule(Some(5), Some(1)), 400 * DAY).unwrap(), 9);
    assert_eq!(previews(&store), ["clip 2", "clip 1", "clip 0"]);

    store.set_keep(ids[0], false).unwrap();
    assert_eq!(store.expire(&rule(None, Some(1)), 400 * DAY).unwrap(), 1);
}

#[test]
fn kept_clips_do_not_count_toward_the_limit() {
    let mut store = Store::in_memory().unwrap();
    let first = add(&mut store, "kept", 0);
    store.set_keep(first, true).unwrap();
    for i in 1..=5 {
        add(&mut store, &format!("clip {i}"), i);
    }
    assert_eq!(store.expire(&rule(Some(5), None), 100).unwrap(), 0);
    assert_eq!(previews(&store).len(), 6);
}

#[test]
fn no_limits_removes_nothing() {
    let mut store = Store::in_memory().unwrap();
    for i in 0..5 {
        add(&mut store, &format!("clip {i}"), i);
    }
    assert_eq!(store.expire(&rule(None, None), i64::MAX).unwrap(), 0);
    assert_eq!(previews(&store).len(), 5);
}

#[test]
fn a_zero_count_limit_removes_every_unkept_clip() {
    let mut store = Store::in_memory().unwrap();
    let a = add(&mut store, "a", 1);
    add(&mut store, "b", 2);
    store.set_keep(a, true).unwrap();
    assert_eq!(store.expire(&rule(Some(0), None), 10).unwrap(), 1);
    assert_eq!(previews(&store), ["a"]);
}
