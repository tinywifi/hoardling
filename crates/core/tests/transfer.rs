use hoardling_core::{
    Added, Capture, CleanUp, ClipId, Expiry, Format, ImportError, Incoming, Origin, Outcome, Query,
    Skipped, Store,
};
use std::fs;
use std::io;
use std::path::Path;

fn clip(formats: &[(&str, &[u8])], at: i64) -> Capture {
    let format = |(name, data): &(&str, &[u8])| Format {
        name: (*name).into(),
        data: data.to_vec(),
    };
    Capture {
        formats: formats.iter().map(format).collect(),
        source_app: Some("editor".into()),
        at,
        origin: Origin::default(),
    }
}

fn text(s: &str, at: i64) -> Capture {
    clip(&[("text/plain", s.as_bytes())], at)
}

fn incoming(s: &str, at: i64) -> Incoming {
    Incoming {
        capture: text(s, at),
        group: Vec::new(),
        keep: false,
        title: None,
    }
}

fn organised(s: &str, at: i64, group: &[&str], title: &str) -> Incoming {
    Incoming {
        group: group.iter().map(|g| (*g).into()).collect(),
        keep: true,
        title: Some(title.into()),
        ..incoming(s, at)
    }
}

fn add(store: &mut Store, s: &str, at: i64) -> ClipId {
    match store.add(&text(s, at)).unwrap() {
        Added::New(id) | Added::Moved(id) => id,
        Added::TooLarge => panic!("too large"),
    }
}

fn open(path: &Path) -> Store {
    Store::open(path).unwrap().store
}

fn import(store: &mut Store, clips: &[Incoming]) -> Outcome {
    let read = |each: &mut hoardling_core::Clips<'_>| {
        for clip in clips {
            if !each(Ok(clip.clone())) {
                break;
            }
        }
        Ok::<(), io::Error>(())
    };
    store.import(read, |_| true).unwrap()
}

fn came(added: u64, merged: u64) -> Outcome {
    Outcome {
        added,
        merged,
        skipped: Vec::new(),
    }
}

fn previews(store: &Store) -> Vec<String> {
    let rows = store.recent(1000, None).unwrap();
    rows.into_iter().map(|r| r.preview).collect()
}

fn find(store: &Store, input: &str) -> Vec<String> {
    let rows = store
        .search(&Query::parse(input, 0, 0).unwrap(), 1000)
        .unwrap();
    rows.into_iter().map(|r| r.preview).collect()
}

// Everything that a person can see of a history, without the numbers in it that
// nobody sees.
fn everything(store: &Store) -> Vec<String> {
    let groups = store.groups().unwrap();
    let name = |id| &groups.iter().find(|g| g.id == id).unwrap().name;
    let clips = store.recent(100_000, None).unwrap();
    let clips = clips.into_iter().map(|r| {
        let formats = store.formats(r.id).unwrap();
        let group = r.group.map(name);
        format!(
            "{:?} {} {:?} {} {} {} {group:?} {:?} {:?} {:?} {formats:?}",
            r.kind, r.preview, r.source_app, r.used_at, r.size, r.keep, r.pin, r.title, r.hotkey,
        )
    });
    let tree = groups
        .iter()
        .map(|g| format!("{} in {:?}: {}", g.name, g.parent.map(name), g.clips));
    clips.chain(tree).collect()
}

fn files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn holds(dir: &Path, marker: &str) -> bool {
    files(dir).iter().any(|name| {
        let bytes = fs::read(dir.join(name)).unwrap();
        bytes.windows(marker.len()).any(|w| w == marker.as_bytes())
    })
}

