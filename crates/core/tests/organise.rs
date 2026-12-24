use hoardling_core::{
    Added, Capture, ClipId, Error, Expiry, Format, GroupId, Pin, Query, Row, Store,
};

const DAY: i64 = 86_400_000;
const NOW: i64 = 1_800_000_000_000;

fn text(s: &str) -> Capture {
    Capture {
        formats: vec![Format {
            name: "text/plain".into(),
            data: s.as_bytes().to_vec(),
        }],
        source_app: Some("notes".into()),
        at: NOW,
    }
}

fn add(store: &mut Store, s: &str) -> ClipId {
    match store.add(&text(s)).unwrap() {
        Added::New(id) => id,
        other => panic!("expected a new clip, got {other:?}"),
    }
}

fn store_with<const N: usize>(texts: [&str; N]) -> (Store, [ClipId; N]) {
    let mut store = Store::in_memory().unwrap();
    let ids = texts.map(|t| add(&mut store, t));
    (store, ids)
}

fn previews(rows: Vec<Row>) -> Vec<String> {
    rows.into_iter().map(|r| r.preview).collect()
}

fn list(store: &Store) -> Vec<String> {
    previews(store.recent(1000, None).unwrap())
}

fn find(store: &Store, input: &str) -> Vec<String> {
    let q = Query::parse(input, NOW, 0).unwrap();
    previews(store.search(&q, 1000).unwrap())
}

fn row(store: &Store, id: ClipId) -> Row {
    let rows = store.recent(1000, None).unwrap();
    rows.into_iter().find(|r| r.id == id).unwrap()
}

fn expire_all(store: &mut Store) -> usize {
    let rule = Expiry {
        max_clips: Some(0),
        max_age_days: Some(1),
    };
    store.expire(&rule, NOW + 400 * DAY).unwrap()
}

fn group_names(store: &Store) -> Vec<String> {
    let groups = store.groups().unwrap();
    groups.into_iter().map(|g| g.name).collect()
}

fn parent_of(store: &Store, id: GroupId) -> Option<GroupId> {
    let groups = store.groups().unwrap();
    groups.into_iter().find(|g| g.id == id).unwrap().parent
}

fn clips_in(store: &Store, id: GroupId) -> u32 {
    let groups = store.groups().unwrap();
    groups.into_iter().find(|g| g.id == id).unwrap().clips
}

#[test]
fn groups_list_parents_first_and_sort_by_name() {
    let mut store = Store::in_memory().unwrap();
    let work = store.add_group(None, "work").unwrap();
    let art = store.add_group(None, "Art").unwrap();
    store.add_group(Some(work), "zeta").unwrap();
    let alpha = store.add_group(Some(work), "Alpha").unwrap();
    store.add_group(Some(alpha), "deep").unwrap();
    store.add_group(Some(art), "ink").unwrap();
    let expected = ["Art", "ink", "work", "Alpha", "deep", "zeta"];
    assert_eq!(group_names(&store), expected);
    assert_eq!(parent_of(&store, alpha), Some(work));

    store.rename_group(alpha, "zz last").unwrap();
    let expected = ["Art", "ink", "work", "zeta", "zz last", "deep"];
    assert_eq!(group_names(&store), expected);
}

#[test]
fn moving_to_a_group_does_not_copy() {
    let (mut store, [a, b, _]) = store_with(["a", "b", "c"]);
    let one = store.add_group(None, "one").unwrap();
    let two = store.add_group(None, "two").unwrap();
    store.set_group(&[a, b], Some(one)).unwrap();
    store.set_group(&[a], Some(two)).unwrap();

    assert_eq!(list(&store), ["c", "b", "a"]);
    assert_eq!(row(&store, a).group, Some(two));
    assert_eq!((clips_in(&store, one), clips_in(&store, two)), (1, 1));
    assert_eq!(find(&store, "in:one"), ["b"]);
    assert_eq!(find(&store, "in:two"), ["a"]);

    store.set_group(&[a], None).unwrap();
    assert_eq!(row(&store, a).group, None);
    assert_eq!(list(&store), ["c", "b", "a"]);
    assert!(find(&store, "in:two").is_empty());
}

