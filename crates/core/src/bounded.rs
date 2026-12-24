//! Regular expressions whose search can be stopped at any point. The regex crate
//! can't be interrupted, and one call may take a minute on a hostile pattern.

use std::time::Instant;

use regex_automata::nfa::thompson::{NFA, State, WhichCaptures};
use regex_automata::util::captures::Captures;
use regex_automata::util::primitives::{NonMaxUsize, PatternID, StateID};
use regex_automata::util::syntax;

const PATTERN_SIZE_LIMIT: usize = 1 << 20;
// Pattern states times group positions, which is what a search may have to hold.
const SLOT_LIMIT: usize = 1 << 18;

/// The time, or the room for a result, was used up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exceeded;

/// One clock can be shared by several searches, which then have to finish together.
#[derive(Debug)]
pub struct Clock {
    end: Instant,
    ticks: u32,
}

impl Clock {
    pub fn until(end: Instant) -> Clock {
        Clock { end, ticks: 0 }
    }

    pub fn check(&self) -> Result<(), Exceeded> {
        if Instant::now() < self.end {
            Ok(())
        } else {
            Err(Exceeded)
        }
    }

    /// For every small piece of work. Reading the time takes longer than most of
    /// them, so it is read once in 1,024 calls.
    pub fn tick(&mut self) -> Result<(), Exceeded> {
        self.ticks = self.ticks.wrapping_add(1);
        if self.ticks.is_multiple_of(1024) {
            self.check()
        } else {
            Ok(())
        }
    }
}

#[derive(Debug)]
pub struct Pattern {
    nfa: NFA,
    /// Bytes a match can begin with, unless it can be empty.
    first: Option<Box<[bool; 256]>>,
}

impl Pattern {
    /// The error is a reason to show to the person who wrote the pattern.
    pub fn new(pattern: &str) -> Result<Pattern, String> {
        Pattern::build(pattern, WhichCaptures::Implicit)
    }

    fn build(pattern: &str, groups: WhichCaptures) -> Result<Pattern, String> {
        let config = NFA::config()
            .nfa_size_limit(Some(PATTERN_SIZE_LIMIT))
            .which_captures(groups);
        let parsed = syntax::parse(pattern).map_err(|e| e.to_string())?;
        let nfa = NFA::compiler()
            .configure(config)
            .build_from_hir(&parsed)
            .map_err(|e| e.to_string())?;
        if nfa.states().len() * nfa.group_info().slot_len() > SLOT_LIMIT {
            return Err("it is too large for its number of groups".to_owned());
        }
        let first = first_bytes(&nfa);
        Ok(Pattern { nfa, first })
    }

    /// The same answer as `Regex::is_match`, or `Exceeded` when time runs out.
    pub fn is_match(&self, text: &str, clock: &mut Clock) -> Result<bool, Exceeded> {
        clock.check()?;
        Search::new(self, text, 0).find(0, &mut [], clock)
    }
}

/// A pattern and the text that takes the place of its matches.
#[derive(Debug)]
pub struct Replacer {
    pattern: Pattern,
    with: String,
}

impl Replacer {
    pub fn new(pattern: &str, with: &str) -> Result<Replacer, String> {
        let groups = if with.contains('$') {
            WhichCaptures::All
        } else {
            WhichCaptures::Implicit
        };
        Ok(Replacer {
            pattern: Pattern::build(pattern, groups)?,
            with: with.to_owned(),
        })
    }

