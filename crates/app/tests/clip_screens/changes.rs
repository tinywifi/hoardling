//! Fills `Changes` of `changes.slint` from a comparison: puts a removed line beside the added one
//! that took its place, and marks the words that differ between them.
//!
//! It needs the types that Slint makes from `ChangeRow`, and nothing else of a window. The feature
//! moves this file to `src/` as it is.

use hoardling::edit_view::{Row, Rows, folded_sentence};
use hoardling::lang::Lang;
use hoardling_core::compare::{Change, compare};
use slint::{Model, ModelTracker, StyledText};
use unicode_segmentation::UnicodeSegmentation;

use super::{ChangeKind, ChangeLine, ChangeRow};

/// Places in `Rows`.
#[derive(Clone, Copy)]
enum Shown {
    Alone(usize),
    Changed {
        old: Option<usize>,
        new: Option<usize>,
        change: i32,
    },
}

/// Makes each row when it is asked for, so 10,000 lines cost what the ones in view cost.
pub struct ChangeRows {
    rows: Rows,
    shown: Vec<Shown>,
    firsts: Vec<i32>,
    lang: Lang,
}

impl ChangeRows {
    pub fn new(rows: Rows, lang: Lang) -> ChangeRows {
        let (mut shown, mut firsts) = (Vec::new(), Vec::new());
        let (mut old, mut new) = (Vec::new(), Vec::new());
        for index in 0..=rows.len() {
            match rows.row(index, None) {
                Some(Row::Line {
                    change: Change::Removed,
                    ..
                }) => old.push(index),
                Some(Row::Line {
                    change: Change::Added,
                    ..
                }) => new.push(index),
                other => {
                    if !old.is_empty() || !new.is_empty() {
                        firsts.push(shown.len() as i32);
                    }
                    let change = firsts.len() as i32 - 1;
                    let beside = |(old, new)| Shown::Changed { old, new, change };
                    shown.extend(pairs(&rows, &old, &new).into_iter().map(beside));
                    old.clear();
                    new.clear();
                    shown.extend(other.map(|_| Shown::Alone(index)));
                }
            }
        }
        ChangeRows {
            rows,
            shown,
            firsts,
            lang,
        }
    }

    /// The first row of each change.
    pub fn firsts(&self) -> &[i32] {
        &self.firsts
    }

    pub fn note(&self) -> Option<String> {
        self.rows.note(&self.lang)
    }

    fn line(&self, index: usize, beside: Option<usize>) -> Option<Line<'_>> {
        match self.rows.row(index, beside)? {
            Row::Line {
                left,
                right,
                text,
                cut_start,
                cut_end,
                ..
            } => Some(Line {
                left,
                right,
                text,
                cut: (cut_start, cut_end),
            }),
            Row::Folded(_) => None,
        }
    }

    fn say(&self, key: &str, values: &[(&str, &str)]) -> String {
        self.lang.say(&format!("compare.{key}"), values)
    }

    /// The text for a screen reader, which passes over an ellipsis.
    fn read(&self, line: &Line) -> String {
        if line.cut == (false, false) {
            line.text.into()
        } else {
            self.say("cut", &[("text", line.text)])
        }
    }
}

struct Line<'a> {
    left: Option<usize>,
    right: Option<usize>,
    text: &'a str,
    /// Whether something is left out before it and after it.
    cut: (bool, bool),
}

/// The same as `hoardling::direction::is_rtl`, which is on `work/window-look`. Take that one.
fn is_rtl(text: &str) -> bool {
    let first = text.chars().find(|c| c.is_alphabetic());
    first.is_some_and(|c| {
        matches!(u32::from(c), 0x590..=0x8ff | 0xfb1d..=0xfdff | 0xfe70..=0xfeff | 0x10800..=0x10fff | 0x1e800..=0x1efff)
    })
}

impl Line<'_> {
    fn shown(&self, number: Option<usize>, pieces: &[(&str, bool)]) -> ChangeLine {
        ChangeLine {
            number: number.map_or(String::new(), |n| n.to_string()).into(),
            text: styled(pieces, self.cut),
            rtl: is_rtl(self.text),
        }
    }
}

impl Model for ChangeRows {
    type Data = ChangeRow;

    fn row_count(&self) -> usize {
        self.shown.len()
    }

