use std::ops::Range;

use regex::{Regex, RegexBuilder};
use unicode_segmentation::GraphemeCursor;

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
}
