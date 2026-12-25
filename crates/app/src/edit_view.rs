use std::ops::Range;

use hoardling_core::compare::{Change, Line, compare};
use regex::{Regex, RegexBuilder};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// The most places one search looks at, so that a key press reads the text once and
/// stores a bounded number of matches.
const MATCH_LIMIT: usize = 1_000_000;
/// The longest text that Replace all may produce.
const MAX_RESULT: usize = 64 * 1024 * 1024;

#[derive(Debug, Default)]
pub struct Find {
    hits: Vec<Range<usize>>,
    more: bool,
}

pub fn find(text: &str, needle: &str, match_case: bool) -> Find {
    find_at_most(text, needle, match_case, MATCH_LIMIT)
}

fn find_at_most(text: &str, needle: &str, match_case: bool, limit: usize) -> Find {
    let Some(pattern) = pattern(needle, match_case) else {
        return Find::default();
    };
    // Fused, so that asking for more after the last place does not read the text again.
    let mut places = places(text, &pattern).fuse();
    let hits = places.by_ref().take(limit).flatten().collect();
    Find {
        hits,
        more: places.next().is_some(),
    }
}

/// `None` for an empty search, and for one too long to be searched for.
fn pattern(needle: &str, match_case: bool) -> Option<Regex> {
    if needle.is_empty() {
        return None;
    }
    RegexBuilder::new(&regex::escape(needle))
        .case_insensitive(!match_case)
        .build()
        .ok()
}

/// Every place where the search text stands, from left to right without overlap. A
/// place that would split a character is `None`, so that it can be counted too.
fn places<'a>(
    text: &'a str,
    pattern: &'a Regex,
) -> impl Iterator<Item = Option<Range<usize>>> + 'a {
    let mut at = 0;
    std::iter::from_fn(move || {
        let found = pattern.find_at(text, at)?;
        if whole(text, found.start()) && whole(text, found.end()) {
            at = found.end();
            Some(Some(found.range()))
        } else {
            at = found.start() + text[found.start()..].chars().next()?.len_utf8();
            Some(None)
        }
    })
}

/// Whether `at` lies between two characters as a person sees them.
fn whole(text: &str, at: usize) -> bool {
    let bytes = text.as_bytes();
    // Between two ASCII bytes there is always a break, but for CR LF, which may be split.
    if at == 0 || at == text.len() || (bytes[at - 1].is_ascii() && bytes[at].is_ascii()) {
        return true;
    }
    // shortcut: only 256 bytes on each side are looked at, so that one check never reads
    // the whole text. A run of more than 30 flag emoji can be judged wrong.
    let start = text.floor_char_boundary(at.saturating_sub(256));
    let end = text.ceil_char_boundary(at.saturating_add(256).min(text.len()));
    GraphemeCursor::new(at - start, end - start, true)
        .is_boundary(&text[start..end], 0)
        .unwrap_or(false)
}

/// 1234567 as "1,234,567".
fn grouped(number: usize) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn counted(number: usize, one: &str, more: &str) -> String {
    let noun = if number == 1 { one } else { more };
    format!("{} {noun}", grouped(number))
}

impl Find {
    pub fn len(&self) -> usize {
        self.hits.len()
    }
    pub fn is_empty(&self) -> bool {
        self.hits.is_empty()
    }
    pub fn get(&self, index: usize) -> Option<Range<usize>> {
        self.hits.get(index).cloned()
    }
    pub fn next(&self, from: usize) -> Option<usize> {
        let index = self.hits.partition_point(|hit| hit.start < from);
        (!self.is_empty()).then(|| index % self.len())
    }
    pub fn previous(&self, before: usize) -> Option<usize> {
        let index = self.hits.partition_point(|hit| hit.end <= before);
        (!self.is_empty()).then(|| (index + self.len() - 1) % self.len())
    }
    pub fn index_of(&self, selection: Range<usize>) -> Option<usize> {
        let index = self
            .hits
            .binary_search_by_key(&selection.start, |hit| hit.start)
            .ok()?;
        (self.hits[index] == selection).then_some(index)
    }
    pub fn status(&self, current: Option<usize>) -> String {
        let count = grouped(self.len());
        match (current, self.more) {
            _ if self.is_empty() && self.more => {
                "Too many places to search. Type more of what you look for.".into()
            }
            _ if self.is_empty() => "Not found".into(),
            (Some(i), false) => format!("{} of {count}", grouped(i + 1)),
            (Some(i), true) => format!("{} of more than {count}", grouped(i + 1)),
            (None, false) => format!("{count} found"),
            (None, true) => format!("More than {count} found"),
        }
    }
}