    fn row_data(&self, row: usize) -> Option<ChangeRow> {
        let empty = ChangeRow {
            change: -1,
            ..ChangeRow::default()
        };
        let (old, new, change) = match *self.shown.get(row)? {
            Shown::Alone(index) => {
                return Some(match self.rows.row(index, None)? {
                    Row::Folded(count) => ChangeRow {
                        kind: ChangeKind::Folded,
                        folded: folded_sentence(count, &self.lang).into(),
                        spoken: folded_sentence(count, &self.lang).into(),
                        ..empty
                    },
                    Row::Line { .. } => {
                        let line = self.line(index, None)?;
                        ChangeRow {
                            kind: ChangeKind::Same,
                            left: line.shown(line.left, &[(line.text, false)]),
                            right: line.shown(line.right, &[(line.text, false)]),
                            spoken: self.read(&line).into(),
                            ..empty
                        }
                    }
                });
            }
            Shown::Changed { old, new, change } => (old, new, change),
        };
        let [old, new] = [(old, new), (new, old)].map(|(index, beside)| self.line(index?, beside));
        let row = ChangeRow { change, ..empty };
        Some(match (old, new) {
            (Some(old), Some(new)) => {
                let (mut left, mut right) = words(old.text, new.text);
                // After another difference the two are cut at different words, and the rest of the
                // longer one is no change.
                let inner =
                    |pieces: &Pieces| pieces.iter().rev().skip(1).any(|(_, changed)| *changed);
                if old.cut.1 && new.cut.1 && (inner(&left) || inner(&right)) {
                    for last in [left.last_mut(), right.last_mut()].into_iter().flatten() {
                        last.1 = false;
                    }
                }
                ChangeRow {
                    kind: ChangeKind::Changed,
                    left: old.shown(old.left, &left),
                    right: new.shown(new.right, &right),
                    spoken: self
                        .say(
                            "changed",
                            &[("old", &self.read(&old)), ("new", &self.read(&new))],
                        )
                        .into(),
                    ..row
                }
            }
            (Some(old), None) => ChangeRow {
                kind: ChangeKind::Removed,
                left: old.shown(old.left, &[(old.text, false)]),
                spoken: self.say("removed", &[("text", &self.read(&old))]).into(),
                ..row
            },
            (None, new) => {
                let new = new?;
                ChangeRow {
                    kind: ChangeKind::Added,
                    right: new.shown(new.right, &[(new.text, false)]),
                    spoken: self.say("added", &[("text", &self.read(&new))]).into(),
                    ..row
                }
            }
        })
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        // Another comparison is another model.
        &()
    }
}

/// Which removed line stands beside which added one, in their order. Lines that begin and end alike
/// belong together, and what is left between them stands side by side as it comes.
fn pairs(rows: &Rows, old: &[usize], new: &[usize]) -> Vec<(Option<usize>, Option<usize>)> {
    let text = |&index: &usize| rows.line(index).unwrap_or_default();
    let mut olds: Vec<_> = old.iter().map(text).collect();
    let mut news: Vec<_> = new.iter().map(text).collect();
    // shortcut: a change with more lines or longer ones than this is only taken as it comes, because
    // the time grows with the square. These are 50 lines on each side, or 8 of 1 MB each.
    let bytes = |lines: &[&str]| lines.iter().map(|line| line.len()).sum::<usize>();
    let work = bytes(&olds).min(bytes(&news)) * olds.len().max(news.len());
    if olds.len() * news.len() > 2_500 || work > 64 << 20 {
        olds.clear();
        news.clear();
    }
    // The best that can be had from these two lines on.
    let mut best = vec![vec![0; news.len() + 1]; olds.len() + 1];
    for i in (0..olds.len()).rev() {
        for j in (0..news.len()).rev() {
            let together = best[i + 1][j + 1] + alike(olds[i], news[j]);
            best[i][j] = together.max(best[i + 1][j]).max(best[i][j + 1]);
        }
    }
    let mut found = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < olds.len() && j < news.len() {
        if best[i][j] == best[i + 1][j] {
            i += 1;
        } else if best[i][j] == best[i][j + 1] {
            j += 1;
        } else {
            found.push((i, j));
            (i, j) = (i + 1, j + 1);
        }
    }
    found.push((old.len(), new.len()));

    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    for (to_i, to_j) in found {
        let (left, right) = (&old[i..to_i], &new[j..to_j]);
        let height = left.len().max(right.len());
        out.extend((0..height).map(|at| (left.get(at).copied(), right.get(at).copied())));
        if let (Some(&left), Some(&right)) = (old.get(to_i), new.get(to_j)) {
            out.push((Some(left), Some(right)));
        }
        (i, j) = (to_i + 1, to_j + 1);
    }
    out
}