#[test]
fn copying_a_grouped_clip_again_leaves_it_in_its_group() {
    let (mut store, [a, _]) = store_with(["a", "b"]);
    let group = store.add_group(None, "one").unwrap();
    store.set_group(&[a], Some(group)).unwrap();
    assert_eq!(store.add(&text("a")).unwrap(), Added::Moved(a));
    assert_eq!(list(&store), ["a", "b"]);
    assert_eq!(row(&store, a).group, Some(group));
}

#[test]
fn group_cannot_move_into_its_child() {
    let mut store = Store::in_memory().unwrap();
    let a = store.add_group(None, "a").unwrap();
    let b = store.add_group(Some(a), "b").unwrap();
    let c = store.add_group(Some(b), "c").unwrap();
    for target in [a, b, c] {
        let err = store.move_group(a, Some(target)).unwrap_err();
        assert!(matches!(err, Error::GroupLoop), "{err}");
    }
    assert_eq!(parent_of(&store, a), None);
}

#[test]
fn two_moves_together_cannot_make_a_loop() {
    let mut store = Store::in_memory().unwrap();
    let a = store.add_group(None, "a").unwrap();
    let b = store.add_group(None, "b").unwrap();
    let c = store.add_group(None, "c").unwrap();
    store.move_group(a, Some(b)).unwrap();
    assert!(store.move_group(b, Some(a)).is_err());
    store.move_group(b, Some(c)).unwrap();
    assert!(store.move_group(c, Some(a)).is_err());
    assert_eq!(group_names(&store), ["c", "b", "a"]);

    store.move_group(a, None).unwrap();
    store.move_group(c, Some(a)).unwrap();
    assert_eq!(group_names(&store), ["a", "c", "b"]);
}

#[test]
fn group_order_does_not_drift() {
    let mut store = Store::in_memory().unwrap();
    let ids: Vec<GroupId> = ["b", "a", "d", "c", "a"]
        .iter()
        .map(|n| store.add_group(None, n).unwrap())
        .collect();
    let ids_in_order = |store: &Store| -> Vec<GroupId> {
        store.groups().unwrap().into_iter().map(|g| g.id).collect()
    };
    let before = ids_in_order(&store);
    for i in 0..200 {
        let (from, to) = (ids[i % 5], ids[(i * 3 + 1) % 5]);
        if from != to {
            store.move_group(from, Some(to)).unwrap();
            store.move_group(from, None).unwrap();
        }
    }
    assert_eq!(ids_in_order(&store), before);
}

#[test]
fn removing_a_group_keeps_its_clips() {
    let (mut store, [a, b, _]) = store_with(["a", "b", "c"]);
    let top = store.add_group(None, "top").unwrap();
    let inner = store.add_group(Some(top), "inner").unwrap();
    store.set_group(&[a], Some(top)).unwrap();
    store.set_group(&[b], Some(inner)).unwrap();

    store.remove_group(top, false).unwrap();
    assert!(store.groups().unwrap().is_empty());
    assert_eq!(list(&store), ["c", "b", "a"]);
    assert_eq!(row(&store, a).group, None);
    // Without its group a clip would be next in line for the usual limits.
    assert_eq!(expire_all(&mut store), 1);
    assert_eq!(list(&store), ["b", "a"]);
}

#[test]
fn removing_a_group_with_its_clips_spares_the_rest() {
    let (mut store, [a, b, _, d]) = store_with(["a", "b", "c", "d"]);
    let top = store.add_group(None, "top").unwrap();
    let inner = store.add_group(Some(top), "inner").unwrap();
    let other = store.add_group(None, "other").unwrap();
    store.set_group(&[a], Some(top)).unwrap();
    store.set_group(&[b], Some(inner)).unwrap();
    store.set_group(&[d], Some(other)).unwrap();

    store.remove_group(top, true).unwrap();
    assert_eq!(group_names(&store), ["other"]);
    assert_eq!(list(&store), ["d", "c"]);
}

