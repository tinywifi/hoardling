use hoardling_core::{
    Added, Capture, Expiry, Format, Kind, Match, Origin, Pin, Query, QueryError, Store,
};

const DAY: i64 = 86_400_000;
const NOW: i64 = 1_800_000_000_000;

fn clip(text: &str, app: Option<&str>, at: i64) -> Capture {
    Capture {
        formats: vec![Format {
            name: "text/plain".into(),
            data: text.as_bytes().to_vec(),
        }],
        source_app: app.map(str::to_string),
        at,
        origin: Origin::default(),
    }
}

fn store_with(texts: &[&str]) -> Store {
    let mut store = Store::in_memory().unwrap();
    for (i, t) in texts.iter().enumerate() {
        store.add(&clip(t, None, NOW - 1000 + i as i64)).unwrap();
    }
    store
}

fn find(store: &Store, input: &str) -> Vec<String> {
    let q = Query::parse(input, NOW, 0).unwrap();
    let rows = store.search(&q, 100).unwrap();
    rows.into_iter().map(|r| r.preview).collect()
}

#[test]
fn plain_ignores_case() {
    let store = store_with(&["Hello World", "goodbye"]);
    assert_eq!(find(&store, "hello world"), ["Hello World"]);
    assert_eq!(find(&store, "WORLD"), ["Hello World"]);
    assert_eq!(find(&store, "  hello   world "), ["Hello World"]);
    assert!(find(&store, "world hello").is_empty());
}

#[test]
fn finds_text_past_the_preview() {
    let long = format!("{} needle in the tail", "x".repeat(500));
    let store = store_with(&[&long, "other"]);
    assert_eq!(find(&store, "needle").len(), 1);
    assert_eq!(find(&store, "ne").len(), 1);
    assert_eq!(find(&store, "/needle/").len(), 1);
}

#[test]
fn results_are_newest_first_and_limited() {
    let store = store_with(&["item 1", "item 2", "item 3"]);
    assert_eq!(find(&store, "item"), ["item 3", "item 2", "item 1"]);
    let q = Query::parse("item", NOW, 0).unwrap();
    assert_eq!(store.search(&q, 2).unwrap().len(), 2);
    assert!(store.search(&q, 0).unwrap().is_empty());
}

#[test]
fn empty_query_lists_everything() {
    let store = store_with(&["a", "b"]);
    assert_eq!(find(&store, "   "), ["b", "a"]);
}

#[test]
fn regex_matches() {
    let store = store_with(&["order 1234", "order abcd", "ORDER 77"]);
    assert_eq!(find(&store, r"/order \d{4}/"), ["order 1234"]);
    assert_eq!(find(&store, r"/^order\s+\d+$/"), ["ORDER 77", "order 1234"]);
}

#[test]
fn wildcard_matches() {
    let store = store_with(&["report.txt", "report.pdf", "notes.txt", "a\nb"]);
    assert_eq!(find(&store, "*.txt"), ["notes.txt", "report.txt"]);
    assert_eq!(find(&store, "repor?.pdf"), ["report.pdf"]);
    assert_eq!(find(&store, "a*b"), ["a b"]);
}

#[test]
fn bad_regex_is_reported() {
    assert!(matches!(
        Query::parse("/(/", NOW, 0),
        Err(QueryError::Regex(_))
    ));
}

