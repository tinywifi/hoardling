use hoardling_core::{Added, Capture, Expiry, Format, Kind, Match, Query, QueryError, Store};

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
    let q = Query::parse(input, NOW).unwrap();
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
    let q = Query::parse("item", NOW).unwrap();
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
        Query::parse("/(/", NOW),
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
    let q = Query::parse("kind:image app:x since:2d until:2026-12-01 hi", NOW).unwrap();
    assert_eq!(q.kind, Some(Kind::Image));
    assert_eq!(q.app.as_deref(), Some("x"));
    assert_eq!(q.after, Some(NOW - 2 * DAY));
    assert_eq!(q.before, Some(1_796_169_600_000));
    assert!(matches!(q.matching, Match::Plain(ref s) if s == "hi"));
    assert!(matches!(
        Query::parse("kind:nope", NOW),
        Err(QueryError::Filter { .. })
    ));
    assert!(matches!(
        Query::parse("since:2026-02-30", NOW),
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
        let q = Query::parse(input, NOW).unwrap();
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