#[test]
fn import_keeps_dates_groups_and_keep() {
    let mut store = Store::in_memory().unwrap();
    for (s, at) in [("old one", 100), ("old two", 200), ("old three", 300)] {
        add(&mut store, s, at);
    }
    let clips = [
        organised("newest", 400, &["work", "letters"], "a title"),
        incoming("between", 250),
        organised("oldest", 50, &["work"], "  "),
        incoming("also between", 150),
        incoming("just after", 251),
    ];
    assert_eq!(import(&mut store, &clips), came(5, 0));
    assert_eq!(
        previews(&store),
        [
            "newest",
            "old three",
            "just after",
            "between",
            "old two",
            "also between",
            "old one",
            "oldest"
        ]
    );
    let rows = store.recent(10, None).unwrap();
    let dates: Vec<i64> = rows.iter().map(|r| r.used_at).collect();
    assert_eq!(dates, [400, 300, 251, 250, 200, 150, 100, 50]);
    assert_eq!(store.details(rows[7].id).unwrap().unwrap().created_at, 50);
    assert!(rows[0].keep && rows[7].keep && !rows[1].keep && !rows[2].keep);
    assert_eq!(rows[0].title.as_deref(), Some("a title"));
    assert_eq!(rows[7].title, None);
    let groups = store.groups().unwrap();
    let names: Vec<_> = groups.iter().map(|g| (g.name.as_str(), g.clips)).collect();
    assert_eq!(names, [("work", 1), ("letters", 1)]);
    assert_eq!(rows[0].group, Some(groups[1].id));
    assert_eq!(groups[1].parent, Some(groups[0].id));
    assert_eq!(rows[7].group, Some(groups[0].id));

    // What is copied afterwards is on top.
    add(&mut store, "copied now", 500);
    assert_eq!(previews(&store)[0], "copied now");
}

#[test]
fn import_twice_adds_nothing() {
    let mut store = Store::in_memory().unwrap();
    add(&mut store, "here already", 120);
    let clips = [
        organised("one", 100, &["a", "b"], "first"),
        incoming("two", 200),
        organised("here already", 110, &["a"], "found"),
        incoming("two", 150),
    ];
    assert_eq!(import(&mut store, &clips), came(2, 2));
    let before = everything(&store);
    assert_eq!(import(&mut store, &clips), came(0, 4));
    assert_eq!(everything(&store), before);
    assert_eq!(previews(&store), ["two", "here already", "one"]);
}

#[test]
fn merge_does_not_move_a_grouped_clip() {
    let mut store = Store::in_memory().unwrap();
    let ids = ["mine", "bare", "top"].map(|s| add(&mut store, s, 100));
    let group = store.add_group(None, "my group").unwrap();
    store.set_group(&ids[..1], Some(group)).unwrap();
    store.set_title(ids[0], Some("my title")).unwrap();

    let clips = [
        organised("mine", 50, &["other"], "other title"),
        organised("bare", 60, &["theirs"], "their title"),
    ];
    assert_eq!(import(&mut store, &clips), came(0, 2));
    // Nothing is in the group "other", so it was not made.
    let groups = store.groups().unwrap();
    let names: Vec<_> = groups.iter().map(|g| (g.name.as_str(), g.clips)).collect();
    assert_eq!(names, [("my group", 1), ("theirs", 1)]);
    let mine = store.row(ids[0]).unwrap().unwrap();
    assert_eq!((mine.group, mine.keep), (Some(group), true));
    assert_eq!(mine.title.as_deref(), Some("my title"));
    let bare = store.row(ids[1]).unwrap().unwrap();
    assert_eq!((bare.group, bare.keep), (Some(groups[1].id), true));
    assert_eq!(bare.title.as_deref(), Some("their title"));
    // An older date moves nothing in the list.
    assert_eq!(previews(&store), ["top", "bare", "mine"]);
    assert_eq!((mine.used_at, bare.used_at), (100, 100));
}

#[test]
fn a_merged_clip_keeps_the_later_date_and_stands_there() {
    let mut store = Store::in_memory().unwrap();
    let first = add(&mut store, "first", 100);
    add(&mut store, "second", 200);
    add(&mut store, "third", 300);
    // The same clip twice in one source counts with its later date.
    let clips = [incoming("first", 250), incoming("first", 240)];
    assert_eq!(import(&mut store, &clips), came(0, 2));
    assert_eq!(previews(&store), ["third", "first", "second"]);
    assert_eq!(store.row(first).unwrap().unwrap().used_at, 250);
    assert_eq!(store.details(first).unwrap().unwrap().created_at, 100);
}