/// How much of two lines is the same at both ends, in percent. 0 if it is less than a third.
fn alike(a: &str, b: &str) -> usize {
    let (a, b) = (a.trim().as_bytes(), b.trim().as_bytes());
    let head = a.iter().zip(b).take_while(|(a, b)| a == b).count();
    let ends = a[head..].iter().rev().zip(b[head..].iter().rev());
    let same = head + ends.take_while(|(a, b)| a == b).count();
    let share = same * 100 / a.len().max(b.len()).max(1);
    if share < 34 { 0 } else { share }
}

type Pieces<'a> = Vec<(&'a str, bool)>;

/// Both lines in pieces, and whether each is only in this one. Two lines that have little in common
/// are not marked at all, because nearly every word would be.
fn words<'a>(old: &'a str, new: &'a str) -> (Pieces<'a>, Pieces<'a>) {
    // The names in `a.b.c` are words of their own.
    let split = |line: &'a str| {
        let words = line.split_word_bounds();
        words.flat_map(|word| word.split_inclusive('.'))
    };
    let joined = |line| split(line).collect::<Vec<_>>().join("\n");
    let (lines, _) = compare(&joined(old), &joined(new));
    let pieces = |text: &'a str, own: Change| {
        let mut changes = lines
            .iter()
            .map(|line| line.change)
            .filter(|&change| change == Change::Same || change == own);
        let mut pieces: Pieces = Vec::new();
        let mut from = 0;
        for word in split(text) {
            let changed = changes.next() == Some(own);
            let to = from + word.len();
            match pieces.last_mut() {
                Some((piece, was)) if *was == changed => {
                    *piece = &text[from - piece.len()..to];
                }
                _ => pieces.push((word, changed)),
            }
            from = to;
        }
        pieces
    };
    let (left, right) = (pieces(old, Change::Removed), pieces(new, Change::Added));
    let same: usize = left
        .iter()
        .filter(|(_, changed)| !changed)
        .map(|(piece, _)| piece.trim().len())
        .sum();
    if same * 3 < old.trim().len().max(new.trim().len()) {
        return (vec![(old, false)], vec![(new, false)]);
    }
    (left, right)
}

/// Whether nobody would see the letter, although the line differs by it. Joiners and tags are part of
/// an emoji, a flag or a word of a script that needs them, but do nothing after an ASCII letter.
fn is_hidden(letter: char, before: char) -> bool {
    match letter {
        '\u{200c}' | '\u{200d}' | '\u{e0001}'..='\u{e007f}' => before.is_ascii(),
        '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' => true,
        '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' => true,
        '\u{feff}' | '\u{fff9}'..='\u{fffb}' => true,
        _ => letter.is_control(),
    }
}

/// The changed pieces are underlined. Slint takes such a text only as Markdown.
fn styled(pieces: &[(&str, bool)], (cut_start, cut_end): (bool, bool)) -> StyledText {
    let mark = |cut: bool| if cut { "\u{2026}" } else { "" };
    let mut pieces = pieces.to_vec();
    pieces.insert(0, (mark(cut_start), false));
    pieces.push((mark(cut_end), false));
    let mut letters = pieces
        .iter()
        .flat_map(|&(piece, changed)| piece.chars().map(move |letter| (letter, changed)))
        .peekable();

    let mut text = String::new();
    let (mut after_space, mut open, mut before) = (true, false, ' ');
    while let Some((letter, changed)) = letters.next() {
        if changed != open {
            text += if changed { "<u>" } else { "</u>" };
            open = changed;
        }
        let hidden = is_hidden(letter, before);
        before = if hidden { before } else { letter };
        let space = letter == ' ';
        let alone = !after_space && letters.peek().is_some_and(|(next, _)| *next != ' ');
        match letter {
            // Markdown leaves out spaces at both ends, and a line can only break at a real one.
            ' ' if alone => text.push(' '),
            ' ' => text.push('\u{a0}'),
            '\t' => text += "\u{a0}\u{a0}\u{a0}\u{a0}",
            _ if letter.is_ascii_punctuation() => text.extend(['\\', letter]),
            _ if hidden => text.push('\u{fffd}'),
            _ => text.push(letter),
        }
        after_space = space;
    }
    text += if open { "</u>" } else { "" };
    if text.is_empty() {
        // As high as a line with letters.
        return StyledText::from_plain_text("\u{a0}");
    }
    StyledText::from_markdown(&text).unwrap_or_else(|_| {
        let plain: String = pieces.iter().map(|(piece, _)| *piece).collect();
        StyledText::from_plain_text(&plain)
    })
}