#[test]
fn grouped_clips_never_expire() {
    let (mut store, [a, _]) = store_with(["a", "b"]);
    let group = store.add_group(None, "one").unwrap();
    store.set_group(&[a], Some(group)).unwrap();
    assert_eq!(expire_all(&mut store), 1);
    assert_eq!(list(&store), ["a"]);
}

#[test]
fn in_filter_covers_subgroups() {
    let (mut store, [a, b, c, _]) = store_with(["word a", "word b", "word c", "word d"]);
    let top = store.add_group(None, "Работа 1").unwrap();
    let inner = store.add_group(Some(top), "inner").unwrap();
    let deepest = store.add_group(Some(inner), "deepest").unwrap();
    store.set_group(&[a], Some(top)).unwrap();
    store.set_group(&[b], Some(inner)).unwrap();
    store.set_group(&[c], Some(deepest)).unwrap();

    let all = ["word c", "word b", "word a"];
    assert_eq!(find(&store, "in:\"РАБОТА 1\""), all);
    assert_eq!(find(&store, "word in:\"работа 1\""), all);
    assert_eq!(find(&store, "in:\"работа 1\" /word [ab]/"), all[1..]);
    assert_eq!(find(&store, "in:Inner"), all[..2]);
    assert!(find(&store, "in:nowhere").is_empty());
    // Without a closing quote it is a name like any other.
    assert!(find(&store, "in:\"inner").is_empty());
}

#[test]
fn group_path_is_created_once() {
    let mut store = Store::in_memory().unwrap();
    let path = |parts: &[&str]| parts.iter().map(|p| p.to_string()).collect::<Vec<_>>();
    let first = store.group_at(&path(&["work", "notes"])).unwrap();
    assert!(first.is_some());
    assert_eq!(store.group_at(&path(&["work", "notes"])).unwrap(), first);
    let beside = store.group_at(&path(&["work", "Notes"])).unwrap();
    assert_ne!(beside, first);
    store.group_at(&path(&["notes"])).unwrap();
    let mut names = group_names(&store);
    names.sort();
    assert_eq!(names, ["Notes", "notes", "notes", "work"]);
    assert_eq!(store.group_at(&[]).unwrap(), None);
    assert_eq!(store.group_at(&path(&[" ", ""])).unwrap(), None);
}

#[test]
fn bad_group_requests_are_refused() {
    let (mut store, [a]) = store_with(["a"]);
    let group = store.add_group(None, "  one ").unwrap();
    assert_eq!(group_names(&store), ["one"]);
    let gone = GroupId(999);
    assert!(matches!(store.add_group(None, "  "), Err(Error::EmptyName)));
    assert!(matches!(
        store.rename_group(group, ""),
        Err(Error::EmptyName)
    ));
    assert!(matches!(
        store.add_group(Some(gone), "x"),
        Err(Error::Missing)
    ));
    assert!(matches!(store.rename_group(gone, "x"), Err(Error::Missing)));
    assert!(matches!(store.move_group(gone, None), Err(Error::Missing)));
    assert!(matches!(
        store.move_group(group, Some(gone)),
        Err(Error::Missing)
    ));
    assert!(matches!(
        store.set_group(&[a], Some(gone)),
        Err(Error::Missing)
    ));
    assert!(matches!(
        store.remove_group(gone, true),
        Err(Error::Missing)
    ));
    assert_eq!(list(&store), ["a"]);
}

#[test]
fn group_ids_are_never_reused() {
    let mut store = Store::in_memory().unwrap();
    let a = store.add_group(None, "a").unwrap();
    store.remove_group(a, false).unwrap();
    assert_ne!(store.add_group(None, "b").unwrap(), a);
}

