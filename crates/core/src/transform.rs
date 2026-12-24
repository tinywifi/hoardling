use std::collections::HashSet;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::canonical_combining_class;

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
    JoinLines,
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
        Transform::JoinLines,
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
            Transform::JoinLines => "join-lines",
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
            Transform::JoinLines => join_lines(input),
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

pub fn guid() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        bytes = fallback_bytes();
    }
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;

    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(36);
    for (i, byte) in bytes.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

// Only reached when the operating system refuses to hand out random bytes.
fn fallback_bytes() -> [u8; 16] {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut hasher = blake3::Hasher::new();
    hasher.update(&nanos.to_le_bytes());
    hasher.update(&COUNTER.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    hasher.update(&std::process::id().to_le_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest.as_bytes()[..16]);
    out
}

pub fn timestamp(unix_ms: i64, offset_minutes: i32) -> String {
    let secs = unix_ms
        .div_euclid(1000)
        .saturating_add(i64::from(offset_minutes) * 60);
    let days = secs.div_euclid(86_400);
    let time = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        time / 3600,
        time % 3600 / 60
    )
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn is_mark(c: char) -> bool {
    canonical_combining_class(c) != 0
        || matches!(c, '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}' | '\u{20d0}'..='\u{20ff}' | '\u{fe20}'..='\u{fe2f}')
}

fn is_apostrophe(c: char) -> bool {
    c == '\'' || c == '\u{2019}'
}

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
fn per_line(input: &str, f: impl Fn(&str) -> String) -> String {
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

fn capitalise(word: &str) -> String {
    let mut chars = word.chars();
    let mut out = String::with_capacity(word.len());
    match chars.next() {
        Some('ß') => out.push_str("Ss"),
        Some(first) => out.extend(first.to_uppercase()),
        None => {}
    }
    out.push_str(&chars.as_str().to_lowercase());
    out
}

fn title_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut word = String::new();
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        let joins_word = c.is_alphanumeric()
            || (is_mark(c) && !word.is_empty())
            || (is_apostrophe(c)
                && !word.is_empty()
                && chars.peek().is_some_and(|n| n.is_alphanumeric()));
        if joins_word {
            word.push(c);
        } else {
            out.push_str(&capitalise(&word));
            word.clear();
            out.push(c);
        }
    }
    out.push_str(&capitalise(&word));
    out
}

fn is_word_end(prev_letter: bool, chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> bool {
    prev_letter
        && !chars
            .peek()
            .is_some_and(|&n| n.is_alphabetic() || is_mark(n))
}

fn push_lower(out: &mut String, c: char, word_end: bool) {
    if c == 'Σ' && word_end {
        out.push('ς');
    } else {
        out.extend(c.to_lowercase());
    }
}

fn sentence_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut capital_next = true;
    for c in input.chars() {
        if c.is_alphabetic() && capital_next {
            out.extend(c.to_uppercase());
            capital_next = false;
        } else {
            out.push(c);
            if matches!(c, '.' | '!' | '?' | '\n' | '\r') {
                capital_next = true;
            }
        }
    }
    out
}

fn invert_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_letter = false;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_lowercase() {
            out.extend(c.to_uppercase());
        } else if c.is_uppercase() {
            let word_end = is_word_end(prev_letter, &mut chars);
            push_lower(&mut out, c, word_end);
        } else {
            out.push(c);
        }
        if c.is_alphabetic() {
            prev_letter = true;
        } else if !is_mark(c) {
            prev_letter = false;
        }
    }
    out
}

fn words(line: &str) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    let mut words = Vec::new();
    let mut current = String::new();
    let mut prev: Option<char> = None;
    for (i, &c) in chars.iter().enumerate() {
        if is_mark(c) {
            if !current.is_empty() {
                current.push(c);
            }
            continue;
        }
        if !c.is_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            prev = None;
            continue;
        }
        if let Some(p) = prev {
            let next = chars[i + 1..].iter().find(|&&n| !is_mark(n));
            let after_lower = p.is_lowercase() && c.is_uppercase();
            let acronym_end =
                p.is_uppercase() && c.is_uppercase() && next.is_some_and(|n| n.is_lowercase());
            if after_lower || acronym_end {
                words.push(std::mem::take(&mut current));
            }
        }
        current.push(c);
        prev = Some(c);
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn join_words(line: &str, separator: char) -> String {
    let lowered: Vec<String> = words(line).iter().map(|w| w.to_lowercase()).collect();
    lowered.join(&separator.to_string())
}

