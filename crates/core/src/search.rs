use crate::Kind;
use crate::store::{
    Error, INDEXED_TEXT_BYTES, ROW_COLUMNS, Row, Store, is_damage, may_be_the_index, row_from,
};
use regex::{Regex, RegexBuilder};
use regex_automata::{Input, meta, util::syntax};
use rusqlite::MAIN_DB;
use rusqlite::params_from_iter;
use rusqlite::types::Value;
use std::borrow::Cow;
use std::fmt;
use std::time::{Duration, Instant};

const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;
// Every search reads this much of a clip, the same as the trigram index, so a
// word is found or missed the same way whatever its length.
const SCAN_TEXT_BYTES: usize = INDEXED_TEXT_BYTES;
// The longest character, so `$` and `\b` at the end of the searched part can
// see what follows it.
const CONTEXT_BYTES: usize = 4;
const FIRST_LOOK_BYTES: usize = 4 * 1024;
const LOOK_GROWTH: usize = 8;
const REGEX_SIZE_LIMIT: usize = 256 * 1024;
const REGEX_CACHE_LIMIT: usize = 2 * 1024 * 1024;
pub(crate) const DEFAULT_SEARCH_BUDGET: Duration = Duration::from_millis(100);

#[derive(Debug, Clone)]
pub enum Match {
    All,
    Plain(String),
    Wildcard(String),
    /// Always searched ignoring case, whatever the regex was built with.
    Regex(Regex),
}

#[derive(Debug, Clone)]
pub struct Found {
    pub rows: Vec<Row>,
    /// A match may be missing: the time budget ran out, a clip could not be
    /// read, or one that did not match has text past the 256 KiB that is
    /// searched.
    pub cut_short: bool,
}

#[derive(Debug, Clone)]
pub struct Query {
    pub matching: Match,
    pub kind: Option<Kind>,
    pub app: Option<String>,
    pub after: Option<i64>,
    pub before: Option<i64>,
}

#[derive(Debug)]
pub enum QueryError {
    Regex(regex::Error),
    Filter { name: String, value: String },
}

impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            QueryError::Regex(e) => write!(f, "bad pattern: {e}"),
            QueryError::Filter { name, value } => write!(f, "bad value for {name}: {value}"),
        }
    }
}

impl std::error::Error for QueryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            QueryError::Regex(e) => Some(e),
            QueryError::Filter { .. } => None,
        }
    }
}

impl Query {
    /// `utc_offset_minutes` is the user's offset east of UTC; dates and `today`
    /// start at the user's midnight. It is applied to every date, so one on the
    /// other side of a clock change starts up to an hour off.
    pub fn parse(input: &str, now: i64, utc_offset_minutes: i32) -> Result<Query, QueryError> {
        let zone = Zone {
            now,
            offset_ms: i64::from(utc_offset_minutes) * 60_000,
        };
        let mut q = Query {
            matching: Match::All,
            kind: None,
            app: None,
            after: None,
            before: None,
        };
        let mut rest = String::new();
        let mut prev_end = 0;
        for (start, end) in token_spans(input) {
            let token = &input[start..end];
            if !apply_filter(&mut q, token, zone)? {
                if !rest.is_empty() {
                    rest.push_str(&input[prev_end..start]);
                }
                rest.push_str(token);
            }
            prev_end = end;
        }
        q.matching = parse_match(&rest)?;
        Ok(q)
    }
}

impl Store {
    /// Newest first. Only the first 256 KiB of a clip's text is searched, and
    /// patterns stop after the search budget; `search_report` tells when either
    /// may have cost a match.
    pub fn search(&self, q: &Query, limit: u32) -> Result<Vec<Row>, Error> {
        Ok(self.search_report(q, limit)?.rows)
    }

    pub fn set_search_budget(&mut self, budget: Duration) {
        self.search_budget = budget;
    }

