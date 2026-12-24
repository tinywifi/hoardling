use std::fmt;
use std::time::{Duration, Instant};

use regex::RegexBuilder;

const MAX_PARTS: usize = 1_000;
const MAX_PATTERN: usize = 1_000;
const MAX_PROGRAM: usize = 1 << 20;
// One search cannot be interrupted, and the worst one takes time in proportion to
// the size of the compiled pattern times the size of the text. This bounds that product.
const MAX_WORK: usize = 1 << 34;
const TIME_LIMIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SplitError {
    TooManyParts { limit: usize },
    PatternTooLong { limit: usize },
    BadPattern { reason: String },
    OnlyEmptyMatches,
    TooComplex,
    TooSlow,
}

impl fmt::Display for SplitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyParts { limit } => write!(f, "this would make more than {limit} parts"),
            Self::PatternTooLong { limit } => {
                write!(f, "the pattern is longer than {limit} bytes")
            }
            Self::BadPattern { reason } => write!(f, "the pattern cannot be used: {reason}"),
            Self::OnlyEmptyMatches => write!(
                f,
                "the pattern matches no characters, so there is nothing to cut out"
            ),
            Self::TooComplex => write!(f, "the pattern is too complex for a text of this size"),
            Self::TooSlow => write!(f, "splitting took too long and was stopped"),
        }
    }
}

impl std::error::Error for SplitError {}

/// Lines without text are left out, and the others keep their own spaces.
pub fn split_lines(text: &str) -> Result<Vec<&str>, SplitError> {
    let mut parts = Vec::new();
    for line in text.lines() {
        add_part(&mut parts, line)?;
    }
    Ok(parts)
}

/// Cuts out every match. Parts without text are left out, and an empty match cuts nothing.
pub fn split_pattern<'t>(text: &'t str, pattern: &str) -> Result<Vec<&'t str>, SplitError> {
    let start = Instant::now();
    if pattern.len() > MAX_PATTERN {
        return Err(SplitError::PatternTooLong { limit: MAX_PATTERN });
    }
    let regex = RegexBuilder::new(pattern)
        .size_limit(MAX_PROGRAM.min(MAX_WORK / text.len().max(1)))
        .build()
        .map_err(|e| match e {
            regex::Error::CompiledTooBig(_) => SplitError::TooComplex,
            other => SplitError::BadPattern {
                reason: other.to_string(),
            },
        })?;
    // A `\n` in the pattern also means the line break of Windows, so the search runs on a
    // text without the `\r`, unless the pattern asks for it.
    let unix = (text.contains("\r\n") && !pattern.contains(r"\r") && !pattern.contains('\r'))
        .then(|| text.replace("\r\n", "\n"));
    let (mut found_at, mut original_at) = (0, 0);
    // Offsets have to come in rising order.
    let mut original = |found: usize| {
        if unix.is_none() {
            return found;
        }
        while found_at < found {
            let is_break = text.as_bytes()[original_at..].starts_with(b"\r\n");
            original_at += if is_break { 2 } else { 1 };
            found_at += 1;
        }
        original_at
    };
    let mut parts = Vec::new();
    let mut part_start = 0;
    let mut empty_match = false;
    for cut in regex.find_iter(unix.as_deref().unwrap_or(text)) {
        if start.elapsed() > TIME_LIMIT {
            return Err(SplitError::TooSlow);
        }
        if cut.is_empty() {
            empty_match = true;
            continue;
        }
        add_part(&mut parts, &text[part_start..original(cut.start())])?;
        part_start = original(cut.end());
    }
    if empty_match && part_start == 0 {
        return Err(SplitError::OnlyEmptyMatches);
    }
    add_part(&mut parts, &text[part_start..])?;
    Ok(parts)
}