fn camel_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for (i, word) in words(line).iter().enumerate() {
        if i == 0 {
            out.push_str(&word.to_lowercase());
        } else {
            out.push_str(&capitalise(word));
        }
    }
    out
}

fn slug_line(line: &str) -> String {
    let folded: Vec<String> = words(&line.replace(is_apostrophe, ""))
        .iter()
        .map(|word| to_ascii(word).to_lowercase())
        .filter(|word| !word.is_empty())
        .collect();
    folded.join("-")
}

// Letters with no canonical decomposition, plus punctuation that has a plain twin.
const FOLDS: &[(&str, &str)] = &[
    ("Æǽ", "AE"),
    ("æ", "ae"),
    ("Œ", "OE"),
    ("œ", "oe"),
    ("Ĳ", "IJ"),
    ("ĳ", "ij"),
    ("ØǾ", "O"),
    ("øǿ", "o"),
    ("ĐÐ", "D"),
    ("đð", "d"),
    ("Ħ", "H"),
    ("ħ", "h"),
    ("ŁĿ", "L"),
    ("łŀ", "l"),
    ("Ŧ", "T"),
    ("ŧ", "t"),
    ("Ŋ", "N"),
    ("ŋ", "n"),
    ("ı", "i"),
    ("ĸ", "k"),
    ("ſ", "s"),
    ("Þ", "Th"),
    ("þ", "th"),
    ("ß", "ss"),
    ("‘’‚′", "'"),
    ("“”„″", "\""),
    ("‐‑‒–—―−", "-"),
    ("…", "..."),
];

fn to_ascii(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.nfd() {
        if c.is_ascii() {
            out.push(c);
        } else if c.is_whitespace() {
            out.push(' ');
        } else if let Some((_, plain)) = FOLDS.iter().find(|(from, _)| from.contains(c)) {
            out.push_str(plain);
        }
    }
    out
}