    /// Like `search`, with the same 256 KiB limit on the text of each clip, but
    /// says when a match may be missing because of that limit or the budget.
    pub fn search_report(&self, q: &Query, limit: u32) -> Result<Found, Error> {
        let indexed = |rows| Found {
            rows,
            cut_short: false,
        };
        if limit == 0 {
            return Ok(indexed(Vec::new()));
        }
        match &q.matching {
            Match::All => Ok(indexed(self.run_indexed(Sql::new(q), limit)?)),
            Match::Plain(text) => {
                // FTS5 reads a phrase only up to a NUL, and then reports an error.
                let fits = text.chars().count() >= 3 && !text.contains('\0');
                if fits && self.index_is_whole()? {
                    match self.search_index(q, text, limit) {
                        Err(e) if may_be_the_index(&e) => self.check_index(text),
                        found => return Ok(found?),
                    }
                }
                let re = scan_regex(&regex::escape(text), false)?;
                self.scan(q, limit, &re)
            }
            Match::Wildcard(pattern) => {
                let re = scan_regex(&wildcard_pattern(pattern), true)?;
                self.scan(q, limit, &re)
            }
            Match::Regex(re) => {
                let re = scan_regex(re.as_str(), false)?;
                self.scan(q, limit, &re)
            }
        }
    }