    /// The same result as `Regex::replace_all`, or `Exceeded` when time runs out or
    /// the result would need more than `room` bytes.
    pub fn replace_all(
        &self,
        text: &str,
        room: usize,
        clock: &mut Clock,
    ) -> Result<String, Exceeded> {
        clock.check()?;
        let Replacer { pattern, with } = self;
        let mut groups = Captures::all(pattern.nfa.group_info().clone());
        groups.set_pattern(Some(PatternID::ZERO));
        let mut search = Search::new(pattern, text, groups.slots().len());
        let references = with.matches('$').count();
        let mut out = String::with_capacity(text.len());
        let mut from = 0;
        let mut last_end = None;
        while search.find(from, groups.slots_mut(), clock)? {
            let Some(found) = groups.get_match() else {
                break;
            };
            if found.is_empty() && last_end == Some(found.end()) {
                from = found.end() + 1;
                continue;
            }
            out.push_str(&text[last_end.unwrap_or(0)..found.start()]);
            // The most this match can add, counted before it is written.
            let added = references.saturating_mul(found.len()) + with.len();
            if added.saturating_add(out.len() + text.len() - found.end()) > room {
                return Err(Exceeded);
            }
            groups.interpolate_string_into(text, with, &mut out);
            from = found.end();
            last_end = Some(from);
        }
        out.push_str(&text[last_end.unwrap_or(0)..]);
        Ok(out)
    }
}

fn first_bytes(nfa: &NFA) -> Option<Box<[bool; 256]>> {
    let mut first = Box::new([false; 256]);
    let mut seen = vec![false; nfa.states().len()];
    let mut stack = vec![nfa.start_anchored()];
    while let Some(id) = stack.pop() {
        if std::mem::replace(&mut seen[id.as_usize()], true) {
            continue;
        }
        let ranges = match nfa.state(id) {
            State::ByteRange { trans } => std::slice::from_ref(trans),
            State::Sparse(sparse) => &sparse.transitions[..],
            State::Look { next, .. } | State::Capture { next, .. } => {
                stack.push(*next);
                &[]
            }
            State::Union { alternates } => {
                stack.extend(alternates.iter());
                &[]
            }
            State::BinaryUnion { alt1, alt2 } => {
                stack.extend([alt1, alt2]);
                &[]
            }
            State::Fail => &[],
            State::Dense(_) | State::Match { .. } => return None,
        };
        for range in ranges {
            first[usize::from(range.start)..=usize::from(range.end)].fill(true);
        }
    }
    Some(first)
}

type Slot = Option<NonMaxUsize>;

/// The states a search is in at one position, in order of preference, each with
/// the group positions it got there with.
struct Threads {
    states: Vec<StateID>,
    slots: Vec<Slot>,
    // The round in which a state was last added.
    added: Vec<usize>,
    round: usize,
}

impl Threads {
    fn new(states: usize) -> Threads {
        Threads {
            states: Vec::new(),
            slots: Vec::new(),
            added: vec![0; states],
            round: 1,
        }
    }

    fn clear(&mut self) {
        self.states.clear();
        self.slots.clear();
        self.round += 1;
    }
}

enum Visit {
    State(StateID),
    Restore(usize, Slot),
}

struct Search<'a> {
    pattern: &'a Pattern,
    text: &'a str,
    current: Threads,
    adding: Threads,
    slots: Vec<Slot>,
    stack: Vec<Visit>,
}

