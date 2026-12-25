use std::time::{Duration, Instant};

use similar::{Algorithm, ChangeTag, capture_diff_slices_deadline};
use unicode_segmentation::UnicodeSegmentation;

const DEADLINE: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Same,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub change: Change,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub chars: usize,
    pub words: usize,
    pub lines: usize,
    pub bytes: usize,
}

/// Line diff. Line endings are ignored, so CRLF and LF texts compare equal.
/// After about a second the search stops and the rest is reported as a
/// coarser, still valid diff.
pub fn compare(old: &str, new: &str) -> Vec<Line> {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let deadline = Instant::now().checked_add(DEADLINE);
    let ops = capture_diff_slices_deadline(Algorithm::Myers, &old, &new, deadline);
    let mut out = Vec::with_capacity(old.len().max(new.len()));
    for op in ops {
        for change in op.iter_changes(&old, &new) {
            let kind = match change.tag() {
                ChangeTag::Equal => Change::Same,
                ChangeTag::Insert => Change::Added,
                ChangeTag::Delete => Change::Removed,
            };
            out.push(Line {
                change: kind,
                text: change.value().to_string(),
            });
        }
    }
    out
}

pub fn counts(text: &str) -> Counts {
    Counts {
        chars: text.graphemes(true).count(),
        words: text.unicode_words().count(),
        lines: text.lines().count(),
        bytes: text.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(changes: &[Line], which: Change) -> Vec<&str> {
        changes
            .iter()
            .filter(|l| l.change == which)
            .map(|l| l.text.as_str())
            .collect()
    }

    // A diff is only a diff if both texts can be read back from it.
    fn assert_rebuilds(out: &[Line], old: &str, new: &str) {
        let without = |other: Change| {
            let kept = out.iter().filter(|line| line.change != other);
            kept.map(|line| line.text.as_str()).collect::<Vec<_>>()
        };
        assert_eq!(without(Change::Added), old.lines().collect::<Vec<_>>());
        assert_eq!(without(Change::Removed), new.lines().collect::<Vec<_>>());
    }

    #[test]
    fn a_mixed_edit_gives_both_texts_back() {
        let (old, new) = ("a\nb\nc\nd\ne", "b\nx\nc\ne\na");
        assert_rebuilds(&compare(old, new), old, new);
    }

    #[test]
    fn equal_texts_have_no_changes() {
        let out = compare("a\nb\nc", "a\nb\nc");
        assert_eq!(out.len(), 3);
        assert!(out.iter().all(|l| l.change == Change::Same));
    }

    #[test]
    fn one_changed_line() {
        let out = compare("a\nb\nc\n", "a\nx\nc\n");
        assert_eq!(lines(&out, Change::Removed), ["b"]);
        assert_eq!(lines(&out, Change::Added), ["x"]);
        assert_eq!(lines(&out, Change::Same), ["a", "c"]);
    }

    #[test]
    fn crlf_and_lf_compare_equal() {
        let out = compare("a\r\nb\r\n", "a\nb\n");
        assert!(out.iter().all(|l| l.change == Change::Same));
    }

    #[test]
    fn large_inputs_finish_quickly() {
        let old: String = (0..20_000).map(|i| format!("old line {i}\n")).collect();
        let new: String = (0..20_000)
            .map(|i| format!("new line {}\n", i * 7))
            .collect();
        let start = Instant::now();
        let out = compare(&old, &new);
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(lines(&out, Change::Removed).len(), 20_000);
        assert_eq!(lines(&out, Change::Added).len(), 20_000);
        assert_rebuilds(&out, &old, &new);
    }

    #[test]
    fn counts_unicode() {
        // e + combining acute is one character; the family emoji is one cluster
        let c = counts("cafe\u{301} \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\nhello world\n");
        assert_eq!(c.chars, 4 + 1 + 1 + 1 + 11 + 1);
        assert_eq!(c.words, 3);
        assert_eq!(c.lines, 2);
        assert_eq!(
            c.bytes,
            "cafe\u{301} \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\nhello world\n".len()
        );
    }

    #[test]
    fn counts_empty_text() {
        let c = counts("");
        assert_eq!((c.chars, c.words, c.lines, c.bytes), (0, 0, 0, 0));
    }
}