fn pins(store: &Store) -> Vec<String> {
    let rows = store.pinned().unwrap();
    rows.into_iter()
        .map(|r| match r.pin.unwrap() {
            Pin::Top => format!("^{}", r.preview),
            Pin::Bottom => format!("_{}", r.preview),
        })
        .collect()
}

#[test]
fn pins_keep_the_order_they_were_given() {
    let (mut store, [a, b, c, d, _]) = store_with(["a", "b", "c", "d", "e"]);
    store.set_pin(&[d], Some(Pin::Bottom)).unwrap();
    store.set_pin(&[c, a], Some(Pin::Top)).unwrap();
    store.set_pin(&[b], Some(Pin::Top)).unwrap();
    assert_eq!(pins(&store), ["^c", "^a", "^b", "_d"]);

    // Pinning again changes nothing, and nor does using the clip.
    store.set_pin(&[c, b], Some(Pin::Top)).unwrap();
    store.touch(b, NOW + 1).unwrap();
    store.add(&text("a")).unwrap();
    assert_eq!(pins(&store), ["^c", "^a", "^b", "_d"]);

    store.set_pin(&[c], Some(Pin::Bottom)).unwrap();
    assert_eq!(pins(&store), ["^a", "^b", "_d", "_c"]);
    store.set_pin(&[a, d], None).unwrap();
    assert_eq!(pins(&store), ["^b", "_c"]);
    assert_eq!(row(&store, a).pin, None);
    assert_eq!(list(&store), ["a", "b", "e", "d", "c"]);
}

#[test]
fn a_pin_moves_to_the_chosen_place() {
    let (mut store, [a, b, c, d]) = store_with(["a", "b", "c", "d"]);
    store.set_pin(&[a, b, c], Some(Pin::Top)).unwrap();
    store.set_pin(&[d], Some(Pin::Bottom)).unwrap();
    store.move_pin(c, 0).unwrap();
    assert_eq!(pins(&store), ["^c", "^a", "^b", "_d"]);
    store.move_pin(c, 1).unwrap();
    assert_eq!(pins(&store), ["^a", "^c", "^b", "_d"]);
    store.move_pin(a, 99).unwrap();
    assert_eq!(pins(&store), ["^c", "^b", "^a", "_d"]);
    store.move_pin(d, 0).unwrap();
    assert_eq!(pins(&store), ["^c", "^b", "^a", "_d"]);
    assert!(matches!(
        store.move_pin(ClipId(999), 0),
        Err(Error::Missing)
    ));
}

#[test]
fn pin_order_does_not_drift() {
    let mut store = Store::in_memory().unwrap();
    let ids: Vec<ClipId> = (0..12).map(|i| add(&mut store, &format!("{i}"))).collect();
    store.set_pin(&ids, Some(Pin::Top)).unwrap();
    let mut expected: Vec<usize> = (0..12).collect();
    let mut n = 7usize;
    for step in 0..1000 {
        n = (n * 31 + 17) % 1009;
        let from = n % expected.len();
        let to = (n / 12) % 13;
        let clip = expected.remove(from);
        if step % 10 == 0 {
            store.set_pin(&[ids[clip]], None).unwrap();
            store.set_pin(&[ids[clip]], Some(Pin::Top)).unwrap();
            expected.push(clip);
        } else {
            store.move_pin(ids[clip], to as u32).unwrap();
            expected.insert(to.min(expected.len()), clip);
        }
        let shown: Vec<String> = expected.iter().map(|i| format!("^{i}")).collect();
        assert_eq!(pins(&store), shown, "after step {step}");
    }
}

#[test]
fn pinned_clips_never_expire() {
    let (mut store, [a, _, c]) = store_with(["a", "b", "c"]);
    store.set_pin(&[a], Some(Pin::Top)).unwrap();
    store.set_pin(&[c], Some(Pin::Bottom)).unwrap();
    assert_eq!(expire_all(&mut store), 1);
    assert_eq!(list(&store), ["c", "a"]);
}