pub fn replace_one(
    text: &str,
    selection: Range<usize>,
    needle: &str,
    match_case: bool,
    replacement: &str,
) -> Option<(String, usize)> {
    let pattern = pattern(needle, match_case)?;
    text.get(selection.clone())?;
    let found = pattern.find_at(text, selection.start)?.range();
    if found != selection || !whole(text, found.start) || !whole(text, found.end) {
        return None;
    }
    let mut out = text.to_string();
    out.replace_range(found, replacement);
    Some((out, selection.start + replacement.len()))
}

#[derive(Debug, PartialEq, Eq)]
pub struct ResultTooLong;

impl ResultTooLong {
    pub const SENTENCE: &str = "The result would be longer than 64 MB. Nothing was replaced.";
}

pub fn replace_all(
    text: &str,
    needle: &str,
    match_case: bool,
    replacement: &str,
) -> Result<(String, usize), ResultTooLong> {
    let Some(pattern) = pattern(needle, match_case) else {
        return Ok((text.to_string(), 0));
    };
    let (mut out, mut copied, mut count) = (String::new(), 0, 0);
    for found in places(text, &pattern).flatten() {
        let kept = &text[copied..found.start];
        if out.len() + kept.len() + replacement.len() > MAX_RESULT {
            return Err(ResultTooLong);
        }
        out.push_str(kept);
        out.push_str(replacement);
        copied = found.end;
        count += 1;
    }
    let rest = &text[copied..];
    if count > 0 && out.len() + rest.len() > MAX_RESULT {
        return Err(ResultTooLong);
    }
    out.push_str(rest);
    Ok((out, count))
}

pub fn replaced_sentence(count: usize) -> String {
    match count {
        0 => "Nothing to replace.".into(),
        _ => format!("{} replaced.", counted(count, "match", "matches")),
    }
}

/// A line longer than this many characters is cut.
const LINE_CHARS: usize = 500;
/// And never after more than this many bytes, since one character can be long.
const LINE_BYTES: usize = 2_000;
/// Unchanged lines shown before and after a change.
const CONTEXT: usize = 3;

#[derive(Debug, PartialEq, Eq)]
pub enum Row<'a> {
    Line {
        change: Change,
        left: Option<usize>,
        right: Option<usize>,
        text: &'a str,
        cut: bool,
    },
    Folded(usize),
}

pub struct Rows {
    lines: Vec<Line>,
    items: Vec<Item>,
}

#[derive(Clone, Copy)]
enum Item {
    Line {
        index: usize,
        left: Option<usize>,
        right: Option<usize>,
    },
    Folded(usize),
}

pub enum Comparison {
    Sentence(&'static str),
    Rows(Rows),
}

pub fn comparison(old: Option<&str>, new: Option<&str>) -> Comparison {
    let (Some(old), Some(new)) = (old, new) else {
        return Comparison::Sentence(
            "Only text can be compared, and one of the two clips has none.",
        );
    };
    if old == new {
        return Comparison::Sentence("Both texts are the same.");
    }
    let lines = compare(old, new);
    if lines.iter().all(|line| line.change == Change::Same) {
        return Comparison::Sentence("The lines are the same. Only the line endings differ.");
    }
    let items = items(&lines);
    Comparison::Rows(Rows { lines, items })
}

fn items(lines: &[Line]) -> Vec<Item> {
    let mut items = Vec::new();
    let (mut left, mut right, mut index) = (0, 0, 0);
    for run in lines.chunk_by(|a, b| (a.change == Change::Same) == (b.change == Change::Same)) {
        let same = run[0].change == Change::Same;
        let head = if index == 0 { 0 } else { CONTEXT };
        let tail = if index + run.len() == lines.len() {
            0
        } else {
            CONTEXT
        };
        // A fold takes a row itself, so hiding one line would gain nothing.
        let hidden = match run.len().saturating_sub(head + tail) {
            hidden if same && hidden > 1 => head..head + hidden,
            _ => 0..0,
        };
        for (i, line) in run.iter().enumerate() {
            left += usize::from(line.change != Change::Added);
            right += usize::from(line.change != Change::Removed);
            if !hidden.contains(&i) {
                items.push(Item::Line {
                    index: index + i,
                    left: (line.change != Change::Added).then_some(left),
                    right: (line.change != Change::Removed).then_some(right),
                });
            } else if i == hidden.start {
                items.push(Item::Folded(hidden.len()));
            }
        }
        index += run.len();
    }
    items
}

/// The start of a long line, ending between two characters.
fn cut(line: &str) -> (&str, bool) {
    let start = &line[..line.floor_char_boundary(LINE_BYTES + 4)];
    let end = start
        .grapheme_indices(true)
        .map(|(at, grapheme)| at + grapheme.len())
        .take(LINE_CHARS)
        .take_while(|&end| end <= LINE_BYTES)
        .last()
        .unwrap_or(0);
    (&line[..end], end < line.len())
}

impl Rows {
    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn row(&self, index: usize) -> Option<Row<'_>> {
        Some(match *self.items.get(index)? {
            Item::Folded(count) => Row::Folded(count),
            Item::Line { index, left, right } => {
                let line = &self.lines[index];
                let (text, cut) = cut(&line.text);
                Row::Line {
                    change: line.change,
                    left,
                    right,
                    text,
                    cut,
                }
            }
        })
    }
}