fn add_part<'t>(parts: &mut Vec<&'t str>, part: &'t str) -> Result<(), SplitError> {
    if part.trim().is_empty() {
        return Ok(());
    }
    if parts.len() == MAX_PARTS {
        return Err(SplitError::TooManyParts { limit: MAX_PARTS });
    }
    parts.push(part);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const FAMILY: &str = "👨\u{200d}👩\u{200d}👧";

    #[test]
    fn every_line_with_text_is_a_part() {
        assert_eq!(
            split_lines("one\r\n\r\n  zwei é \n \t\nשלום\nпривет\n").unwrap(),
            ["one", "  zwei é ", "שלום", "привет"]
        );
        assert_eq!(split_lines(FAMILY).unwrap(), [FAMILY]);
        assert!(split_lines(" \n\r\n").unwrap().is_empty());
        assert!(split_lines("").unwrap().is_empty());
    }

    #[test]
    fn a_pattern_cuts_where_it_matches() {
        assert_eq!(
            split_pattern("a, b;c", r"[,;]\s*").unwrap(),
            ["a", "b", "c"]
        );
        assert_eq!(
            split_pattern("one\ntwo\n\nthree\n\n\n", r"\n{2,}").unwrap(),
            ["one\ntwo", "three"]
        );
        assert_eq!(split_pattern("no match", "x").unwrap(), ["no match"]);
        assert!(split_pattern("aaa", "a").unwrap().is_empty());
        assert!(split_pattern("", "a").unwrap().is_empty());
    }

    #[test]
    fn an_empty_match_does_not_cut() {
        let text = format!("e\u{301}x{FAMILY}, שלום");
        assert_eq!(
            split_pattern(&text, r",?\s*").unwrap(),
            [format!("e\u{301}x{FAMILY}").as_str(), "שלום"]
        );
    }

    #[test]
    fn a_pattern_without_any_text_to_cut_is_an_error() {
        for pattern in ["", r"\b", "(?m)^", "x*"] {
            assert_eq!(
                split_pattern("one two", pattern).unwrap_err(),
                SplitError::OnlyEmptyMatches,
                "{pattern:?}"
            );
        }
    }

    #[test]
    fn a_line_break_in_a_pattern_also_means_a_windows_one() {
        let text = "é\r\nb;\r\n\r\nc\r\r\nd\r\n";
        for (pattern, parts) in [
            (r"\n\n", &["é\r\nb;", "c\r\r\nd\r\n"][..]),
            (r"\n", &["é", "b;", "c\r", "d"]),
            (r"\r\n", &["é", "b;", "c\r", "d"]),
            (r"(?m);$", &["é\r\nb", "\r\n\r\nc\r\r\nd\r\n"]),
            ("x", &[text]),
        ] {
            assert_eq!(split_pattern(text, pattern).unwrap(), parts, "{pattern}");
        }
    }

    #[test]
    fn too_many_parts_is_an_error() {
        let full = "x\n".repeat(MAX_PARTS);
        assert_eq!(split_lines(&full).unwrap().len(), MAX_PARTS);
        assert_eq!(split_pattern(&full, "\n").unwrap().len(), MAX_PARTS);

        let over = "x\n".repeat(MAX_PARTS + 1);
        let error = SplitError::TooManyParts { limit: MAX_PARTS };
        assert_eq!(split_lines(&over).unwrap_err(), error);
        assert_eq!(split_pattern(&over, "\n").unwrap_err(), error);
        assert!(error.to_string().contains("1000"));
    }

    #[test]
    fn a_bad_pattern_says_why() {
        let error = split_pattern("text", "(open").unwrap_err();
        assert!(matches!(&error, SplitError::BadPattern { .. }), "{error:?}");
        assert!(error.to_string().contains("unclosed group"), "{error}");

        let long = "a".repeat(MAX_PATTERN + 1);
        assert_eq!(
            split_pattern("text", &long).unwrap_err(),
            SplitError::PatternTooLong { limit: MAX_PATTERN }
        );
        assert_eq!(
            split_pattern("text", r"(\w+\s*){1000}{1000}").unwrap_err(),
            SplitError::TooComplex
        );
    }

    #[test]
    fn a_long_text_needs_a_simpler_pattern() {
        let text = format!("one,two\u{e9}{}", " ".repeat(4 * 1024 * 1024));
        assert_eq!(split_pattern(&text, ",").unwrap().len(), 2);
        assert_eq!(
            split_pattern(&text, r"\w+").unwrap_err(),
            SplitError::TooComplex
        );
        assert!(split_pattern(&text[..1024], r"\w+@\w+").is_ok());
    }

    // Each search runs to the end of the text before it settles for one letter.
    #[test]
    fn a_slow_pattern_is_stopped() {
        let text = "A".repeat(1024 * 1024);
        let start = Instant::now();
        assert_eq!(
            split_pattern(&text, "(?s)A.*[^A]|A").unwrap_err(),
            SplitError::TooSlow
        );
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}