/// Every sign of Markdown and HTML must come through as it is.
#[test]
fn a_line_of_code_is_shown_as_it_is() {
    let lines = [
        "    if a < b && *c == '_' { print(\"<u>#1</u> ~~x~~ \\n\") } ",
        "# not a heading",
        "1. not a list",
        "- [ ] https://example.org/a_b_c?d=e&f=g <mail@example.org> &amp;",
        "```",
        "| a | b |",
    ];
    for line in lines {
        let shown = format!("{:?}", styled(&[(line, false)], (false, false)));
        let words: Vec<_> = line.split_whitespace().collect();
        for word in words.iter().filter(|word| word.is_ascii()) {
            let quoted = format!("{word:?}");
            assert!(
                shown.contains(quoted.trim_matches('"')),
                "{word} in {shown}"
            );
        }
    }
    let signs = StyledText::from_markdown(&("\u{a0}".repeat(8) + "x\u{fffd}")).unwrap();
    assert_eq!(styled(&[("\t\tx\u{7}", false)], (false, false)), signs);
}

#[test]
fn letters_that_nobody_can_see_are_shown() {
    for (line, shown) in [
        ("port\u{200b} 80\u{feff}", "port\u{fffd} 80\u{fffd}"),
        (
            "a\u{200d}b\u{202e}c \u{200c}",
            "a\u{fffd}b\u{fffd}c \u{fffd}",
        ),
        ("key\u{e0061}\u{e0062}", "key\u{fffd}\u{fffd}"),
        // These are needed where they stand.
        ("👩\u{200d}👧", "👩\u{200d}👧"),
        (
            "🏴\u{e0065}\u{e006e}\u{e007f}",
            "🏴\u{e0065}\u{e006e}\u{e007f}",
        ),
        ("می\u{200c}خواهم", "می\u{200c}خواهم"),
    ] {
        let expected = StyledText::from_markdown(shown).unwrap();
        assert_eq!(styled(&[(line, false)], (false, false)), expected);
    }
}

#[test]
fn only_the_words_that_differ_are_marked() {
    let (old, new) = words("  the van comes at 4 pm", "  the van comes at 5 pm!");
    assert_eq!(
        old,
        [("  the van comes at ", false), ("4", true), (" pm", false)]
    );
    assert_eq!(
        new,
        [
            ("  the van comes at ", false),
            ("5", true),
            (" pm", false),
            ("!", true)
        ]
    );
    let (old, new) = words("Kind regards,", "See you on Friday at the library");
    assert!(old.iter().chain(&new).all(|(_, changed)| !changed));
}

#[cfg(test)]
fn compared(old: &str, new: &str) -> ChangeRows {
    use hoardling::edit_view::{Comparison, comparison};
    let Comparison::Rows(rows) = comparison(Some(old), Some(new)) else {
        panic!("they differ");
    };
    ChangeRows::new(rows, Lang::new("en", &[]))
}

#[test]
fn a_removed_line_stands_beside_the_one_that_took_its_place() {
    let rows = compared("a\nb\nc\nd\n", "a\nx\nc\nd\ne\n");
    let kinds: Vec<_> = rows.iter().map(|row| (row.kind, row.change)).collect();
    use ChangeKind::*;
    assert_eq!(
        kinds,
        [(Same, -1), (Changed, 0), (Same, -1), (Same, -1), (Added, 1)]
    );
    assert_eq!(rows.firsts(), [1, 4]);
    let row = rows.row_data(1).unwrap();
    assert_eq!((&*row.left.number, &*row.right.number), ("2", "2"));
    assert_eq!(row.spoken, "Changed: b. Now: x");
}