pub fn folded_sentence(count: usize) -> String {
    format!("{} lines are the same", grouped(count))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found<'a>(text: &'a str, needle: &str, match_case: bool) -> Vec<&'a str> {
        let find = find(text, needle, match_case);
        (0..find.len())
            .map(|i| &text[find.get(i).unwrap()])
            .collect()
    }

    #[test]
    fn matches_are_counted_and_named_by_their_place() {
        let find = find("one two one two one", "one", true);
        assert_eq!(find.status(Some(1)), "2 of 3");
        assert_eq!(find.status(None), "3 found");
        assert_eq!(self::find("abc", "x", true).status(None), "Not found");
    }

    #[test]
    fn next_and_previous_start_at_the_cursor_and_wrap_around() {
        let find = find("ab ab ab", "ab", true);
        assert_eq!(find.next(0), Some(0));
        assert_eq!(find.next(2), Some(1));
        assert_eq!(find.next(7), Some(0));
        assert_eq!(find.previous(8), Some(2));
        assert_eq!(find.previous(5), Some(1));
        assert_eq!(find.previous(1), Some(2));
        assert_eq!(find.index_of(3..5), Some(1));
        assert_eq!(find.index_of(3..4), None);
        assert_eq!(self::find("ab", "x", true).next(0), None);
    }

    #[test]
    fn upper_and_lower_case_count_only_when_asked() {
        assert_eq!(found("Ärger ärger", "ärger", true), ["ärger"]);
        assert_eq!(found("Ärger ärger", "ärger", false), ["Ärger", "ärger"]);
    }

    #[test]
    fn the_search_text_is_no_pattern() {
        assert_eq!(found("a.c abc", "a.c", false), ["a.c"]);
    }

    #[test]
    fn an_empty_search_finds_nothing() {
        assert!(find("abc", "", true).is_empty());
        assert_eq!(replace_all("abc", "", true, "x"), Ok(("abc".into(), 0)));
    }

    #[test]
    fn a_letter_is_never_taken_from_its_accent() {
        assert_eq!(found("cafe\u{301} e", "e", true), ["e"]);
        assert_eq!(find("cafe\u{301} e", "e", true).get(0), Some(7..8));
        assert!(find("cafe\u{301}", "\u{301}", true).is_empty());
        assert!(find("\u{1F468}\u{200D}\u{1F469}", "\u{1F469}", true).is_empty());
        // A rejected place must not hide a good one that overlaps it.
        assert_eq!(find("x\u{301}xx", "xx", true).get(0), Some(3..5));
        assert_eq!(found("a\r\nb", "\n", true), ["\n"]);
    }

    #[test]
    fn a_very_common_search_stops_counting_and_says_so() {
        let find = find_at_most("aaaaa", "a", true, 3);
        assert_eq!(find.len(), 3);
        assert_eq!(find.status(Some(0)), "1 of more than 3");
        assert_eq!(find.status(None), "More than 3 found");
        // Places that split a character count against the limit as well.
        let find = find_at_most("e\u{301}e\u{301}e", "e", true, 2);
        assert_eq!(
            find.status(None),
            "Too many places to search. Type more of what you look for."
        );
    }

    #[test]
    fn replace_changes_only_the_selected_match() {
        let done = replace_one("ab ab", 3..5, "ab", true, "abab");
        assert_eq!(done, Some(("ab abab".into(), 7)));
        assert_eq!(replace_one("ab ab", 1..3, "ab", true, "x"), None);
        assert_eq!(replace_one("ab", 0..9, "ab", true, "x"), None);
    }

    #[test]
    fn replace_all_says_how_many_and_does_not_search_its_own_work() {
        let done = replace_all("a-a-a", "a", true, "aa");
        assert_eq!(done, Ok(("aa-aa-aa".into(), 3)));
        assert_eq!(replaced_sentence(3), "3 matches replaced.");
        assert_eq!(replaced_sentence(1), "1 match replaced.");
        assert_eq!(replaced_sentence(0), "Nothing to replace.");
    }

    #[test]
    fn replace_all_refuses_a_result_that_is_too_long() {
        let long = "x".repeat(MAX_RESULT / 2 + 1);
        assert_eq!(replace_all("aa", "a", true, &long), Err(ResultTooLong));
    }

    fn rows(old: &str, new: &str) -> Rows {
        match comparison(Some(old), Some(new)) {
            Comparison::Rows(rows) => rows,
            Comparison::Sentence(s) => panic!("{s}"),
        }
    }

    fn drawn(rows: &Rows) -> Vec<String> {
        (0..rows.len())
            .map(|i| match rows.row(i).unwrap() {
                Row::Folded(n) => folded_sentence(n),
                Row::Line {
                    change,
                    left,
                    right,
                    text,
                    ..
                } => {
                    let sign = match change {
                        Change::Same => ' ',
                        Change::Added => '+',
                        Change::Removed => '-',
                    };
                    let n = |n: Option<usize>| n.map_or(".".into(), |n| n.to_string());
                    format!("{sign}{} {} {text}", n(left), n(right))
                }
            })
            .collect()
    }

    #[test]
    fn changed_lines_show_both_numbers_and_long_same_parts_fold() {
        let old: String = (1..=20).map(|i| format!("l{i}\n")).collect();
        let new = old.replace("l10\n", "new\n");
        assert_eq!(
            drawn(&rows(&old, &new)),
            [
                "6 lines are the same",
                " 7 7 l7",
                " 8 8 l8",
                " 9 9 l9",
                "-10 . l10",
                "+. 10 new",
                " 11 11 l11",
                " 12 12 l12",
                " 13 13 l13",
                "7 lines are the same",
            ]
        );
    }

    #[test]
    fn a_single_hidden_line_is_shown_instead_of_folded() {
        assert_eq!(drawn(&rows("a\nb\nc\nd\nx", "a\nb\nc\nd\ny"))[0], " 1 1 a");
    }

    #[test]
    fn long_lines_are_cut_between_characters_and_marked() {
        for long in [
            "e\u{301}".repeat(600),
            format!("a{}", "\u{301}".repeat(5000)),
        ] {
            let rows = rows(&long, "short");
            let Some(Row::Line { text, cut, .. }) = rows.row(0) else {
                panic!("no row");
            };
            assert!(cut);
            assert!(text.len() <= LINE_BYTES && long.starts_with(text));
            assert!(text.graphemes(true).count() <= LINE_CHARS);
        }
        let rows = rows(&"é".repeat(600), "é");
        let Some(Row::Line { text, cut, .. }) = rows.row(0) else {
            panic!("no row");
        };
        assert_eq!((text.chars().count(), cut), (LINE_CHARS, true));
    }

    #[test]
    fn a_sentence_stands_for_equal_texts_and_for_what_is_no_text() {
        let said = |old, new| match comparison(old, new) {
            Comparison::Sentence(s) => s,
            Comparison::Rows(_) => "rows",
        };
        assert_eq!(said(Some("a"), Some("a")), "Both texts are the same.");
        assert_eq!(
            said(Some("a\r\n"), Some("a")),
            "The lines are the same. Only the line endings differ."
        );
        assert_eq!(
            said(None, Some("a")),
            "Only text can be compared, and one of the two clips has none."
        );
    }
}
