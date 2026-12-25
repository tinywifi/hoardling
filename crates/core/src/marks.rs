use crate::search::{any_i, scan_regex, wildcard_pattern};
use crate::{Match, Query, QueryError};
use regex_automata::{Input, meta};
use std::ops::Range;
use std::time::Instant;

const FIRST_LOOK_BYTES: usize = 4 * 1024;
const LOOK_GROWTH: usize = 8;
// How much text after its start a match gets to become as long as it can.
const REACH_BYTES: usize = 64 * 1024;

/// Finds what a search matched in a text, to show why a clip was found. Build it
/// once for all texts of a search, since that takes longer than a short text.
pub struct Marker {
    re: Option<meta::Regex>,
    // What to look for, if the search asks the index for it and not a regex.
    indexed: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Marks {
    /// Byte ranges of the text, in order and with something between them.
    pub ranges: Vec<Range<usize>>,
    /// The end of the text was not looked at, so marks may be missing there.
    pub cut_short: bool,
}

impl Marker {
    /// Fails if the search is too long for a pattern, which begins somewhere
    /// above a thousand letters. The index still finds clips with such a text.
    pub fn new(q: &Query) -> Result<Marker, QueryError> {
        let mut indexed = None;
        let re = match &q.matching {
            Match::All => None,
            Match::Plain(text) if text.chars().count() < 3 || text.contains('\0') => {
                Some(scan_regex(&any_i(&regex::escape(text)), false)?)
            }
            Match::Plain(text) => {
                indexed = Some(text.clone());
                Some(scan_regex(&indexed_pattern(text, ""), false)?)
            }
            // A star takes as little as it can, and none at the start, or
            // the mark would go from one end of the clip to the other.
            Match::Wildcard(pattern) => {
                let pattern = wildcard_pattern(pattern.trim_start_matches('*'));
                Some(scan_regex(&format!("(?U){pattern}"), true)?)
            }
            Match::Regex(re) => Some(scan_regex(re.as_str(), false)?),
        };
        Ok(Marker { re, indexed })
    }

    /// Looks through all of the text, also past the 256 KiB that a search reads.
    /// Stops after `most` marks, the last of which may then be too short, or
    /// before a step that would probably not be done at `until`. Matches of
    /// nothing, as of `x*`, are left out.
    ///
    /// shortcut: a text that starts easy and turns hard can overrun `until`, as
    /// in a search. A pattern made for that took 13 s for 1 MB, so pass no more
    /// than the search reads. Worth fixing if a pattern people type does this.
    pub fn marks(&self, text: &str, most: usize, until: Instant) -> Marks {
        let mut marks = Marks::default();
        let Some(re) = &self.re else { return marks };
        let mut over_nuls = None;
        let mut at = 0;
        let mut to = 0;
        let mut seen = 0;
        let mut began = Instant::now();
        while at < text.len() {
            if marks.ranges.len() >= most || began >= until {
                marks.cut_short = true;
                break;
            }
            if to <= at {
                to = text.floor_char_boundary(at + FIRST_LOOK_BYTES);
            }
            if over_nuls.is_none() {
                over_nuls = self.over_nuls(&text[seen..to]);
                seen = to;
            }
            let re = over_nuls.as_ref().unwrap_or(re);
            let found = re.find(Input::new(text).range(at..to));
            let now = Instant::now();
            let looked = now - began;
            began = now;

            // A regex call cannot be interrupted, so each look goes further than
            // the last, and that one shows how long the next will take.
            let enough = found.map_or(text.len(), |m| text.len().min(m.start() + REACH_BYTES));
            if to < enough {
                let size = (to - at).max(FIRST_LOOK_BYTES);
                to = text.floor_char_boundary(at + size * LOOK_GROWTH);
                let next = looked.mul_f64((to - at) as f64 / size as f64);
                if next <= until.saturating_duration_since(now) {
                    continue;
                }
                marks.cut_short = true;
            }
            let Some(m) = found else { break };
            if !self.is_in_index(&text[m.range()]) {
                at = text.ceil_char_boundary(m.start() + 1);
            } else if m.is_empty() {
                at = text.ceil_char_boundary(m.end() + 1);
            } else {
                at = m.end();
                match marks.ranges.last_mut() {
                    Some(last) if last.end == m.start() => last.end = m.end(),
                    _ => marks.ranges.push(m.range()),
                }
            }
            if marks.cut_short {
                break;
            }
        }
        marks
    }

    // The index passes over every NUL in a text. Few texts have one, and a
    // pattern that allows for it is slower.
    fn over_nuls(&self, part: &str) -> Option<meta::Regex> {
        let indexed = self.indexed.as_ref()?;
        let has_nul = part.as_bytes().contains(&0);
        has_nul.then(|| scan_regex(&indexed_pattern(indexed, r"\x00*"), false).ok())?
    }

    // The regex knows more forms of some letters than the index does.
    fn is_in_index(&self, found: &str) -> bool {
        let Some(indexed) = &self.indexed else {
            return true;
        };
        let letters = found.chars().filter(|c| *c != '\0');
        let mut pairs = indexed.chars().zip(letters);
        pairs.all(|(a, b)| a == b || !has_new_forms(a) && !has_new_forms(b))
    }
}

fn indexed_pattern(text: &str, between: &str) -> String {
    let letter = |c| match c {
        // SQLite reads the last two as the first.
        '\u{fffd}'..='\u{ffff}' => r"[\x{fffd}-\x{ffff}]".to_string(),
        c => any_i(&regex::escape(&c.to_string())),
    };
    any_i(&text.chars().map(letter).collect::<Vec<_>>().join(between))
}

// One letter at least of every pair that is the same to the regex but not to the
// index, whose table of upper and lower case is older. The tests compare the two.
fn has_new_forms(c: char) -> bool {
    matches!(
        u32::from(c),
        0x37f
            | 0x528..=0x52f
            | 0x13f8..=0x13fd
            | 0x1c80..=0x1cbf
            | 0x1fd3
            | 0x1fe3
            | 0x2c2f
            | 0xa698..=0xa69b
            | 0xa796..=0xa79f
            | 0xa7ab..=0xabbf
            | 0xfb05
            | 0x10450..
    )
}