#[test]
fn an_import_brings_back_a_clip_that_waits_for_an_undo() {
    let mut store = Store::in_memory().unwrap();
    let ids =
        [("a", 100), ("b", 200), ("c", 300), ("d", 400)].map(|(s, at)| add(&mut store, s, at));
    store.set_title(ids[1], Some("still known")).unwrap();
    store.delete(&ids[..3]).unwrap();
    assert_eq!(
        import(&mut store, &[incoming("b", 150), incoming("new", 250)]),
        came(2, 0)
    );
    assert_eq!(previews(&store), ["d", "new", "b"]);
    assert_eq!(find(&store, "still"), ["b"]);
    // The undo of what was deleted before goes on working, with every clip in its place.
    assert_eq!(store.undo_delete().unwrap(), Some(2));
    assert_eq!(previews(&store), ["d", "c", "new", "b", "a"]);
    assert_eq!(store.undo_delete().unwrap(), None);
}

#[test]
fn a_clip_out_of_a_deleted_group_comes_back_without_it() {
    let mut store = Store::in_memory().unwrap();
    let id = add(&mut store, "a", 100);
    let group = store.add_group(None, "gone").unwrap();
    store.set_group(&[id], Some(group)).unwrap();
    store.remove_group(group, true).unwrap();
    assert_eq!(import(&mut store, &[incoming("a", 100)]), came(1, 0));
    assert_eq!(store.row(id).unwrap().unwrap().group, None);
}

// A list out of the order of its dates is possible, after a clock was set back.
#[test]
fn clips_that_were_here_keep_their_order() {
    let mut store = Store::in_memory().unwrap();
    let mut seed = 7u64;
    let mut random = move |n: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) % n
    };
    for round in 0..30 {
        for i in 0..random(12) {
            add(
                &mut store,
                &format!("copied {round} {i}"),
                random(1000) as i64,
            );
        }
        let some = store.recent(4, None).unwrap();
        let ids: Vec<ClipId> = some.iter().map(|r| r.id).collect();
        if round % 3 == 0 {
            store.delete(&ids[..ids.len().min(2)]).unwrap();
        }
        let before: Vec<ClipId> = store
            .recent(10_000, None)
            .unwrap()
            .iter()
            .map(|r| r.id)
            .collect();
        let clips: Vec<Incoming> = (0..random(20))
            .map(|i| incoming(&format!("came {round} {i}"), random(1000) as i64))
            .collect();
        import(&mut store, &clips);
        let after = store.recent(10_000, None).unwrap();
        assert_eq!(after.len(), before.len() + clips.len());
        let old: Vec<ClipId> = after
            .iter()
            .map(|r| r.id)
            .filter(|id| before.contains(id))
            .collect();
        assert_eq!(old, before, "round {round}");
        let new: Vec<i64> = after
            .iter()
            .filter(|r| !before.contains(&r.id))
            .map(|r| r.used_at)
            .collect();
        assert!(new.is_sorted_by(|a, b| a >= b), "round {round}: {new:?}");
        store.undo_delete().unwrap();
        let back = store.recent(10_000, None).unwrap();
        assert!(back.is_sorted_by(|a, b| a.seq > b.seq));
    }
}

#[test]
fn cancelled_import_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let mut store = open(&path);
    let id = add(&mut store, "here", 100);
    store.add_group(None, "mine").unwrap();
    let before = everything(&store);
    let clips: Vec<Incoming> = (0..50)
        .map(|i| organised(&format!("SECRETWORD {i}"), i, &["g"], "t"))
        .chain([organised("here", 900, &["g"], "SECRETWORD")])
        .collect();
    for stop_after in [0, 30, 51] {
        let mut seen = Vec::new();
        let cancelled = store.import(
            |each| {
                clips.iter().all(|c| each(Ok(c.clone())));
                Ok::<(), io::Error>(())
            },
            |done| {
                seen.push(done);
                done < stop_after
            },
        );
        assert!(
            matches!(cancelled, Err(ImportError::Cancelled)),
            "{cancelled:?}"
        );
        assert_eq!(seen, (0..=stop_after).collect::<Vec<_>>());
        assert_eq!(everything(&store), before);
        // Not even the log keeps anything of it.
        assert!(!holds(dir.path(), "SECRETWORD"), "after {stop_after}");
    }
    // The store works as before.
    store.touch(id, 200).unwrap();
    assert_eq!(import(&mut store, &clips), came(50, 1));
}

