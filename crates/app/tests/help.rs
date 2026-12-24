use hoardling::help::{ALL, Cost, entry};
use std::collections::HashSet;

#[test]
fn ids_are_unique_and_kebab_case() {
    let mut seen = HashSet::new();
    for e in ALL {
        let words = || e.id.split('-');
        let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
        assert!(words().all(|w| !w.is_empty()), "{}", e.id);
        assert!(words().all(|w| w.chars().all(plain)), "{}", e.id);
        assert!(seen.insert(e.id), "{} is there twice", e.id);
    }
    assert!(seen.contains("paste-plain"));
}

#[test]
fn descriptions_are_one_or_two_sentences() {
    assert!(!ALL.is_empty());
    for e in ALL {
        assert!(!e.label.is_empty() && !e.label.ends_with('.'), "{}", e.id);
        assert!(e.text.ends_with('.'), "{}", e.id);
        let sentences = e.text.matches(". ").count() + 1;
        assert!(sentences <= 2, "{} has {sentences} sentences", e.id);
        assert_eq!(e.text.trim(), e.text, "{}", e.id);
        assert!(!e.text.contains(['`', '\n']), "{} has markup", e.id);
    }
}

#[test]
fn entries_are_found_by_id() {
    assert_eq!(entry("paste").map(|e| e.label), Some("Paste"));
    assert_eq!(entry("Paste"), None);
    assert_eq!(entry(""), None);
}

#[test]
fn unmeasured_cost_is_said_plainly() {
    for id in ["sync", "scripts", "ocr", "max-clips"] {
        assert_eq!(entry(id).map(|e| e.cost), Some(Cost::NotMeasured), "{id}");
    }
    assert_eq!(entry("paste").map(|e| e.cost), Some(Cost::None));
}
