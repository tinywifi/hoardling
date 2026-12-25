//! A text that is edited in parts. Slint lays out a text field anew with every letter that is
//! typed, which takes most of a second for 1 MB. So the field holds a long text only near the
//! view, and this holds all of it, with its own steps to undo.
//!
//! Nothing here knows about the window. The feature moves this file to `src/` as it is.

use std::ops::Range;

/// A text up to this many bytes is in the field as a whole.
pub const WHOLE: usize = 32 * 1024;
/// How much of a longer one is there on each side of the view, at least and at most. The editor
/// asks for a new part when typing made one much larger.
const REACH: (usize, usize) = (12 * 1024, 128 * 1024);
/// How far from there a part looks for the end of a line to stop at.
const LINE: usize = 4 * 1024;

#[derive(Default)]
pub struct Draft {
    text: String,
    part: Range<usize>,
    done: Vec<Step>,
    undone: Vec<Step>,
}

struct Step {
    at: usize,
    old: String,
    new: String,
    /// A letter was typed, or something was deleted.
    typed: bool,
}

impl Draft {
    pub fn new(text: String) -> Draft {
        let mut draft = Draft {
            text,
            ..Draft::default()
        };
        draft.show(0, 0);
        draft
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// What the field holds, in bytes of the whole text.
    pub fn part(&self) -> Range<usize> {
        self.part.clone()
    }

    /// Moves the part to `at`. `page` is about how many bytes fit on the screen.
    pub fn show(&mut self, at: usize, page: usize) {
        let reach = (2 * page).clamp(REACH.0, REACH.1);
        self.part = if self.text.len() <= WHOLE {
            0..self.text.len()
        } else {
            self.stop_before(at.saturating_sub(reach))..self.stop_after(at.saturating_add(reach))
        };
    }

    // shortcut: a paragraph with neither a line end nor a space in 4 KB is cut between any two
    // characters, which may tear an emoji apart on screen. The text itself is never harmed.
    fn stop_before(&self, at: usize) -> usize {
        let at = self.text.floor_char_boundary(at);
        let from = self.text.floor_char_boundary(at.saturating_sub(LINE));
        let before = &self.text[from..at];
        if from == 0 && !before.contains('\n') {
            return 0;
        }
        let stop = before.rfind('\n').or_else(|| before.rfind(' '));
        stop.map_or(at, |stop| from + stop + 1)
    }

    fn stop_after(&self, at: usize) -> usize {
        let at = self.text.ceil_char_boundary(at);
        let to = self.text.ceil_char_boundary(at.saturating_add(LINE));
        let after = &self.text[at..to];
        if to == self.text.len() && !after.contains('\n') {
            return to;
        }
        let stop = after.find('\n').or_else(|| after.find(' '));
        stop.map_or(at, |stop| at + stop + 1)
    }

    /// A person changed the text in the field to this.
    pub fn typed(&mut self, field: &str) {
        let length = self.text.len();
        let part = self.part();
        self.step(part.clone(), field, true);
        self.part = part.start..part.end + self.text.len() - length;
    }

    /// Puts `new` in the place of a range of the whole text. Call `show` after it.
    pub fn change(&mut self, range: Range<usize>, new: &str) {
        self.step(range, new, false);
    }

    fn step(&mut self, range: Range<usize>, new: &str, typed: bool) {
        let old = &self.text[range.clone()];
        let same = |a: &str, b: &str| a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
        // The bytes before it are the same, so it is the start of a character in both or in none.
        let head = old.floor_char_boundary(same(old, new));
        let (old, new) = (&old[head..], &new[head..]);
        let alike = |(a, b): &(u8, u8)| a == b;
        let ends = old.bytes().rev().zip(new.bytes().rev());
        let tail = ends.take_while(alike).count();
        let tail = old.len() - old.ceil_char_boundary(old.len() - tail);
        let new = &new[..new.len() - tail];
        let step = Step {
            at: range.start + head,
            old: old[..old.len() - tail].to_string(),
            new: new.to_string(),
            // More at once is pasted, which is a step of its own.
            typed: typed && new.chars().count() <= 1,
        };
        if step.old.is_empty() && step.new.is_empty() {
            return;
        }
        self.text
            .replace_range(step.at..step.at + step.old.len(), &step.new);
        self.undone.clear();
        if let Some(step) = self.join(step) {
            self.done.push(step);
        }
    }

    /// Letters typed one after the other are one step, and so are letters deleted that way.
    fn join(&mut self, step: Step) -> Option<Step> {
        let Some(last) = self.done.last_mut().filter(|last| last.typed && step.typed) else {
            return Some(step);
        };
        let one_letter = step.new.chars().count() == 1 && step.new != "\n";
        if step.old.is_empty() && one_letter && !last.new.is_empty() {
            if last.at + last.new.len() == step.at && !last.new.ends_with('\n') {
                last.new += &step.new;
                return None;
            }
        } else if step.new.is_empty() && last.new.is_empty() {
            if step.at + step.old.len() == last.at {
                last.at = step.at;
                last.old.insert_str(0, &step.old);
                return None;
            }
            if step.at == last.at {
                last.old += &step.old;
                return None;
            }
        }
        Some(step)
    }

    /// Where the cursor goes, or `None` if there is nothing to undo. Call `show` after it.
    pub fn undo(&mut self) -> Option<usize> {
        let step = self.done.pop()?;
        self.text
            .replace_range(step.at..step.at + step.new.len(), &step.old);
        let cursor = step.at + step.old.len();
        self.undone.push(step);
        Some(cursor)
    }

    /// The same for what was undone last.
    pub fn redo(&mut self) -> Option<usize> {
        let step = self.undone.pop()?;
        self.text
            .replace_range(step.at..step.at + step.old.len(), &step.new);
        let cursor = step.at + step.new.len();
        self.done.push(step);
        Some(cursor)
    }
}

#[test]
fn any_changes_can_be_undone_and_done_again() {
    // Always the same numbers, so that a failure can be repeated.
    let mut seed = 7_u64;
    let mut any = move |below: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as usize % below.max(1)
    };
    let words = [
        "",
        "a",
        "\n",
        "ä",
        "日本",
        "👩‍👩‍👧",
        " two words ",
        "\r\n",
        "aa",
    ];
    let start = "Grüße, 東京.\n\n".repeat(4_000);
    let (mut draft, mut texts) = (Draft::new(start.clone()), vec![start]);
    for _ in 0..500 {
        draft.show(any(draft.text().len()), any(9_000));
        let part = draft.part();
        assert!(part.len() < draft.text().len());
        let field = &draft.text()[part.clone()];
        let from = field.floor_char_boundary(any(field.len()));
        let to = field.ceil_char_boundary((from + any(12)).min(field.len()));
        let field = [&field[..from], words[any(words.len())], &field[to..]].concat();
        let whole = [
            &draft.text()[..part.start],
            &field,
            &draft.text()[part.end..],
        ]
        .concat();
        if any(4) == 0 {
            draft.change(part, &field);
        } else {
            draft.typed(&field);
            assert_eq!(&draft.text()[draft.part()], field);
        }
        assert_eq!(draft.text(), whole);
        texts.push(whole);
    }
    while draft.undo().is_some() {
        assert!(texts.iter().any(|text| text == draft.text()));
    }
    assert_eq!(draft.text(), texts[0]);
    while draft.redo().is_some() {}
    assert_eq!(draft.text(), texts[500]);
}

#[test]
fn letters_typed_in_a_row_are_one_step() {
    let mut draft = Draft::new("ab".into());
    for text in ["axb", "axyb", "axy\nb", "axy\nzb", "axy\nb", "axyb"] {
        draft.typed(text);
    }
    let mut undo = || draft.undo().map(|_| draft.text().to_string());
    let steps: Vec<_> = std::iter::from_fn(&mut undo).collect();
    assert_eq!(steps, ["axy\nzb", "axy\nb", "axyb", "ab"]);
}
