mod case;
mod json;
mod lines;
mod split;
mod stamp;

use std::fmt;

use case::{camel_line, invert_case, join_words, sentence_case, slug_line, title_case, to_ascii};
use json::reformat_json;
use lines::{
    collapse_spaces, join_lines, join_non_empty, join_wrapped, per_line, sort_lines, unique_lines,
};
pub use split::{SplitError, split_lines, split_pattern};
pub use stamp::{guid, timestamp};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Transform {
    Upper,
    Lower,
    Title,
    Sentence,
    Camel,
    Snake,
    Kebab,
    Invert,
    Trim,
    TrimLines,
    CollapseSpaces,
    JoinLines,
    JoinWrapped,
    OneBreakBetween,
    TwoBreaksBetween,
    Slug,
    Ascii,
    ForwardSlashes,
    BackSlashes,
    PrettyJson,
    MinifyJson,
    SortLines,
    UniqueLines,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransformError {
    InvalidJson { line: usize, column: usize },
}

impl fmt::Display for TransformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidJson { line, column } => {
                write!(f, "not valid JSON (line {line}, column {column})")
            }
        }
    }
}

impl std::error::Error for TransformError {}

impl Transform {
    pub const ALL: &[Transform] = &[
        Transform::Upper,
        Transform::Lower,
        Transform::Title,
        Transform::Sentence,
        Transform::Camel,
        Transform::Snake,
        Transform::Kebab,
        Transform::Invert,
        Transform::Trim,
        Transform::TrimLines,
        Transform::CollapseSpaces,
        Transform::JoinLines,
        Transform::JoinWrapped,
        Transform::OneBreakBetween,
        Transform::TwoBreaksBetween,
        Transform::Slug,
        Transform::Ascii,
        Transform::ForwardSlashes,
        Transform::BackSlashes,
        Transform::PrettyJson,
        Transform::MinifyJson,
        Transform::SortLines,
        Transform::UniqueLines,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Transform::Upper => "upper",
            Transform::Lower => "lower",
            Transform::Title => "title",
            Transform::Sentence => "sentence",
            Transform::Camel => "camel",
            Transform::Snake => "snake",
            Transform::Kebab => "kebab",
            Transform::Invert => "invert",
            Transform::Trim => "trim",
            Transform::TrimLines => "trim-lines",
            Transform::CollapseSpaces => "collapse-spaces",
            Transform::JoinLines => "join-lines",
            Transform::JoinWrapped => "join-wrapped",
            Transform::OneBreakBetween => "one-break",
            Transform::TwoBreaksBetween => "two-breaks",
            Transform::Slug => "slug",
            Transform::Ascii => "ascii",
            Transform::ForwardSlashes => "forward-slashes",
            Transform::BackSlashes => "back-slashes",
            Transform::PrettyJson => "pretty-json",
            Transform::MinifyJson => "minify-json",
            Transform::SortLines => "sort-lines",
            Transform::UniqueLines => "unique-lines",
        }
    }

    pub fn apply(self, input: &str) -> Result<String, TransformError> {
        Ok(match self {
            Transform::Upper => input.to_uppercase(),
            Transform::Lower => input.to_lowercase(),
            Transform::Title => title_case(input),
            Transform::Sentence => sentence_case(input),
            Transform::Camel => per_line(input, camel_line),
            Transform::Snake => per_line(input, |line| join_words(line, '_')),
            Transform::Kebab => per_line(input, |line| join_words(line, '-')),
            Transform::Invert => invert_case(input),
            Transform::Trim => input.trim().to_string(),
            Transform::TrimLines => per_line(input, |line| line.trim().to_string()),
            Transform::CollapseSpaces => collapse_spaces(input),
            Transform::JoinLines => join_lines(input),
            Transform::JoinWrapped => join_wrapped(input),
            Transform::OneBreakBetween => join_non_empty(input, 1),
            Transform::TwoBreaksBetween => join_non_empty(input, 2),
            Transform::Slug => per_line(input, slug_line),
            Transform::Ascii => to_ascii(input),
            Transform::ForwardSlashes => input.replace('\\', "/"),
            Transform::BackSlashes => input.replace('/', "\\"),
            Transform::PrettyJson => reformat_json(input, true)?,
            Transform::MinifyJson => reformat_json(input, false)?,
            Transform::SortLines => sort_lines(input),
            Transform::UniqueLines => unique_lines(input),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    pub(super) fn run(t: Transform, input: &str) -> String {
        t.apply(input).expect("transform should succeed")
    }

    #[test]
    fn slashes_flip() {
        assert_eq!(run(Transform::ForwardSlashes, "C:\\a\\b/c"), "C:/a/b/c");
        assert_eq!(run(Transform::BackSlashes, "a/b\\c"), "a\\b\\c");
    }

    #[test]
    fn never_panics_on_odd_input() {
        let inputs = [
            "",
            "ß",
            "İ",
            "ΑΣ ΑΣ.",
            "e\u{301}e\u{301}\u{301} A\u{300}",
            "👨\u{200d}👩\u{200d}👧 family",
            "a\r\nb\r\n",
            "\r",
            "\n\n\n",
            "\u{feff}\u{0}\u{7f}",
            "\"",
            "{",
        ];
        for t in Transform::ALL {
            for input in inputs {
                let _ = t.apply(input);
            }
        }
    }

    // Hotkeys and settings store these, so a released id may never change.
    #[test]
    fn ids_never_change() {
        let ids: Vec<_> = Transform::ALL.iter().map(|t| t.id()).collect();
        assert_eq!(
            ids,
            [
                "upper",
                "lower",
                "title",
                "sentence",
                "camel",
                "snake",
                "kebab",
                "invert",
                "trim",
                "trim-lines",
                "collapse-spaces",
                "join-lines",
                "join-wrapped",
                "one-break",
                "two-breaks",
                "slug",
                "ascii",
                "forward-slashes",
                "back-slashes",
                "pretty-json",
                "minify-json",
                "sort-lines",
                "unique-lines",
            ]
        );
    }

    #[test]
    fn ids_are_unique() {
        let ids: HashSet<_> = Transform::ALL.iter().map(|t| t.id()).collect();
        assert_eq!(ids.len(), Transform::ALL.len());
        let guids: HashSet<_> = (0..1000).map(|_| guid()).collect();
        assert_eq!(guids.len(), 1000);
    }
}