#[test]
fn what_cannot_be_taken_is_counted_with_its_reason() {
    let mut store = Store::in_memory().unwrap();
    store.set_max_clip_bytes(10);
    let empty = Incoming {
        capture: clip(&[], 1),
        ..incoming("", 1)
    };
    let said = Skipped {
        what: "a picture".into(),
        why: "it lists files on another computer",
    };
    let clips = [
        Ok(incoming("ten bytes!", 1)),
        Ok(incoming("eleven byte", 2)),
        Ok(empty),
        Err(said),
    ];
    let outcome = store
        .import(
            |each| {
                clips.iter().all(|c| each(c.clone()));
                Ok::<(), io::Error>(())
            },
            |_| true,
        )
        .unwrap();
    assert_eq!((outcome.added, outcome.merged), (1, 0));
    assert_eq!(
        outcome.skipped,
        [
            "it is too large",
            "nothing is stored for it",
            "it lists files on another computer"
        ]
    );
}

#[test]
fn imported_clips_are_found_and_stay_so() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let mut store = open(&path);
    let old = add(&mut store, "an old recipe", 100);
    let mut clips: Vec<Incoming> = (0..3000)
        .map(|i| incoming(&format!("numbered w{i}w"), i))
        .collect();
    clips.push(organised("untitled", 1, &[], "marmalade"));
    clips.push(organised("an old recipe", 1, &[], "quince"));
    import(&mut store, &clips);
    let check = |store: &Store| {
        for (input, found) in [
            ("w17w", "numbered w17w"),
            ("w2999w", "numbered w2999w"),
            ("marmalade", "untitled"),
            ("quince", "an old recipe"),
            ("recipe", "an old recipe"),
        ] {
            assert_eq!(find(store, input), [found], "{input}");
        }
    };
    check(&store);
    store.delete_now(&[old]).unwrap();
    assert!(find(&store, "quince").is_empty());
    import(&mut store, &clips[3001..]);
    for _ in 0..10_000 {
        if store.compact(200).unwrap() == CleanUp::Done {
            break;
        }
    }
    assert_eq!(store.compact(200).unwrap(), CleanUp::Done);
    check(&store);
    drop(store);
    check(&open(&path));
}

#[test]
fn the_list_can_be_read_during_an_import() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clips.db");
    let mut store = open(&path);
    let mut other = open(&path);
    add(&mut other, "here", 100);
    let clips: Vec<Incoming> = (0..200)
        .map(|i| incoming(&format!("clip {i}"), i))
        .collect();
    store
        .import(
            |each| {
                clips.iter().all(|c| each(Ok(c.clone())));
                Ok::<(), io::Error>(())
            },
            |_| {
                assert_eq!(previews(&other), ["here"]);
                true
            },
        )
        .unwrap();
    assert_eq!(previews(&other).len(), 201);
    add(&mut other, "copied meanwhile", 101);
    assert_eq!(previews(&store)[0], "copied meanwhile");
}

// The app has to ask before that happens.
#[test]
fn the_limits_take_imported_clips_by_their_own_dates() {
    let mut store = Store::in_memory().unwrap();
    add(&mut store, "today", 1000);
    let clips = [incoming("long ago", 1), organised("kept", 2, &[], "t")];
    import(&mut store, &clips);
    let rule = Expiry {
        max_clips: Some(1),
        max_age_days: None,
    };
    while store.expire(&rule, 1000).unwrap() {}
    assert_eq!(previews(&store), ["today", "kept"]);
}