#[test]
fn special_characters_are_literal() {
    let store = store_with(&[
        "rate 100% done",
        "rate 100 done",
        "snake_case",
        "snakecase",
        r#"a"b"#,
        "a b",
    ]);
    assert_eq!(find(&store, "%"), ["rate 100% done"]);
    assert_eq!(find(&store, "_"), ["snake_case"]);
    assert_eq!(find(&store, "\""), [r#"a"b"#]);
    assert_eq!(find(&store, "100%"), ["rate 100% done"]);
    assert_eq!(find(&store, "a\"b"), [r#"a"b"#]);
    assert_eq!(find(&store, "e_c"), ["snake_case"]);
    assert_eq!(find(&store, "100% d"), ["rate 100% done"]);
}

#[test]
fn wildcard_characters_alone_are_literal() {
    let store = store_with(&["2*3", "2x3", "what?", "what"]);
    assert_eq!(find(&store, "*"), ["2*3"]);
    assert_eq!(find(&store, "?"), ["what?"]);
    assert!(find(&store, "**").is_empty());
}

#[test]
fn escaped_star_is_literal() {
    let store = store_with(&["a*b", "axb"]);
    assert_eq!(find(&store, r"a\*b"), ["a*b"]);
    assert_eq!(find(&store, "a*b"), ["axb", "a*b"]);
}

#[test]
fn short_queries_work() {
    let store = store_with(&["café", "cafe", "xyz", "É"]);
    assert_eq!(find(&store, "é"), ["É", "café"]);
    assert_eq!(find(&store, "z"), ["xyz"]);
    assert_eq!(find(&store, "yz"), ["xyz"]);
    assert_eq!(find(&store, "fé"), ["café"]);
    assert!(find(&store, "qq").is_empty());
}

#[test]
fn filters_combine() {
    let mut store = Store::in_memory().unwrap();
    store
        .add(&clip("draft one", Some("Firefox.exe"), NOW - DAY))
        .unwrap();
    store
        .add(&clip("draft two", Some("code.exe"), NOW - DAY))
        .unwrap();
    store
        .add(&clip("draft three", Some("firefox.exe"), NOW - 10 * DAY))
        .unwrap();
    let png = Capture {
        formats: vec![Format {
            name: "image/png".into(),
            data: b"not really a png".to_vec(),
        }],
        source_app: Some("firefox.exe".into()),
        at: NOW - DAY,
        origin: Origin::default(),
    };
    assert!(matches!(store.add(&png).unwrap(), Added::New(_)));

    assert_eq!(
        find(&store, "draft app:firefox"),
        ["draft three", "draft one"]
    );
    assert_eq!(find(&store, "draft app:firefox since:3d"), ["draft one"]);
    assert_eq!(find(&store, "app:firefox kind:image").len(), 1);
    assert_eq!(find(&store, "kind:text since:3d until:1h").len(), 2);
    assert_eq!(
        find(&store, "kind:text draft since:3d app:code"),
        ["draft two"]
    );
    assert!(find(&store, "kind:files").is_empty());
}

#[test]
fn filters_parse_to_fields() {
    let q = Query::parse("kind:image app:x since:2d until:2026-12-01 hi", NOW, 0).unwrap();
    assert_eq!(q.kind, Some(Kind::Image));
    assert_eq!(q.app.as_deref(), Some("x"));
    assert_eq!(q.after, Some(NOW - 2 * DAY));
    assert_eq!(q.before, Some(1_796_169_600_000));
    assert!(matches!(q.matching, Match::Plain(ref s) if s == "hi"));
    assert!(matches!(
        Query::parse("kind:nope", NOW, 0),
        Err(QueryError::Filter { .. })
    ));
    assert!(matches!(
        Query::parse("since:2026-02-30", NOW, 0),
        Err(QueryError::Filter { .. })
    ));
}

#[test]
fn filters_work_with_a_regex() {
    let store = store_with(&["abc 1", "abc 22"]);
    assert_eq!(find(&store, r"kind:text /abc\s\d\d/ since:1d"), ["abc 22"]);
}

#[test]
fn unknown_filter_is_text() {
    let store = store_with(&["see http://x now", "foo:bar", "other"]);
    assert_eq!(find(&store, "http://x"), ["see http://x now"]);
    assert_eq!(find(&store, "foo:bar"), ["foo:bar"]);
    assert_eq!(find(&store, "kind:"), Vec::<String>::new());
}

#[test]
fn deleted_and_expired_clips_are_not_found() {
    let mut store = Store::in_memory().unwrap();
    let a = match store.add(&clip("alpha unique", None, 1)).unwrap() {
        Added::New(id) => id,
        other => panic!("{other:?}"),
    };
    store.add(&clip("beta unique", None, 2)).unwrap();
    store.add(&clip("gamma unique", None, NOW)).unwrap();
    assert_eq!(find(&store, "unique").len(), 3);

    store.delete(&[a]).unwrap();
    assert_eq!(find(&store, "unique").len(), 2);
    assert!(find(&store, "alpha").is_empty());
    assert!(find(&store, "al").is_empty());

    let rule = Expiry {
        max_clips: None,
        max_age_days: Some(1),
    };
    assert_eq!(store.expire(&rule, NOW).unwrap(), 1);
    assert_eq!(find(&store, "unique"), ["gamma unique"]);
    assert!(find(&store, "beta").is_empty());
    assert!(find(&store, "/beta/").is_empty());
}

#[test]
fn copying_again_keeps_one_hit() {
    let mut store = store_with(&["same text"]);
    store.add(&clip("same text", None, NOW)).unwrap();
    assert_eq!(find(&store, "same").len(), 1);
}

#[test]
fn file_lists_are_searched_by_name() {
    let mut store = Store::in_memory().unwrap();
    let files = Capture {
        formats: vec![Format {
            name: "text/uri-list".into(),
            data: b"file:///home/me/budget-2026.xlsx\r\n".to_vec(),
        }],
        source_app: None,
        at: NOW,
        origin: Origin::default(),
    };
    store.add(&files).unwrap();
    assert_eq!(find(&store, "budget-2026").len(), 1);
    assert_eq!(find(&store, "*.xlsx").len(), 1);
}

#[test]
#[ignore]
fn search_speed() {
    use std::time::Instant;

    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(&dir.path().join("speed.db")).unwrap().store;
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let words: Vec<String> = (0..5000)
        .map(|i| format!("w{:x}", i * 2654435761u64 % 99991))
        .collect();
    for i in 0..1000 {
        let n = if i % 20 == 0 { 100 * 1024 } else { 400 };
        let mut text = String::with_capacity(n + 16);
        while text.len() < n {
            text.push_str(&words[(next() % 5000) as usize]);
            text.push(' ');
        }
        store.add(&clip(&text, Some("bench"), NOW + i)).unwrap();
    }

    let median = |input: &str| {
        let q = Query::parse(input, NOW, 0).unwrap();
        let mut runs: Vec<u128> = (0..20)
            .map(|_| {
                let t = Instant::now();
                let _ = store.search(&q, 100).unwrap();
                t.elapsed().as_micros()
            })
            .collect();
        runs.sort();
        (runs[9] + runs[10]) / 2
    };
    println!("plain    {:>8} us", median("w1a2f"));
    println!("short    {:>8} us", median("w1"));
    println!("wildcard {:>8} us", median("w1a2*f"));
    println!("regex    {:>8} us", median("/w1a2\\w/"));
    println!("miss     {:>8} us", median("zzzzzz"));
}

#[test]
fn dates_start_at_the_users_midnight() {
    let q = Query::parse("since:2026-12-25 until:2026-12-25", NOW, 420).unwrap();
    assert_eq!(q.after, Some(1_798_131_600_000));
    assert_eq!(q.before, Some(1_798_218_000_000));
    let q = Query::parse("since:today", NOW, 420).unwrap();
    assert_eq!(q.after, Some(1_799_946_000_000));
    let q = Query::parse("since:today", NOW, -600).unwrap();
    assert_eq!(q.after, Some(1_799_920_800_000));
    let q = Query::parse("since:yesterday until:yesterday", NOW, 420).unwrap();
    assert_eq!(q.after, Some(1_799_946_000_000 - DAY));
    assert_eq!(q.before, Some(1_799_946_000_000));
}

#[test]
fn absurd_years_are_query_errors() {
    for input in [
        "since:99999999999-01-01",
        "until:10000-01-01",
        "since:0-01-01",
        "since:9223372036854775807-12-31",
        "until:9999999999999999999-1-1",
    ] {
        assert!(
            matches!(Query::parse(input, NOW, 0), Err(QueryError::Filter { .. })),
            "{input}"
        );
    }
    assert!(Query::parse("until:9999-12-31", NOW, 0).is_ok());
}

#[test]
fn short_and_long_queries_see_the_same_text() {
    let past = format!("{} zqk", "x".repeat(300_000));
    let near = format!("{} wvj", "x".repeat(1000));
    let store = store_with(&[&past, &near]);
    for q in ["zqk", "zq", "k", "/zqk/", "z*k"] {
        assert!(find(&store, q).is_empty(), "{q} reached past the prefix");
    }
    for q in ["wvj", "wv", "j", "/wvj/", "w*j"] {
        assert_eq!(find(&store, q).len(), 1, "{q}");
    }
}

fn hostile_store(clips: usize) -> Store {
    let mut store = Store::in_memory().unwrap();
    for i in 0..clips {
        let body = format!("{}{i}", "a".repeat(200_000));
        store.add(&clip(&body, None, NOW + i as i64)).unwrap();
    }
    store
}

#[test]
fn hostile_patterns_are_bounded() {
    use std::time::Instant;
    let mut store = hostile_store(40);
    store.set_search_budget(std::time::Duration::from_millis(100));
    for pattern in [
        "/(a|aa|aaa|aaaa){1,1000}b/",
        "/(a|aa|aaa|aaaa){1,40}b/",
        "/(\\w+\\s*)+$b/",
    ] {
        let started = Instant::now();
        match Query::parse(pattern, NOW, 0) {
            Err(QueryError::Regex(_)) => {}
            Err(e) => panic!("{e}"),
            Ok(q) => {
                let found = store.search_report(&q, 10).unwrap();
                assert!(found.rows.is_empty());
            }
        }
        let took = started.elapsed();
        assert!(took.as_millis() < 1500, "{pattern} took {took:?}");
    }
}

#[test]
fn a_spent_budget_returns_what_was_found_and_says_so() {
    let mut store = store_with(&["abc 1", "abc 2", "abc 3"]);
    let q = Query::parse("/abc/", NOW, 0).unwrap();
    let all = store.search_report(&q, 10).unwrap();
    assert_eq!(all.rows.len(), 3);
    assert!(!all.cut_short);

    store.set_search_budget(std::time::Duration::ZERO);
    let cut = store.search_report(&q, 10).unwrap();
    assert!(cut.cut_short);
    assert!(cut.rows.len() < 3);
    // Indexed searches never scan, so they are never cut.
    let plain = Query::parse("abc", NOW, 0).unwrap();
    assert!(!store.search_report(&plain, 10).unwrap().cut_short);
}

#[test]
fn scans_walk_the_seq_index_without_a_sorter() {
    let store = store_with(&["a"]);
    for input in ["/a/", "a*b", "ab", "kind:text since:1d app:x /a/"] {
        let q = Query::parse(input, NOW, 0).unwrap();
        let plan = store.explain_scan(&q).unwrap().join("\n");
        assert!(!plan.contains("TEMP B-TREE"), "{input}\n{plan}");
        assert!(plan.contains("clips_seq"), "{input}\n{plan}");
    }
}

#[test]
#[ignore]
fn hostile_timing() {
    let store = hostile_store(40);
    for pattern in [
        "/(a|aa|aaa|aaaa){1,40}b/",
        "/(a|aa|aaa|aaaa){1,200}b/",
        "/(\\w+\\s*)+$b/",
        "/\\w+\\d+b/",
    ] {
        let Ok(q) = Query::parse(pattern, NOW, 0) else {
            println!("{pattern}: refused at parse");
            continue;
        };
        let t = std::time::Instant::now();
        let found = store.search_report(&q, 10).unwrap();
        println!("{pattern}: {:?} cut_short={}", t.elapsed(), found.cut_short);
    }
}

fn clip_from(text: &str, window: &str, page: &str) -> Capture {
    Capture {
        origin: Origin {
            window_title: Some(window.into()),
            page_address: Some(page.into()),
        },
        ..clip(text, Some("Проводник.exe"), NOW)
    }
}

#[test]
fn is_kept_filters() {
    let mut store = store_with(&["one", "two", "three", "is:odd"]);
    let ids: Vec<_> = store.recent(10, None).unwrap();
    let id = |name: &str| ids.iter().find(|r| r.preview == name).unwrap().id;
    store.set_keep(id("one"), true).unwrap();
    store.set_pin(&[id("three")], Some(Pin::Bottom)).unwrap();
    assert_eq!(find(&store, "is:kept"), ["three", "one"]);
    assert_eq!(find(&store, "IS:Kept thr"), ["three"]);
    assert_eq!(find(&store, "is:kept /o/"), ["one"]);
    // Anything else after "is:" is ordinary text.
    assert_eq!(find(&store, "is:odd"), ["is:odd"]);
    assert!(find(&store, "is:pinned").is_empty());
}

#[test]
fn window_filter_ignores_case_in_cyrillic() {
    let mut store = Store::in_memory().unwrap();
    store
        .add(&clip_from(
            "one",
            "Входящие — Почта",
            "https://a.example/Путь",
        ))
        .unwrap();
    store
        .add(&clip_from("two", "ΟΔΥΣΣΕΑΣ 100%", "https://b.example/x_y"))
        .unwrap();
    store
        .add(&clip_from("three", "DİYARBAKIR", "https://c.example/xzy"))
        .unwrap();
    for (query, expected) in [
        ("window:ПОЧТА", "one"),
        ("window:\"входящие — п\"", "one"),
        ("window:οδυσσεας", "two"),
        ("window:Οδυσσεασ", "two"),
        ("window:100%", "two"),
        ("window:diyarbakır", "three"),
        ("window:diyarbakir", "three"),
        ("page:ПУТЬ", "one"),
        ("page:B.EXAMPLE", "two"),
        ("page:x_y", "two"),
        ("window:почта page:a.ex o", "one"),
    ] {
        assert_eq!(find(&store, query), [expected], "{query}");
    }
    assert_eq!(find(&store, "app:ПРОВОД").len(), 3);
    for query in ["window:0_", "page:почта", "window:%%"] {
        assert!(find(&store, query).is_empty(), "{query}");
    }
    store.add(&clip("no origin", None, NOW)).unwrap();
    assert!(find(&store, "window:o page:o app:o").is_empty());
}

#[test]
fn since_accepts_a_time() {
    let q = Query::parse("since:2026-12-25T14:30 until:2026-12-25T15:00", NOW, 420).unwrap();
    let midnight = 1_798_131_600_000;
    let hour = 3_600_000;
    assert_eq!(q.after, Some(midnight + 14 * hour + hour / 2));
    assert_eq!(q.before, Some(midnight + 15 * hour));
    let q = Query::parse("since:2026-12-25t00:00", NOW, 420).unwrap();
    assert_eq!(q.after, Some(midnight));
    for bad in [
        "since:2026-12-25T24:00",
        "since:2026-12-25T14:60",
        "since:2026-12-25T14",
        "since:2026-12-25T",
        "since:2026-12-25T-1:00",
        "since:2026-13-25T14:30",
        "since:T14:30",
        "until:2026-12-25T1:2:3",
    ] {
        assert!(
            matches!(Query::parse(bad, NOW, 0), Err(QueryError::Filter { .. })),
            "{bad}"
        );
    }
}

#[test]
fn letters_match_in_every_case() {
    let store = store_with(&["Входящие", "ΟΔΥΣΣΕΑΣ", "İstanbul", "ISPARTA", "ılık çay"]);
    for (word, queries) in [
        ("Входящие", ["ВХОДЯЩИЕ", "вх", "вход*ИЕ", "/ВХОД/"]),
        ("ΟΔΥΣΣΕΑΣ", ["οδυσσεας", "ας", "οδ*ας", "/εας/"]),
        ("İstanbul", ["istanbul", "ıSTANBUL", "ist*UL", "İSTANBUL"]),
        ("ISPARTA", ["ısparta", "isparta", "İSP*ta", "ıSPA"]),
        ("ılık çay", ["ILIK", "ilik", "İL", "ıl*ÇAY"]),
    ] {
        for query in queries {
            assert_eq!(find(&store, query), [word], "{query}");
        }
    }
}

#[test]
fn an_empty_filter_does_not_panic() {
    let mut store = store_with(&["one"]);
    store.add(&clip("two", Some("app"), NOW)).unwrap();
    let mut q = Query::parse("", NOW, 0).unwrap();
    q.app = Some(String::new());
    assert_eq!(store.search(&q, 10).unwrap().len(), 1);
}

#[test]
fn filters_inside_a_pattern_belong_to_it() {
    let store = store_with(&["/x in:y z", "see in:y/ app:q", "other"]);
    assert_eq!(find(&store, "/x in:y/"), ["/x in:y z"]);
    assert_eq!(find(&store, "  /in:y. app:q/ "), ["see in:y/ app:q"]);
    let q = Query::parse("/x in:y window:z/", NOW, 0).unwrap();
    assert_eq!((q.group, q.window), (None, None));
    // Outside the slashes they are filters as before.
    assert_eq!(find(&store, "/x/ kind:text"), ["/x in:y z"]);
    assert!(find(&store, "kind:image /x/").is_empty());
}

#[test]
fn a_filter_alone_keeps_to_the_time_budget() {
    let mut store = Store::in_memory().unwrap();
    for i in 0..2000 {
        store
            .add(&clip_from(&format!("clip {i}"), "a", "b"))
            .unwrap();
    }
    let filters = ["app:none", "window:none", "page:none", "window:none /x/"];
    store.set_search_budget(std::time::Duration::from_secs(60));
    for input in filters {
        let q = Query::parse(input, NOW, 0).unwrap();
        let found = store.search_report(&q, 10).unwrap();
        assert!(found.rows.is_empty() && !found.cut_short, "{input}");
    }
    assert_eq!(find(&store, "window:A page:B").len(), 100);

    store.set_search_budget(std::time::Duration::ZERO);
    for input in filters {
        let q = Query::parse(input, NOW, 0).unwrap();
        assert!(store.search_report(&q, 10).unwrap().cut_short, "{input}");
    }
    // The limit is only for that search. What follows has all the time it needs.
    assert_eq!(store.recent(2000, None).unwrap().len(), 2000);
    assert_eq!(find(&store, "clip 1999").len(), 1);
}

#[test]
fn kept_clips_are_found_through_their_own_index() {
    let store = store_with(&["a"]);
    let q = Query::parse("is:kept", NOW, 0).unwrap();
    let plan = store.explain_scan(&q).unwrap().join("\n");
    assert!(plan.contains("clips_kept"), "{plan}");
    assert!(!plan.contains("TEMP B-TREE"), "{plan}");
}

#[test]
fn debug_output_hides_where_a_clip_came_from() {
    let mut store = Store::in_memory().unwrap();
    let copied = clip_from("one", "Inbox", "https://a.example/");
    let Added::New(id) = store.add(&copied).unwrap() else {
        panic!("not new")
    };
    let details = store.details(id).unwrap().unwrap();
    assert_eq!(details.origin, copied.origin);
    for shown in [format!("{details:?}"), format!("{copied:?}")] {
        assert!(shown.contains("Origin"), "{shown}");
        assert!(!shown.contains("Inbox"), "{shown}");
        assert!(!shown.contains("a.example"), "{shown}");
    }
}