impl<'a> Search<'a> {
    fn new(pattern: &'a Pattern, text: &'a str, slots: usize) -> Search<'a> {
        let states = pattern.nfa.states().len();
        Search {
            pattern,
            text,
            current: Threads::new(states),
            adding: Threads::new(states),
            slots: vec![None; slots],
            stack: Vec::new(),
        }
    }

    // Follows all alternatives side by side, so the time per byte is bounded by
    // the size of the pattern. Without slots to fill, any match will do.
    fn find(
        &mut self,
        from: usize,
        found: &mut [Slot],
        clock: &mut Clock,
    ) -> Result<bool, Exceeded> {
        let Pattern { nfa, first } = self.pattern;
        let bytes = self.text.as_bytes();
        let mut matched = false;
        self.adding.clear();
        for at in from..=bytes.len() {
            clock.tick()?;
            let begins =
                |first: &[bool; 256]| bytes.get(at).is_some_and(|&b| first[usize::from(b)]);
            if !matched && self.text.is_char_boundary(at) && first.as_deref().is_none_or(begins) {
                self.slots.fill(None);
                self.enter(nfa.start_anchored(), at, clock)?;
            } else if self.adding.states.is_empty() {
                if matched {
                    break;
                }
                continue;
            }
            std::mem::swap(&mut self.current, &mut self.adding);
            self.adding.clear();
            for i in 0..self.current.states.len() {
                clock.tick()?;
                let slots = i * found.len()..(i + 1) * found.len();
                let to = match nfa.state(self.current.states[i]) {
                    State::ByteRange { trans } => trans.matches(bytes, at).then_some(trans.next),
                    State::Sparse(sparse) => sparse.matches(bytes, at),
                    State::Dense(dense) => dense.matches(bytes, at),
                    State::Match { .. } if found.is_empty() => return Ok(true),
                    State::Match { .. } => {
                        found.copy_from_slice(&self.current.slots[slots]);
                        matched = true;
                        break;
                    }
                    _ => None,
                };
                if let Some(to) = to {
                    self.slots.copy_from_slice(&self.current.slots[slots]);
                    self.enter(to, at + 1, clock)?;
                }
            }
        }
        Ok(matched)
    }

    // Adds a state to `adding`, and every state it leads to without reading a byte.
    fn enter(&mut self, id: StateID, at: usize, clock: &mut Clock) -> Result<(), Exceeded> {
        let nfa = &self.pattern.nfa;
        self.stack.push(Visit::State(id));
        while let Some(visit) = self.stack.pop() {
            clock.tick()?;
            let id = match visit {
                Visit::State(id) => id,
                Visit::Restore(slot, old) => {
                    self.slots[slot] = old;
                    continue;
                }
            };
            let added = &mut self.adding.added[id.as_usize()];
            if *added == self.adding.round {
                continue;
            }
            *added = self.adding.round;
            match nfa.state(id) {
                State::Look { look, next } => {
                    if nfa.look_matcher().matches(*look, self.text.as_bytes(), at) {
                        self.stack.push(Visit::State(*next));
                    }
                }
                State::Union { alternates } => {
                    let alternates = alternates.iter().rev();
                    self.stack.extend(alternates.map(|&id| Visit::State(id)));
                }
                State::BinaryUnion { alt1, alt2 } => {
                    self.stack.push(Visit::State(*alt2));
                    self.stack.push(Visit::State(*alt1));
                }
                State::Capture { next, slot, .. } => {
                    let slot = slot.as_usize();
                    if let Some(position) = self.slots.get_mut(slot) {
                        let old = std::mem::replace(position, NonMaxUsize::new(at));
                        self.stack.push(Visit::Restore(slot, old));
                    }
                    self.stack.push(Visit::State(*next));
                }
                _ => {
                    self.adding.states.push(id);
                    self.adding.slots.extend_from_slice(&self.slots);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const HOSTILE: &str = "(a|aa|aaa|aaaa){1,1000}b";

    // Far more time than any test needs, so a busy machine can't fail them.
    fn minute() -> Clock {
        Clock::until(Instant::now() + Duration::from_secs(60))
    }

    #[test]
    fn unusable_patterns_give_a_reason() {
        for pattern in ["(unclosed", r"(\w+\s*){1000}{1000}"] {
            assert!(!Pattern::new(pattern).unwrap_err().is_empty());
        }
        let groups = "(a)".repeat(2000);
        assert!(Pattern::new(&groups).is_ok());
        assert!(Replacer::new(&groups, "x").is_ok());
        assert!(Replacer::new(&groups, "$1").is_err());
        assert!(Replacer::new(r"([\w.+-]+)@([\w-]+)\.([\w.-]+)", "$1").is_ok());
    }

    #[test]
    fn a_hostile_pattern_is_stopped() {
        let text = "a".repeat(256 * 1024);
        let started = Instant::now();
        let mut clock = Clock::until(started + Duration::from_millis(50));
        let pattern = Pattern::new(HOSTILE).unwrap();
        assert_eq!(pattern.is_match(&text, &mut clock), Err(Exceeded));
        let mut clock = Clock::until(Instant::now() + Duration::from_millis(50));
        let replacer = Replacer::new("a*b|a", "$0").unwrap();
        let replaced = replacer.replace_all(&text, usize::MAX, &mut clock);
        assert_eq!(replaced, Err(Exceeded));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_used_up_clock_stops_even_a_short_search() {
        let pattern = Pattern::new("a").unwrap();
        let mut clock = Clock::until(Instant::now());
        assert_eq!(pattern.is_match("a", &mut clock), Err(Exceeded));
    }

    #[test]
    fn a_result_has_to_fit_the_room() {
        let text = "a".repeat(1000);
        let fits = |pattern: &str, with: &str, room| {
            let replacer = Replacer::new(pattern, with).unwrap();
            replacer.replace_all(&text, room, &mut minute()).is_ok()
        };
        assert!(fits("a", "bb", 2000));
        assert!(!fits("a", "bb", 1999));
        assert!(!fits("a+", &"$0".repeat(1000), 500_000));
        assert!(fits("x", "bb", 1000));
    }

    #[test]
    fn matches_like_the_regex_crate() {
        let texts = [
            "",
            "a",
            "abab baab  ba\nab\r\n\nb a",
            "éa ébé\nbaé aéb",
            "ก่าa ab-ab 🙂b\n",
        ];
        for (pattern, with) in [
            ("()", "-"),
            (r"\b", "|"),
            (r"\B", "|"),
            ("a*", "<$0>"),
            ("a*?", "<$0>"),
            ("a*b|a", "<$0>"),
            ("a|ab", "<$0>"),
            ("(a|ab)(b?)", "$2,$1"),
            (r"(\w+)\s+(\w+)", "$2 $1"),
            (r"(?m)^\s+|[ \t]+$", ""),
            (r"\n{2,}", "\n"),
            (r"(?s)a.*?b", "<$0>"),
            ("(?i)A[^b]", "<$0>"),
            (r"\p{Thai}+|\x{1F642}", "T"),
            (r"(?-u:\b)a", "x"),
            ("(a)|(b)|é", "[$1$2]"),
            ("[^a]", "."),
        ] {
            compare(pattern, with, &texts);
        }
        let mut seed = 1;
        for _ in 0..1500 {
            compare(&random_pattern(&mut seed, 3), "<$0,$1,$2>", &texts);
        }
    }

    fn compare(pattern: &str, with: &str, texts: &[&str]) {
        let expected = regex::Regex::new(pattern).unwrap();
        let bounded = Pattern::new(pattern).unwrap();
        let replacer = Replacer::new(pattern, with).unwrap();
        for text in texts {
            let found = bounded.is_match(text, &mut minute()).unwrap();
            assert_eq!(found, expected.is_match(text), "{pattern} on {text:?}");
            let replaced = replacer.replace_all(text, usize::MAX, &mut minute());
            assert_eq!(
                replaced.unwrap(),
                expected.replace_all(text, with),
                "{pattern} on {text:?}"
            );
        }
    }

    fn pick(seed: &mut u64, n: u64) -> u64 {
        *seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (*seed >> 33) % n
    }

    fn random_pattern(seed: &mut u64, depth: u32) -> String {
        const ATOMS: &[&str] = &[
            "a", "b", "é", "[ab]", "[^a]", r"\w", r"\s", ".", "^", "$", r"\b", r"\B", "(?m:^)",
            "(?m:$)",
        ];
        if depth == 0 || pick(seed, 4) == 0 {
            return ATOMS[pick(seed, ATOMS.len() as u64) as usize].to_owned();
        }
        let one = random_pattern(seed, depth - 1);
        match pick(seed, 8) {
            0 => format!("({one})"),
            1 => format!("(?:{one})*"),
            2 => format!("(?:{one})*?"),
            3 => format!("(?:{one})+"),
            4 => format!("(?:{one}){{1,2}}"),
            5 => format!("(?:{one}|{})", random_pattern(seed, depth - 1)),
            _ => format!("{one}{}", random_pattern(seed, depth - 1)),
        }
    }
}