// Breaks at either end are dropped: a joined paste that ends in a space or a newline helps nobody.
fn join_lines(input: &str) -> String {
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

fn join_non_empty(input: &str, breaks: usize) -> String {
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

fn sort_lines(input: &str) -> String {
    let (body, trailing) = trailing_break_split(input);
    let mut lines: Vec<&str> = lines_of(body).collect();
    lines.sort_by_cached_key(|line| (line.to_lowercase(), line.to_string()));
    rebuild(&lines, line_ending(input), line_ending(input), trailing)
}

fn unique_lines(input: &str) -> String {
    let (body, trailing) = trailing_break_split(input);
    let mut seen = HashSet::new();
    let lines: Vec<&str> = lines_of(body).filter(|line| seen.insert(*line)).collect();
    rebuild(&lines, line_ending(input), line_ending(input), trailing)
}

const MAX_JSON_DEPTH: usize = 128;

struct JsonWriter<'a> {
    text: &'a str,
    pos: usize,
    out: String,
    pretty: bool,
}

// The error is the byte offset where parsing gave up.
type Parsed = Result<(), usize>;

fn reformat_json(text: &str, pretty: bool) -> Result<String, TransformError> {
    let mut writer = JsonWriter {
        text,
        pos: 0,
        out: String::with_capacity(text.len()),
        pretty,
    };
    match writer.document() {
        Ok(()) => Ok(writer.out),
        Err(at) => Err(position_of(text, at)),
    }
}

fn position_of(text: &str, offset: usize) -> TransformError {
    let before = text.get(..offset).unwrap_or(text);
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().map_or(0, |s| s.chars().count()) + 1;
    TransformError::InvalidJson { line, column }
}

impl JsonWriter<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.pos).copied()
    }

    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn line_break(&mut self, depth: usize) {
        if self.pretty {
            self.out.push('\n');
            self.out.push_str(&" ".repeat(depth * 2));
        }
    }

    fn document(&mut self) -> Parsed {
        self.skip_space();
        self.value(0)?;
        self.skip_space();
        if self.pos < self.text.len() {
            return Err(self.pos);
        }
        Ok(())
    }

    fn value(&mut self, depth: usize) -> Parsed {
        match self.peek() {
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => self.string(),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(b't') => self.literal("true"),
            Some(b'f') => self.literal("false"),
            Some(b'n') => self.literal("null"),
            _ => Err(self.pos),
        }
    }

    fn open(&mut self, depth: usize, bracket: char, close: u8) -> Result<bool, usize> {
        if depth >= MAX_JSON_DEPTH {
            return Err(self.pos);
        }
        self.pos += 1;
        self.out.push(bracket);
        self.skip_space();
        if self.peek() == Some(close) {
            self.pos += 1;
            self.out.push(char::from(close));
            return Ok(false);
        }
        Ok(true)
    }

    fn separator_or_close(&mut self, depth: usize, close: u8) -> Result<bool, usize> {
        self.skip_space();
        match self.peek() {
            Some(b',') => {
                self.pos += 1;
                self.out.push(',');
                self.skip_space();
                Ok(true)
            }
            Some(c) if c == close => {
                self.pos += 1;
                self.line_break(depth);
                self.out.push(char::from(close));
                Ok(false)
            }
            _ => Err(self.pos),
        }
    }

    fn object(&mut self, depth: usize) -> Parsed {
        if !self.open(depth, '{', b'}')? {
            return Ok(());
        }
        loop {
            self.line_break(depth + 1);
            if self.peek() != Some(b'"') {
                return Err(self.pos);
            }
            self.string()?;
            self.skip_space();
            if self.peek() != Some(b':') {
                return Err(self.pos);
            }
            self.pos += 1;
            self.out.push(':');
            if self.pretty {
                self.out.push(' ');
            }
            self.skip_space();
            self.value(depth + 1)?;
            if !self.separator_or_close(depth, b'}')? {
                return Ok(());
            }
        }
    }

    fn array(&mut self, depth: usize) -> Parsed {
        if !self.open(depth, '[', b']')? {
            return Ok(());
        }
        loop {
            self.line_break(depth + 1);
            self.value(depth + 1)?;
            if !self.separator_or_close(depth, b']')? {
                return Ok(());
            }
        }
    }

    fn copy_from(&mut self, start: usize) -> Parsed {
        match self.text.get(start..self.pos) {
            Some(raw) => {
                self.out.push_str(raw);
                Ok(())
            }
            None => Err(start),
        }
    }

    fn string(&mut self) -> Parsed {
        let start = self.pos;
        self.pos += 1;
        loop {
            match self.peek() {
                None => return Err(self.pos),
                Some(b'"') => {
                    self.pos += 1;
                    return self.copy_from(start);
                }
                Some(b'\\') => self.escape()?,
                Some(c) if c < 0x20 => return Err(self.pos),
                Some(_) => self.pos += 1,
            }
        }
    }

    fn escape(&mut self) -> Parsed {
        match self.text.as_bytes().get(self.pos + 1) {
            Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => {
                self.pos += 2;
                Ok(())
            }
            Some(b'u') => {
                let digits = self.text.as_bytes().get(self.pos + 2..self.pos + 6);
                match digits {
                    Some(d) if d.iter().all(u8::is_ascii_hexdigit) => {
                        self.pos += 6;
                        Ok(())
                    }
                    _ => Err(self.pos),
                }
            }
            _ => Err(self.pos),
        }
    }

    fn digits(&mut self) -> Parsed {
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.pos == start {
            Err(self.pos)
        } else {
            Ok(())
        }
    }

    fn number(&mut self) -> Parsed {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => self.digits()?,
            _ => return Err(self.pos),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            self.digits()?;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            self.digits()?;
        }
        self.copy_from(start)
    }

    fn literal(&mut self, word: &str) -> Parsed {
        let rest = self.text.get(self.pos..).unwrap_or("");
        if !rest.starts_with(word) {
            return Err(self.pos);
        }
        self.pos += word.len();
        self.out.push_str(word);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn run(t: Transform, input: &str) -> String {
        t.apply(input).expect("transform should succeed")
    }

    #[test]
    fn upper_expands_sharp_s() {
        assert_eq!(run(Transform::Upper, "straße ok"), "STRASSE OK");
    }

    #[test]
    fn lower_keeps_every_character() {
        assert_eq!(run(Transform::Lower, "HELLO World"), "hello world");
        assert_eq!(run(Transform::Lower, "İstanbul"), "i\u{307}stanbul");
    }

    #[test]
    fn title_capitalises_each_word() {
        assert_eq!(
            run(Transform::Title, "the qUICK brown-fox don't STOP"),
            "The Quick Brown-Fox Don't Stop"
        );
    }

    #[test]
    fn sentence_only_raises_the_target_letter() {
        assert_eq!(
            run(
                Transform::Sentence,
                "hello NASA. i'm on iPhone? ok!\nhttps://x/Y"
            ),
            "Hello NASA. I'm on iPhone? Ok!\nHttps://x/Y"
        );
    }

    #[test]
    fn camel_splits_words_and_case_changes() {
        assert_eq!(
            run(Transform::Camel, "hello world_foo-bar HTTPServer"),
            "helloWorldFooBarHttpServer"
        );
        assert_eq!(
            run(Transform::Camel, "first line\nsecond one"),
            "firstLine\nsecondOne"
        );
        assert_eq!(run(Transform::Camel, "H2O 4K"), "h2o4k");
        assert_eq!(run(Transform::Snake, "H2O 4K fooBar"), "h2o_4k_foo_bar");
    }

    #[test]
    fn words_keep_marks_from_every_script() {
        assert_eq!(run(Transform::Snake, "हिन्दी Test"), "हिन्दी_test");
        assert_eq!(run(Transform::Camel, "हिन्दी test"), "हिन्दीTest");
        assert_eq!(run(Transform::Kebab, "हिन्दी Test"), "हिन्दी-test");
    }

    #[test]
    fn snake_and_kebab() {
        assert_eq!(
            run(Transform::Snake, "Hello World-fooBar"),
            "hello_world_foo_bar"
        );
        assert_eq!(
            run(Transform::Kebab, "Hello World-fooBar"),
            "hello-world-foo-bar"
        );
        assert_eq!(run(Transform::Snake, "a b\n\nc d"), "a_b\n\nc_d");
    }

    #[test]
    fn invert_swaps_case() {
        assert_eq!(run(Transform::Invert, "aBc 12 Dé"), "AbC 12 dÉ");
    }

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
    fn slug_folds_accents_and_drops_punctuation() {
        assert_eq!(
            run(Transform::Slug, "  Crème Brûlée — 100% Great!\nSecond Line"),
            "creme-brulee-100-great\nsecond-line"
        );
        assert_eq!(run(Transform::Slug, "Việt Nam"), "viet-nam");
        assert_eq!(run(Transform::Slug, "Œuvre"), "oeuvre");
        assert_eq!(run(Transform::Slug, "Æsop"), "aesop");
        assert_eq!(run(Transform::Slug, "\u{132}sselmeer"), "ijsselmeer");
        assert_eq!(run(Transform::Slug, "Don't stop"), "dont-stop");
    }

    #[test]
    fn ascii_folds_quotes_dashes_and_accents() {
        assert_eq!(
            run(Transform::Ascii, "Café “quoted” – naïve😀 ß…"),
            "Cafe \"quoted\" - naive ss..."
        );
        assert_eq!(run(Transform::Ascii, "Việt Nam"), "Viet Nam");
        assert_eq!(
            run(Transform::Ascii, "a\u{2005}b\u{2007}c\u{205f}d"),
            "a b c d"
        );
        assert_eq!(run(Transform::Ascii, "Øre Đà łódź þ"), "Ore Da lodz th");
    }

    #[test]
    fn slashes_flip() {
        assert_eq!(run(Transform::ForwardSlashes, "C:\\a\\b/c"), "C:/a/b/c");
        assert_eq!(run(Transform::BackSlashes, "a/b\\c"), "a\\b\\c");
    }

    #[test]
    fn pretty_json_keeps_order_and_numbers() {
        let compact = r#"{"b":1,"a":[1.0,12345678901234567890,{}],"s":"x\u00e9","e":[]}"#;
        let pretty = "{\n  \"b\": 1,\n  \"a\": [\n    1.0,\n    12345678901234567890,\n    {}\n  ],\n  \"s\": \"x\\u00e9\",\n  \"e\": []\n}";
        assert_eq!(run(Transform::PrettyJson, compact), pretty);
        assert_eq!(run(Transform::MinifyJson, pretty), compact);
    }

    #[test]
    fn json_escapes_and_duplicate_keys_survive() {
        let src = r#"{"a":"x\/y\"z","a":2}"#;
        assert_eq!(run(Transform::MinifyJson, src), src);
        assert_eq!(
            run(Transform::PrettyJson, src),
            "{\n  \"a\": \"x\\/y\\\"z\",\n  \"a\": 2\n}"
        );
    }

    #[test]
    fn bad_json_is_an_error() {
        for bad in [
            "",
            "{\"a\":}",
            "[1,]",
            "{\"a\":1} x",
            "01",
            "[1",
            "{'a':1}",
            "\"a\nb\"",
        ] {
            assert!(Transform::PrettyJson.apply(bad).is_err(), "{bad:?}");
            assert!(Transform::MinifyJson.apply(bad).is_err(), "{bad:?}");
        }
        let deep = "[".repeat(100_000);
        assert!(Transform::MinifyJson.apply(&deep).is_err());
    }

    #[test]
    fn json_error_reports_position() {
        let err = Transform::PrettyJson.apply("{\n  \"a\": }").unwrap_err();
        assert_eq!(err, TransformError::InvalidJson { line: 2, column: 8 });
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

    #[test]
    fn combining_marks_stay_with_their_letter() {
        assert_eq!(run(Transform::Title, "e\u{301}cole"), "E\u{301}cole");
        assert_eq!(
            run(Transform::Snake, "cafe\u{301} noir"),
            "cafe\u{301}_noir"
        );
        assert_eq!(run(Transform::Slug, "cafe\u{301} noir"), "cafe-noir");
    }

    #[test]
    fn ids_are_unique() {
        let ids: HashSet<_> = Transform::ALL.iter().map(|t| t.id()).collect();
        assert_eq!(ids.len(), Transform::ALL.len());
        let guids: HashSet<_> = (0..1000).map(|_| guid()).collect();
        assert_eq!(guids.len(), 1000);
    }

    #[test]
    fn guid_is_a_v4_in_lower_case() {
        let g = guid();
        assert_eq!(g.len(), 36);
        assert_eq!(g, g.to_lowercase());
        let parts: Vec<_> = g.split('-').map(str::len).collect();
        assert_eq!(parts, [8, 4, 4, 4, 12]);
        assert_eq!(g.as_bytes()[14], b'4');
        assert!(matches!(g.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
        assert!(g.chars().all(|c| c == '-' || c.is_ascii_hexdigit()));
    }

    #[test]
    fn timestamp_formats_in_the_given_offset() {
        assert_eq!(timestamp(1_798_209_000_000, 0), "2026-12-25 14:30");
        assert_eq!(timestamp(0, 0), "1970-01-01 00:00");
        assert_eq!(timestamp(0, -60), "1969-12-31 23:00");
        assert_eq!(timestamp(1_000_000_000_000, 330), "2001-09-09 07:16");
        let _ = timestamp(i64::MAX, i32::MAX);
        let _ = timestamp(i64::MIN, i32::MIN);
    }
}