#[test]
fn a_changed_line_finds_its_old_one_past_a_removed_one() {
    let old = "- a trolley\n- a permit for one van\n- tea\n";
    let new = "- a permit for two vans\n- tea\n- milk\n";
    let rows = compared(old, new);
    let spoken: Vec<_> = rows.iter().map(|row| row.spoken).collect();
    assert_eq!(
        spoken,
        [
            "Removed: - a trolley",
            "Changed: - a permit for one van. Now: - a permit for two vans",
            "- tea",
            "Added: - milk"
        ]
    );
}

/// The numbers and the marks as the window gets them.
#[test]
fn a_row_has_its_numbers_and_its_marks() {
    let old = "a\nold line\nb\nport 80 is open\n\u{5d0} \u{5d1}\nz\n";
    let new = "a\nb\nport 8080 is open\n\u{5d0} \u{5d1}\nz\nnew line\n";
    let rows = compared(old, new);
    let numbers: Vec<_> = rows
        .iter()
        .map(|row| [row.left.number, row.right.number].map(String::from))
        .collect();
    let expected = [
        ["1", "1"],
        ["2", ""],
        ["3", "2"],
        ["4", "3"],
        ["5", "4"],
        ["6", "5"],
        ["", "6"],
    ];
    assert_eq!(numbers, expected);

    let marked = |text| StyledText::from_markdown(text).unwrap();
    let row = rows.row_data(3).unwrap();
    assert_eq!(row.kind, ChangeKind::Changed);
    assert_eq!(row.left.text, marked("port <u>80</u> is open"));
    assert_eq!(row.right.text, marked("port <u>8080</u> is open"));
    let rtl: Vec<_> = rows
        .iter()
        .map(|row| (row.left.rtl, row.right.rtl))
        .collect();
    assert_eq!(rtl[4], (true, true));
    assert_eq!(rtl.iter().filter(|rtl| rtl.0 || rtl.1).count(), 1);
}

#[test]
fn two_long_lines_show_where_they_differ() {
    let long = "word ".repeat(400);
    let rows = compared(&format!("short\n{long}old"), &format!("{long}new"));
    let kinds: Vec<_> = rows.iter().map(|row| row.kind).collect();
    assert_eq!(kinds, [ChangeKind::Removed, ChangeKind::Changed]);
    let row = rows.row_data(1).unwrap();
    let shown = "word ".repeat(16);
    for (line, word) in [(row.left, "old"), (row.right, "new")] {
        let text = format!("\u{2026}{shown}<u>{word}</u>");
        assert_eq!(line.text, StyledText::from_markdown(&text).unwrap());
    }
    assert_eq!(
        row.spoken,
        format!("Changed: {shown}old, shortened. Now: {shown}new, shortened")
    );
    // At the end as well, and in a line that stands alone.
    let rows = compared("a", &format!("a\n{long}"));
    let row = rows.row_data(1).unwrap();
    assert!(format!("{:?}", row.right.text).contains("word \u{2026}"));
    assert!(row.spoken.ends_with(", shortened"), "{}", row.spoken);
}

#[test]
fn where_two_long_lines_are_cut_is_no_change() {
    let old: String = (0..400).map(|n| format!("w{n} ")).collect();
    let shown = |line: &str, changed: &str| {
        let marked = line[..500].replacen(changed, &format!("<u>{changed}</u>"), 1);
        StyledText::from_markdown(&(marked + "\u{2026}")).unwrap()
    };
    let longer = old.replacen("w3", "something_longer", 1);
    // Only the end differs, and that is the change.
    let end = old.replacen("w119", "last", 1);
    for (new, was, is) in [(&longer, "w3", "something_longer"), (&end, "w119", "last")] {
        let row = compared(&old, new).row_data(0).unwrap();
        assert_eq!(row.left.text, shown(&old, was));
        assert_eq!(row.right.text, shown(new, is));
    }
    let shorter = old.replacen("w3 ", "", 1);
    let row = compared(&old, &shorter).row_data(0).unwrap();
    assert_eq!(row.left.text, shown(&old, "w3 "));
    let unmarked = format!("{}\u{2026}", &shorter[..500]);
    assert_eq!(
        row.right.text,
        StyledText::from_markdown(&unmarked).unwrap()
    );
}
