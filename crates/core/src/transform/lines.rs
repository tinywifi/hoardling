use std::collections::HashSet;

fn line_ending(input: &str) -> &'static str {
    match input.find('\n') {
        Some(i) if input[..i].ends_with('\r') => "\r\n",
        _ => "\n",
    }
}

fn lines_of(input: &str) -> impl Iterator<Item = &str> {
    input
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
}

// Each line keeps the break it came with, so a file with mixed endings stays mixed.
pub(super) fn per_line(input: &str, f: impl Fn(&str) -> String) -> String {
    let mut out = String::with_capacity(input.len());
    for segment in input.split_inclusive('\n') {
        let (text, ending) = match segment.strip_suffix("\r\n") {
            Some(text) => (text, "\r\n"),
            None => match segment.strip_suffix('\n') {
                Some(text) => (text, "\n"),
                None => (segment, ""),
            },
        };
        out.push_str(&f(text));
        out.push_str(ending);
    }
    out
}

// Breaks at either end are dropped: a joined paste that ends in a space or a newline helps nobody.
pub(super) fn join_lines(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut after_break = false;
    for c in input.chars() {
        if c == '\n' || c == '\r' {
            after_break = true;
            continue;
        }
        if after_break && !out.is_empty() {
            out.push(' ');
        }
        after_break = false;
        out.push(c);
    }
    out
}

pub(super) fn join_non_empty(input: &str, breaks: usize) -> String {
    let eol = line_ending(input);
    let (body, trailing) = trailing_break_split(input);
    let kept: Vec<&str> = lines_of(body)
        .filter(|line| !line.trim().is_empty())
        .collect();
    if kept.is_empty() {
        return String::new();
    }
    rebuild(&kept, &eol.repeat(breaks), eol, trailing)
}

fn trailing_break_split(input: &str) -> (&str, bool) {
    match input.strip_suffix('\n') {
        Some(body) => (body.strip_suffix('\r').unwrap_or(body), true),
        None => (input, false),
    }
}

fn rebuild(lines: &[&str], separator: &str, eol: &str, trailing: bool) -> String {
    let mut out = lines.join(separator);
    if trailing {
        out.push_str(eol);
    }
    out
}

pub(super) fn sort_lines(input: &str) -> String {
    let (body, trailing) = trailing_break_split(input);
    let mut lines: Vec<&str> = lines_of(body).collect();
    lines.sort_by_cached_key(|line| (line.to_lowercase(), line.to_string()));
    rebuild(&lines, line_ending(input), line_ending(input), trailing)
}

pub(super) fn unique_lines(input: &str) -> String {
    let (body, trailing) = trailing_break_split(input);
    let mut seen = HashSet::new();
    let lines: Vec<&str> = lines_of(body).filter(|line| seen.insert(*line)).collect();
    rebuild(&lines, line_ending(input), line_ending(input), trailing)
}

#[cfg(test)]
mod tests {
    use super::super::Transform;
    use super::super::tests::run;

    #[test]
    fn trim_strips_both_ends() {
        assert_eq!(run(Transform::Trim, "  \n hi there \t\n"), "hi there");
    }

    #[test]
    fn trim_lines_trims_each_line() {
        assert_eq!(run(Transform::TrimLines, " a  \n\t b\n\n c "), "a\nb\n\nc");
    }

    #[test]
    fn join_lines_makes_one_space_per_run() {
        assert_eq!(run(Transform::JoinLines, "a\nb\r\n\r\nc\n"), "a b c");
    }

    #[test]
    fn one_break_between_non_empty_lines() {
        assert_eq!(
            run(Transform::OneBreakBetween, "a\n\n\n b \n  \nc\n"),
            "a\n b \nc\n"
        );
        assert_eq!(run(Transform::OneBreakBetween, "a\n\nb"), "a\nb");
        assert_eq!(run(Transform::OneBreakBetween, " \n\n"), "");
    }

    #[test]
    fn two_breaks_between_non_empty_lines() {
        assert_eq!(
            run(Transform::TwoBreaksBetween, "a\nb\n\n\nc\n"),
            "a\n\nb\n\nc\n"
        );
        assert_eq!(run(Transform::TwoBreaksBetween, "a\r\nb"), "a\r\n\r\nb");
    }

    #[test]
    fn sort_lines_ignores_case_first() {
        assert_eq!(run(Transform::SortLines, "b\nC\na\n"), "a\nb\nC\n");
    }

    #[test]
    fn unique_lines_keeps_first_of_each() {
        assert_eq!(run(Transform::UniqueLines, "a\nb\na\nc\nb"), "a\nb\nc");
    }

    #[test]
    fn line_endings_are_kept() {
        let input = "  b \r\n\r\n a\r\n  b \r\n";
        let cases = [
            (Transform::TrimLines, "b\r\n\r\na\r\nb\r\n"),
            (Transform::OneBreakBetween, "  b \r\n a\r\n  b \r\n"),
            (
                Transform::TwoBreaksBetween,
                "  b \r\n\r\n a\r\n\r\n  b \r\n",
            ),
            (Transform::SortLines, "\r\n  b \r\n  b \r\n a\r\n"),
            (Transform::UniqueLines, "  b \r\n\r\n a\r\n"),
            (Transform::Camel, "b\r\n\r\na\r\nb\r\n"),
            (Transform::Snake, "b\r\n\r\na\r\nb\r\n"),
            (Transform::Kebab, "b\r\n\r\na\r\nb\r\n"),
            (Transform::Slug, "b\r\n\r\na\r\nb\r\n"),
        ];
        for (t, expected) in cases {
            assert_eq!(run(t, input), expected, "{}", t.id());
        }
        assert_eq!(run(Transform::SortLines, "b\r\na\r\n"), "a\r\nb\r\n");
        assert_eq!(run(Transform::UniqueLines, "a\nb\na\n"), "a\nb\n");
    }

    #[test]
    fn mixed_endings_stay_as_they_were() {
        assert_eq!(run(Transform::Camel, "A b\r\nc d\ne f"), "aB\r\ncD\neF");
        assert_eq!(run(Transform::TrimLines, " a \r\n b \n c "), "a\r\nb\nc");
    }
}