    #[doc(hidden)]
    pub fn explain_scan(&self, q: &Query) -> Result<Vec<String>, Error> {
        let (sql, values) = scan_sql(q, i64::MIN, i64::MAX);
        let mut stmt = self.conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
        let rows = stmt.query_map(params_from_iter(values), |r| r.get(3))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn run_indexed(&self, sql: Sql, limit: u32) -> rusqlite::Result<Vec<Row>> {
        let text = format!(
            "SELECT {ROW_COLUMNS} FROM clips c {} ORDER BY c.seq DESC LIMIT {limit}",
            sql.where_clause()
        );
        let mut stmt = self.conn.prepare_cached(&text)?;
        let rows = stmt.query_map(params_from_iter(sql.values), row_from)?;
        rows.collect()
    }

    // After a search by the index has failed on something damaged: finds out
    // whether that was the index, by asking for nothing but what is in it. The
    // caller scans the clips instead, so no error here may stop the search. The
    // file can be locked or read-only, or the disk full.
    fn check_index(&self, text: &str) {
        let alone = self.conn.query_row(
            "SELECT count(*) FROM clip_text WHERE clip_text MATCH ?1",
            [phrase(text)],
            |_| Ok(()),
        );
        if let Err(e) = alone {
            let _ = self.note_index_damage(e);
        }
    }

    fn search_index(&self, q: &Query, text: &str, limit: u32) -> rusqlite::Result<Found> {
        let mut sql = Sql::new(q);
        sql.trigram(text);
        let rows = self.run_indexed(sql, limit)?;
        let cut_short =
            self.index_has_gaps()? || self.long_text_missed(Sql::new(q), limit, &rows)?;
        Ok(Found { rows, cut_short })
    }

    // Whether the search passed over a clip with more text than the index holds.
    fn long_text_missed(&self, mut sql: Sql, limit: u32, rows: &[Row]) -> rusqlite::Result<bool> {
        sql.conds.push(
            "length(f.data) > 262144 AND f.name IN ('text/plain', 'text/uri-list')".to_string(),
        );
        let text = format!(
            "SELECT c.seq FROM formats f INDEXED BY formats_long
             CROSS JOIN clips c ON c.id = f.clip_id {}",
            sql.where_clause()
        );
        // A full list stopped at its last row, so older clips do not count.
        let oldest = match rows.last() {
            Some(last) if rows.len() == limit as usize => last.seq,
            _ => i64::MIN,
        };
        let mut stmt = self.conn.prepare_cached(&text)?;
        let mut long = stmt.query(params_from_iter(sql.values))?;
        while let Some(r) = long.next()? {
            let seq: i64 = r.get(0)?;
            if seq > oldest && rows.iter().all(|row| row.seq != seq) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn scan(&self, q: &Query, limit: u32, re: &meta::Regex) -> Result<Found, Error> {
        let mut scan = Scan {
            re,
            started: Instant::now(),
            limit: limit as usize,
            below: i64::MAX,
            found: Found {
                rows: Vec::new(),
                cut_short: false,
            },
        };
        let mut done = self.scan_between(q, i64::MIN, i64::MAX, &mut scan);
        // A statement ends at a row that cannot be read, so from there on each
        // clip gets one of its own. The next `seq` comes from an index.
        // shortcut: that is slower, so fewer clips fit into the budget. Worth
        // more work if people keep using damaged histories.
        while matches!(&done, Err(e) if is_damage(e)) {
            scan.found.cut_short = true;
            let next = self
                .conn
                .prepare_cached("SELECT MAX(seq) FROM clips WHERE seq < ?1")?
                .query_row([scan.below], |r| r.get::<_, Option<i64>>(0));
            match next {
                Ok(Some(seq))
                    if scan.found.rows.len() < scan.limit
                        && scan.started.elapsed() <= self.search_budget =>
                {
                    scan.below = seq;
                    let one = self.scan_between(q, seq, seq, &mut scan);
                    if one.as_ref().is_err_and(|e| !is_damage(e)) {
                        done = one;
                    }
                }
                Err(e) if !is_damage(&e) => done = Err(e),
                _ => done = Ok(()),
            }
        }
        done?;
        Ok(scan.found)
    }

    // Looks at the clips from `newest` down to `oldest`.
    fn scan_between(
        &self,
        q: &Query,
        oldest: i64,
        newest: i64,
        scan: &mut Scan<'_>,
    ) -> rusqlite::Result<()> {
        let (sql, values) = scan_sql(q, oldest, newest);
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let mut rows = stmt.query(params_from_iter(values))?;
        let mut head = Vec::new();
        while scan.found.rows.len() < scan.limit {
            let Some(r) = rows.next()? else { break };
            if scan.started.elapsed() > self.search_budget {
                scan.found.cut_short = true;
                break;
            }
            scan.below = r.get(1)?;
            let mut hit = false;
            let mut unsure = false;
            for column in [7, 8] {
                let Some(format_id) = r.get::<_, Option<i64>>(column)? else {
                    continue;
                };
                if self.read_head(format_id, &mut head).is_err() {
                    unsure = true;
                    continue;
                }
                let (text, end) = searched_part(&head);
                let time_left = self.search_budget.saturating_sub(scan.started.elapsed());
                match matches_in(scan.re, &text, end, time_left) {
                    Some(true) => {
                        hit = true;
                        break;
                    }
                    Some(false) => unsure |= head.len() > SCAN_TEXT_BYTES,
                    None => unsure = true,
                }
            }
            match hit.then(|| row_from(r)) {
                Some(Ok(row)) => scan.found.rows.push(row),
                Some(Err(_)) => scan.found.cut_short = true,
                None => scan.found.cut_short |= unsure,
            }
        }
        Ok(())
    }

    // Incremental blob reads touch only the pages of the first bytes, however
    // large the clip is.
    pub(crate) fn read_head(&self, format_id: i64, buf: &mut Vec<u8>) -> rusqlite::Result<()> {
        let blob = self
            .conn
            .blob_open(MAIN_DB, "formats", "data", format_id, true)?;
        let n = blob.size().max(0) as usize;
        buf.resize(n.min(SCAN_TEXT_BYTES + CONTEXT_BYTES), 0);
        blob.read_at_exact(buf, 0)
    }
}

struct Scan<'a> {
    re: &'a meta::Regex,
    started: Instant,
    limit: usize,
    // The `seq` of the last clip that was looked at.
    below: i64,
    found: Found,
}

fn scan_sql(q: &Query, oldest: i64, newest: i64) -> (String, Vec<Value>) {
    let mut sql = Sql::new(q);
    let (from, to) = (sql.bind(oldest.into()), sql.bind(newest.into()));
    sql.conds.push(format!("c.seq BETWEEN ?{from} AND ?{to}"));
    let text = format!(
        "SELECT {ROW_COLUMNS}, p.id, u.id FROM clips c
         LEFT JOIN formats p ON p.clip_id = c.id AND p.name = 'text/plain'
         LEFT JOIN formats u ON u.clip_id = c.id AND u.name = 'text/uri-list'
         {} ORDER BY c.seq DESC",
        sql.where_clause()
    );
    (text, sql.values)
}

// The text of a clip and where the searched part of it ends.
fn searched_part(head: &[u8]) -> (Cow<'_, str>, usize) {
    let mut cut = head.len().min(SCAN_TEXT_BYTES);
    // Step back to the start of a character that lies across the cut.
    while cut < head.len() && cut > SCAN_TEXT_BYTES - 3 && head[cut] & 0xc0 == 0x80 {
        cut -= 1;
    }
    let mut text = String::from_utf8_lossy(&head[..cut]);
    let end = text.len();
    if cut < head.len() {
        text.to_mut()
            .push_str(&String::from_utf8_lossy(&head[cut..]));
    }
    (text, end)
}

// Whether there is a match in `text[..end]`, with anchors and word boundaries
// judged on all of `text`. None means that would take longer than `time_left`.
//
// A regex call cannot be interrupted, so the first ones look only at the start
// of the text and show how fast this pattern is before a call on all of it.
// shortcut: a clip that starts easy and turns hard can still overrun the budget.
// 40 KiB of spaces and then 216 KiB of random letters took 3.8 s for
// `[a-f]*a[a-f]{3000}z`. Worth fixing if a pattern people type does this.
fn matches_in(re: &meta::Regex, text: &str, end: usize, time_left: Duration) -> Option<bool> {
    let started = Instant::now();
    let mut look = FIRST_LOOK_BYTES;
    loop {
        let to = text.floor_char_boundary(look.min(end));
        let began = Instant::now();
        if re.is_match(Input::new(text).range(..to)) {
            return Some(true);
        }
        if to == end {
            return Some(false);
        }
        look *= LOOK_GROWTH;
        let next = began.elapsed().mul_f64(look.min(end) as f64 / to as f64);
        if started.elapsed() + next > time_left {
            return None;
        }
    }
}

struct Sql {
    conds: Vec<String>,
    values: Vec<Value>,
}

impl Sql {
    fn new(q: &Query) -> Sql {
        let mut sql = Sql {
            conds: Vec::new(),
            values: Vec::new(),
        };
        if let Some(kind) = q.kind {
            let n = sql.bind((kind as u8).into());
            sql.conds.push(format!("c.kind = ?{n}"));
        }
        if let Some(app) = &q.app {
            let n = sql.bind(format!("%{}%", like_escape(app)).into());
            sql.conds
                .push(format!("c.source_app LIKE ?{n} ESCAPE '\\'"));
        }
        if let Some(after) = q.after {
            let n = sql.bind(after.into());
            sql.conds.push(format!("c.used_at >= ?{n}"));
        }
        if let Some(before) = q.before {
            let n = sql.bind(before.into());
            sql.conds.push(format!("c.used_at < ?{n}"));
        }
        sql
    }

    fn bind(&mut self, v: Value) -> usize {
        self.values.push(v);
        self.values.len()
    }

    fn trigram(&mut self, text: &str) {
        let n = self.bind(phrase(text).into());
        self.conds.push(format!(
            "c.id IN (SELECT rowid FROM clip_text WHERE clip_text MATCH ?{n})"
        ));
    }

    fn where_clause(&self) -> String {
        if self.conds.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", self.conds.join(" AND "))
        }
    }
}

fn phrase(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

fn like_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn token_spans(input: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = None;
    for (i, c) in input.char_indices() {
        match (c.is_whitespace(), start) {
            (false, None) => start = Some(i),
            (true, Some(s)) => {
                spans.push((s, i));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        spans.push((s, input.len()));
    }
    spans
}

// Returns false when the token is not a filter, so it is searched as text.
fn apply_filter(q: &mut Query, token: &str, zone: Zone) -> Result<bool, QueryError> {
    let Some((name, value)) = token.split_once(':') else {
        return Ok(false);
    };
    if value.is_empty() {
        return Ok(false);
    }
    let bad = || QueryError::Filter {
        name: name.to_string(),
        value: value.to_string(),
    };
    match name.to_ascii_lowercase().as_str() {
        "kind" => q.kind = Some(parse_kind(value).ok_or_else(bad)?),
        "app" => q.app = Some(value.to_string()),
        "since" => q.after = Some(parse_time(value, zone, false).ok_or_else(bad)?),
        "until" => q.before = Some(parse_time(value, zone, true).ok_or_else(bad)?),
        _ => return Ok(false),
    }
    Ok(true)
}

fn parse_kind(v: &str) -> Option<Kind> {
    match v.to_ascii_lowercase().as_str() {
        "text" => Some(Kind::Text),
        "image" => Some(Kind::Image),
        "files" | "file" => Some(Kind::Files),
        "other" => Some(Kind::Other),
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct Zone {
    now: i64,
    offset_ms: i64,
}

impl Zone {
    fn day_start(self, day: i64) -> i64 {
        day * DAY_MS - self.offset_ms
    }

    fn today(self) -> i64 {
        (self.now + self.offset_ms).div_euclid(DAY_MS)
    }
}

// A span like 3d counts back from now. A date or `today` is read in the user's
// zone; `until` includes the whole day, so it means the start of the next one.
fn parse_time(v: &str, zone: Zone, end_of_day: bool) -> Option<i64> {
    if let Some(ms) = parse_span(v) {
        return Some(zone.now.saturating_sub(ms));
    }
    let day = match v.to_ascii_lowercase().as_str() {
        "today" => zone.today(),
        "yesterday" => zone.today() - 1,
        _ => parse_date(v)?,
    };
    Some(zone.day_start(day + i64::from(end_of_day)))
}

fn parse_span(v: &str) -> Option<i64> {
    let unit = match v.chars().last()? {
        'h' => HOUR_MS,
        'd' => DAY_MS,
        'w' => 7 * DAY_MS,
        _ => return None,
    };
    let n: i64 = v[..v.len() - 1].parse().ok()?;
    n.checked_mul(unit).filter(|ms| *ms >= 0)
}

// Days since 1970-01-01.
fn parse_date(v: &str) -> Option<i64> {
    let mut parts = v.split('-');
    let y: i64 = parts.next()?.parse().ok()?;
    let m: i64 = parts.next()?.parse().ok()?;
    let d: i64 = parts.next()?.parse().ok()?;
    let year_ok = (1..=9999).contains(&y);
    if parts.next().is_some() || !year_ok || !(1..=12).contains(&m) {
        return None;
    }
    if d < 1 || d > days_in_month(y, m) {
        return None;
    }
    Some(days_from_civil(y, m, d))
}

fn days_in_month(y: i64, m: i64) -> i64 {
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    match m {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn parse_match(rest: &str) -> Result<Match, QueryError> {
    let rest = rest.trim();
    if rest.is_empty() {
        return Ok(Match::All);
    }
    if rest.len() > 2 && rest.starts_with('/') && rest.ends_with('/') {
        let re = RegexBuilder::new(&rest[1..rest.len() - 1])
            .case_insensitive(true)
            .size_limit(REGEX_SIZE_LIMIT)
            .dfa_size_limit(REGEX_CACHE_LIMIT)
            .build()
            .map_err(QueryError::Regex)?;
        return Ok(Match::Regex(re));
    }
    let text = rest.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.split(' ').any(is_wildcard_word) {
        scan_regex(&wildcard_pattern(&text), true)?;
        return Ok(Match::Wildcard(text));
    }
    Ok(Match::Plain(text.replace("\\*", "*").replace("\\?", "?")))
}

// A bare `*` or `?` has nothing around it to stand in for, so it stays literal.
fn is_wildcard_word(word: &str) -> bool {
    let mut has_wildcard = false;
    let mut has_other = false;
    let mut chars = word.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                chars.next();
                has_other = true;
            }
            '*' | '?' => has_wildcard = true,
            _ => has_other = true,
        }
    }
    has_wildcard && has_other
}

fn wildcard_pattern(pattern: &str) -> String {
    let mut re = String::new();
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let lit = match chars.peek().copied() {
                    Some(l @ ('*' | '?')) => {
                        chars.next();
                        l
                    }
                    _ => '\\',
                };
                re.push_str(&regex::escape(&lit.to_string()));
            }
            '*' => re.push_str(".*"),
            '?' => re.push('.'),
            c => re.push_str(&regex::escape(&c.to_string())),
        }
    }
    re
}

fn scan_regex(pattern: &str, dot_matches_newline: bool) -> Result<meta::Regex, QueryError> {
    let syntax = syntax::Config::new()
        .case_insensitive(true)
        .dot_matches_new_line(dot_matches_newline);
    let limits = meta::Config::new()
        .nfa_size_limit(Some(REGEX_SIZE_LIMIT))
        .hybrid_cache_capacity(REGEX_CACHE_LIMIT);
    meta::Builder::new()
        .syntax(syntax)
        .configure(limits)
        .build(pattern)
        .map_err(|e| {
            QueryError::Regex(match e.size_limit() {
                Some(limit) => regex::Error::CompiledTooBig(limit),
                None => regex::Error::Syntax(e.to_string()),
            })
        })
}
