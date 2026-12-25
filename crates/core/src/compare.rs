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
/// coarser, still valid diff, and the flag is true.
pub fn compare(old: &str, new: &str) -> (Vec<Line>, bool) {
    compare_within(old, new, DEADLINE)
}

fn compare_within(old: &str, new: &str, limit: Duration) -> (Vec<Line>, bool) {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let deadline = Instant::now().checked_add(limit);
    let ops = capture_diff_slices_deadline(Algorithm::Myers, &old, &new, deadline);
    // The diff does not say whether it gave up, only the clock does.
    let coarse = deadline.is_some_and(|end| Instant::now() >= end);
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
    (out, coarse)
}

pub fn counts(text: &str) -> Counts {
    Counts {
        chars: text.graphemes(true).count(),
        words: text.unicode_words().count(),
        lines: line_count(text),
        bytes: text.len(),
    }
}

/// A lone "\r" ends a line as well, as it does on the screen.
fn line_count(text: &str) -> usize {
    let bytes = text.as_bytes();
    let ends_here = |at: usize| match bytes[at] {
        b'\n' => true,
        b'\r' => bytes.get(at + 1) != Some(&b'\n'),
        _ => false,
    };
    let ends = (0..bytes.len()).filter(|&at| ends_here(at)).count();
    ends + usize::from(!text.is_empty() && !ends_here(bytes.len() - 1))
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
        assert_rebuilds(&compare(old, new).0, old, new);
    }

    #[test]
    fn equal_texts_have_no_changes() {
        let out = compare("a\nb\nc", "a\nb\nc").0;
        assert_eq!(out.len(), 3);
        assert!(out.iter().all(|l| l.change == Change::Same));
    }

    #[test]
    fn one_changed_line() {
        let out = compare("a\nb\nc\n", "a\nx\nc\n").0;
        assert_eq!(lines(&out, Change::Removed), ["b"]);
        assert_eq!(lines(&out, Change::Added), ["x"]);
        assert_eq!(lines(&out, Change::Same), ["a", "c"]);
    }

    #[test]
    fn crlf_and_lf_compare_equal() {
        let out = compare("a\r\nb\r\n", "a\nb\n").0;
        assert!(out.iter().all(|l| l.change == Change::Same));
    }

    #[test]
    fn large_inputs_finish_quickly() {
        let old: String = (0..20_000).map(|i| format!("old line {i}\n")).collect();
        let new: String = (0..20_000)
            .map(|i| format!("new line {}\n", i * 7))
            .collect();
        let start = Instant::now();
        let (out, _) = compare(&old, &new);
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(lines(&out, Change::Removed).len(), 20_000);
        assert_eq!(lines(&out, Change::Added).len(), 20_000);
        assert_rebuilds(&out, &old, &new);
    }

    #[test]
    fn a_search_that_ran_out_of_time_says_so() {
        assert!(!compare("a", "b").1);
        let (out, coarse) = compare_within("a\nb", "a\nc", Duration::ZERO);
        assert!(coarse);
        assert_eq!(lines(&out, Change::Added).last(), Some(&"c"));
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
    fn every_kind_of_line_end_is_counted() {
        for (text, lines) in [
            ("one", 1),
            ("one\n", 1),
            ("one\r\ntwo", 2),
            ("one\rtwo\r\nthree", 3),
            ("one\r", 1),
            ("one\r\r\ntwo", 3),
            ("\n\n", 2),
        ] {
            assert_eq!(counts(text).lines, lines, "{text:?}");
        }
    }

    #[test]
    fn counts_empty_text() {
        let c = counts("");
        assert_eq!((c.chars, c.words, c.lines, c.bytes), (0, 0, 0, 0));
    }
}
