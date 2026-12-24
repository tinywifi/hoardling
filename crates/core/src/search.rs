use crate::Kind;
use crate::store::{Error, ROW_COLUMNS, Row, Store, row_from};
use regex::{Regex, RegexBuilder};
use rusqlite::params_from_iter;
use rusqlite::types::{Value, ValueRef};
use std::borrow::Cow;
use std::fmt;

const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;
// Regex and wildcard scans stop reading a clip here to keep the time bounded.
const SCAN_TEXT_BYTES: usize = 1024 * 1024;
const REGEX_SIZE_LIMIT: usize = 1 << 20;

#[derive(Debug, Clone)]
pub enum Match {
    All,
    Plain(String),
    Wildcard(String),
    Regex(Regex),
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
    pub fn parse(input: &str, now: i64) -> Result<Query, QueryError> {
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
            if !apply_filter(&mut q, token, now)? {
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
    pub fn search(&self, q: &Query, limit: u32) -> Result<Vec<Row>, Error> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut sql = Sql::new(q);
        match &q.matching {
            Match::All => self.run_indexed(sql, limit),
            Match::Plain(text) if text.chars().count() < 3 => {
                sql.short_text(text);
                self.run_indexed(sql, limit)
            }
            Match::Plain(text) => {
                sql.trigram(text);
                self.run_indexed(sql, limit)
            }
            Match::Wildcard(pattern) => {
                let re = wildcard_regex(pattern)?;
                self.scan(sql, limit, &re)
            }
            Match::Regex(re) => self.scan(sql, limit, re),
        }
    }

    fn run_indexed(&self, sql: Sql, limit: u32) -> Result<Vec<Row>, Error> {
        let text = format!(
            "SELECT {ROW_COLUMNS} FROM clips c {} ORDER BY c.seq DESC LIMIT {limit}",
            sql.where_clause()
        );
        let mut stmt = self.conn.prepare_cached(&text)?;
        let rows = stmt.query_map(params_from_iter(sql.values), row_from)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn scan(&self, sql: Sql, limit: u32, re: &Regex) -> Result<Vec<Row>, Error> {
        let text = format!(
            "SELECT {ROW_COLUMNS}, p.data, u.data FROM clips c
             LEFT JOIN formats p ON p.clip_id = c.id AND p.name = 'text/plain'
             LEFT JOIN formats u ON u.clip_id = c.id AND u.name = 'text/uri-list'
             {} ORDER BY c.seq DESC",
            sql.where_clause()
        );
        let mut stmt = self.conn.prepare_cached(&text)?;
        let mut rows = stmt.query(params_from_iter(sql.values))?;
        let mut found = Vec::new();
        while found.len() < limit as usize {
            let Some(r) = rows.next()? else { break };
            let hit = [7, 8].into_iter().any(|i| match r.get_ref(i) {
                Ok(ValueRef::Blob(b)) => re.is_match(&lossy(b)),
                _ => false,
            });
            if hit {
                found.push(row_from(r)?);
            }
        }
        Ok(found)
    }
}

fn lossy(bytes: &[u8]) -> Cow<'_, str> {
    String::from_utf8_lossy(&bytes[..bytes.len().min(SCAN_TEXT_BYTES)])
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
        let phrase = format!("\"{}\"", text.replace('"', "\"\""));
        let n = self.bind(phrase.into());
        self.conds.push(format!(
            "c.id IN (SELECT rowid FROM clip_text WHERE clip_text MATCH ?{n})"
        ));
    }

    // LIKE only folds ASCII case, so the upper and lower forms are both tried.
    fn short_text(&mut self, text: &str) {
        let lower = self.bind(format!("%{}%", like_escape(&text.to_lowercase())).into());
        let upper = self.bind(format!("%{}%", like_escape(&text.to_uppercase())).into());
        self.conds.push(format!(
            "EXISTS (SELECT 1 FROM formats f WHERE f.clip_id = c.id
               AND f.name IN ('text/plain', 'text/uri-list')
               AND (CAST(f.data AS TEXT) LIKE ?{lower} ESCAPE '\\'
                 OR CAST(f.data AS TEXT) LIKE ?{upper} ESCAPE '\\'))"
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
fn apply_filter(q: &mut Query, token: &str, now: i64) -> Result<bool, QueryError> {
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
        "since" => q.after = Some(parse_time(value, now, false).ok_or_else(bad)?),
        "until" => q.before = Some(parse_time(value, now, true).ok_or_else(bad)?),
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

// A span like 3d counts back from now. A date is read as UTC; `until` includes
// the whole day, so it means the start of the next one.
fn parse_time(v: &str, now: i64, end_of_day: bool) -> Option<i64> {
    if let Some(ms) = parse_span(v) {
        return Some(now.saturating_sub(ms));
    }
    let day_start = parse_date(v)?;
    Some(if end_of_day {
        day_start + DAY_MS
    } else {
        day_start
    })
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

fn parse_date(v: &str) -> Option<i64> {
    let mut parts = v.split('-');
    let y: i64 = parts.next()?.parse().ok()?;
    let m: i64 = parts.next()?.parse().ok()?;
    let d: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m) {
        return None;
    }
    Some(days_from_civil(y, m, d) * DAY_MS)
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
            .build()
            .map_err(QueryError::Regex)?;
        return Ok(Match::Regex(re));
    }
    let text = rest.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.split(' ').any(is_wildcard_word) {
        wildcard_regex(&text)?;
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

fn wildcard_regex(pattern: &str) -> Result<Regex, QueryError> {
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
    RegexBuilder::new(&re)
        .case_insensitive(true)
        .dot_matches_new_line(true)
        .size_limit(REGEX_SIZE_LIMIT)
        .build()
        .map_err(QueryError::Regex)
}
