use std::borrow::Cow;
use std::fmt;
use std::ops::Range;
use std::time::{Duration, Instant};

use regex_automata::util::syntax;
use serde::{Deserialize, Serialize};

use crate::Capture;
use crate::bounded::{self, Clock, Exceeded, Replacer};

const SCAN_LIMIT: usize = 256 * 1024;
/// For all patterns together, however long the text is.
const TIME_LIMIT: Duration = Duration::from_millis(100);

/// Where a copy came from. Titles and addresses are private, so `Debug` hides them.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Source {
    pub program: Option<String>,
    /// The full path on Windows, the bundle identifier on macOS.
    pub path: Option<String>,
    pub window_title: Option<String>,
    pub page_address: Option<String>,
    /// The program or the title was taken from the window in front, because the
    /// owner of the clipboard could not tell it.
    pub guessed: bool,
}

impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hidden = |text: &Option<String>| text.as_ref().map(|_| "hidden");
        f.debug_struct("Source")
            .field("program", &self.program)
            .field("path", &self.path)
            .field("window_title", &hidden(&self.window_title))
            .field("page_address", &hidden(&self.page_address))
            .field("guessed", &self.guessed)
            .finish()
    }
}

/// Everywhere but in patterns, `*` and `?` stand for any letters and case does not matter.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuleSpec {
    /// Names of apps, or full paths if they contain a slash. On macOS an app also
    /// goes by its bundle identifier.
    pub skip_apps: Vec<String>,
    pub only_apps: Vec<String>,
    /// Found anywhere in the title.
    pub skip_windows: Vec<String>,
    /// Found anywhere in the address.
    pub skip_pages: Vec<String>,
    pub skip_patterns: Vec<PatternSpec>,
    /// The first one for an app is used.
    pub app_formats: Vec<AppFormats>,
    /// The first one that fits a copy is used.
    pub file_rules: Vec<FileRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatternSpec {
    /// A regular expression. The line break at the end of a copy is not looked
    /// at, so that `$` fits in front of it.
    pub pattern: String,
    #[serde(default)]
    pub app: Option<String>,
}

/// Which formats to keep, by their names in `Format`, such as `text/html` or
/// `win:*`. With both lists filled, `only` is used.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppFormats {
    pub app: String,
    pub only: Vec<String>,
    pub without: Vec<String>,
}

/// Puts copies into a group. With an app and a pattern, both have to fit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileRule {
    pub app: Option<String>,
    pub pattern: Option<String>,
    /// The outermost group comes first.
    pub group: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleError {
    BadPattern { pattern: String, reason: String },
}

impl fmt::Display for RuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RuleError::BadPattern { pattern, reason } => {
                write!(f, "pattern `{pattern}` cannot be used: {reason}")
            }
        }
    }
}

impl std::error::Error for RuleError {}

/// A rule that is allowed but will never match anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadRule {
    pub rule: String,
    pub reason: DeadReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeadReason {
    /// A path that lacks its beginning, such as `Apps\notes.exe`.
    NotAFullPath,
    /// A path that ends in a slash, which no program does.
    Folder,
    /// macOS gives the identifier of an app and not its path.
    NoPathsOnMac,
    /// There is no text that the pattern fits.
    Pattern,
}

/// What to read of a copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wanted {
    Nothing { rule: String },
    All,
    Only(Vec<String>),
    Without(Vec<String>),
}

impl Wanted {
    /// `format` is the name it would have in `Format`.
    pub fn takes(&self, format: &str) -> bool {
        let format = letters(format);
        let listed = |list: &[String]| list.iter().any(|f| glob_match(&letters(f), &format));
        match self {
            Wanted::Nothing { .. } => false,
            Wanted::All => true,
            Wanted::Only(list) => listed(list),
            Wanted::Without(list) => !listed(list),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Yes,
    No {
        rule: String,
    },
    /// The pattern took too long. The copy must not be saved, since it may be
    /// one that the pattern is there to keep out.
    Stopped {
        rule: String,
    },
}

/// A rule that applies to a copy, and what it found there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Matched {
    /// As it was written. All of them, separated by commas, for `only_apps`.
    pub rule: String,
    pub effect: RuleEffect,
    pub part: RulePart,
    /// The program or title that the rule looked at may be the wrong one.
    pub guessed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleEffect {
    LeaveOut,
    ChooseFormats,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RulePart {
    Program,
    Path,
    /// The app is not one of those in `only_apps`.
    OtherApp,
    Title,
    Address,
    /// Bytes of the plain text, or of what is left of it after replacing invalid UTF-8.
    Text(Range<usize>),
    /// The pattern took too long. It leaves a copy out all the same, but files nothing.
    Stopped,
}

#[derive(Debug)]
pub struct Rules {
    skip_apps: Vec<AppName>,
    only_apps: Vec<AppName>,
    skip_windows: Vec<Phrase>,
    skip_pages: Vec<Phrase>,
    patterns: Vec<Pattern>,
    app_formats: Vec<(AppName, Wanted)>,
    file_rules: Vec<(Test, Vec<String>)>,
    time: Duration,
    dead: Vec<DeadRule>,
}

#[derive(Debug)]
struct Pattern {
    rule: String,
    regex: bounded::Pattern,
    app: Option<AppName>,
}

impl Pattern {
    fn new(spec: &PatternSpec, dead: &mut Vec<DeadRule>) -> Result<Option<Pattern>, RuleError> {
        if spec.pattern.trim().is_empty() {
            return Ok(None);
        }
        // `R` lets `^` and `$` see the line ends of Windows. The second try is
        // for a reason that shows the pattern as it was written.
        let regex = bounded::Pattern::new(&format!("(?R){}", spec.pattern))
            .or_else(|_| bounded::Pattern::new(&spec.pattern))
            .map_err(|reason| RuleError::BadPattern {
                pattern: spec.pattern.clone(),
                reason,
            })?;
        if fits_nothing(&spec.pattern) {
            dead.push(DeadRule {
                rule: spec.pattern.clone(),
                reason: DeadReason::Pattern,
            });
        }
        Ok(Some(Pattern {
            rule: spec.pattern.clone(),
            regex,
            app: spec.app.as_deref().and_then(|a| AppName::new(a, dead)),
        }))
    }

    fn fits(&self, text: &str, s: &Source, clock: &mut Clock) -> Result<bool, Exceeded> {
        let for_app = self.app.as_ref().is_none_or(|app| app.find(s).is_some());
        Ok(for_app && self.regex.is_match(text, clock)?)
    }

    fn explain(
        &self,
        text: &str,
        s: &Source,
        effect: RuleEffect,
        time: Duration,
    ) -> Option<Matched> {
        let mut clock = Clock::until(Instant::now() + time);
        let part = match self.fits(text, s, &mut clock) {
            Ok(false) => return None,
            Ok(true) => RulePart::Text(self.place(text, time).unwrap_or(0..text.len())),
            Err(Exceeded) => RulePart::Stopped,
        };
        Some(Matched {
            rule: self.rule.clone(),
            effect,
            part,
            guessed: s.guessed && self.app.is_some(),
        })
    }

    // The matcher tells only whether there is a match, but it can replace one, so
    // the place is found by putting a mark on either side.
    fn place(&self, text: &str, time: Duration) -> Option<Range<usize>> {
        let mark = ('\u{e000}'..='\u{f8ff}').find(|&c| !text.contains(c))?;
        let mut clock = Clock::until(Instant::now() + time);
        let marks = Replacer::new(&format!("(?R){}", self.rule), &format!("{mark}$0{mark}"));
        let marked = marks.ok()?.replace_all(text, usize::MAX, &mut clock).ok()?;
        let start = marked.find(mark)?;
        let len = marked[start + mark.len_utf8()..].find(mark)?;
        Some(start..start + len)
    }
}

/// What a file rule goes by.
#[derive(Debug)]
enum Test {
    App(AppName),
    Pattern(Pattern),
}

impl Test {
    fn new(spec: &FileRule, dead: &mut Vec<DeadRule>) -> Result<Option<Test>, RuleError> {
        let pattern = PatternSpec {
            pattern: spec.pattern.clone().unwrap_or_default(),
            app: spec.app.clone(),
        };
        if let Some(pattern) = Pattern::new(&pattern, dead)? {
            return Ok(Some(Test::Pattern(pattern)));
        }
        let app = spec.app.as_deref().and_then(|a| AppName::new(a, dead));
        Ok(app.map(Test::App))
    }

    fn fits(&self, text: Option<&str>, s: &Source, clock: &mut Clock) -> bool {
        match self {
            Test::App(app) => app.find(s).is_some(),
            Test::Pattern(pattern) => {
                text.is_some_and(|text| pattern.fits(text, s, clock) == Ok(true))
            }
        }
    }

    fn explain(&self, text: Option<&str>, s: &Source, time: Duration) -> Option<Matched> {
        match self {
            Test::App(app) => app.matched(s, RuleEffect::File),
            Test::Pattern(pattern) => pattern.explain(text?, s, RuleEffect::File, time),
        }
    }
}

fn fits_nothing(pattern: &str) -> bool {
    syntax::parse(pattern).is_ok_and(|p| p.properties().minimum_len().is_none())
}

#[derive(Debug)]
struct AppName {
    rule: String,
    glob: Vec<char>,
    glob_exe: Option<Vec<char>>,
    is_path: bool,
}

impl AppName {
    fn new(text: &str, dead: &mut Vec<DeadRule>) -> Option<AppName> {
        let rule = text.trim();
        // Explorer's "Copy as path" puts quotes around it.
        let name = rule.trim_matches('"').trim();
        if name.is_empty() {
            return None;
        }
        let is_path = name.contains(['\\', '/']);
        let glob = if is_path {
            if let Some(reason) = why_no_path_fits(name) {
                let rule = rule.to_string();
                dead.push(DeadRule { rule, reason });
            }
            path_letters(name)
        } else {
            letters(name)
        };
        let glob_exe = (!glob.ends_with(&['.', 'e', 'x', 'e']))
            .then(|| glob.iter().copied().chain(".exe".chars()).collect());
        Some(AppName {
            rule: rule.to_string(),
            glob,
            glob_exe,
            is_path,
        })
    }

    fn find(&self, s: &Source) -> Option<RulePart> {
        let program = s.program.as_deref().map(str::trim);
        let path = s.path.as_deref().map(str::trim);
        if self.is_path {
            return self.matches(&path_letters(path?)).then_some(RulePart::Path);
        }
        if program.is_some_and(|p| self.matches(&letters(p))) {
            return Some(RulePart::Program);
        }
        // A bundle identifier is a name too.
        path.filter(|p| !p.contains(['\\', '/']))
            .is_some_and(|p| self.matches(&letters(p)))
            .then_some(RulePart::Path)
    }

    fn matched(&self, s: &Source, effect: RuleEffect) -> Option<Matched> {
        Some(Matched {
            part: self.find(s)?,
            rule: self.rule.clone(),
            effect,
            guessed: s.guessed,
        })
    }

    fn matches(&self, name: &[char]) -> bool {
        if glob_match(&self.glob, name) {
            return true;
        }
        let windows_name = name.ends_with(&['.', 'e', 'x', 'e']);
        match &self.glob_exe {
            Some(glob) if windows_name => glob_match(glob, name),
            _ => false,
        }
    }
}

fn why_no_path_fits(rule: &str) -> Option<DeadReason> {
    let is_slash = |c| c == '\\' || c == '/';
    let start_fits = |start: &[fn(char) -> bool]| {
        let known = rule.chars().take_while(|&c| c != '*');
        known.zip(start).all(|(c, fits)| c == '?' || fits(c))
    };
    if cfg!(target_os = "macos") {
        Some(DeadReason::NoPathsOnMac)
    } else if !start_fits(&[|c| c.is_ascii_alphabetic(), |c| c == ':', is_slash])
        && !start_fits(&[is_slash, is_slash])
    {
        Some(DeadReason::NotAFullPath)
    } else {
        rule.ends_with(is_slash).then_some(DeadReason::Folder)
    }
}

/// Words that may stand anywhere in a title or an address.
#[derive(Debug)]
struct Phrase {
    rule: String,
    glob: Vec<char>,
}

impl Phrase {
    fn new(text: &str) -> Option<Phrase> {
        let rule = text.trim();
        (!rule.is_empty()).then(|| Phrase {
            rule: rule.to_string(),
            glob: letters(&format!("*{rule}*")),
        })
    }
}

fn phrases(list: &[String]) -> Vec<Phrase> {
    list.iter().filter_map(|s| Phrase::new(s)).collect()
}

fn find_phrases(
    phrases: &[Phrase],
    text: Option<&str>,
    part: RulePart,
) -> impl Iterator<Item = (String, RulePart)> {
    let text = text.map(letters);
    phrases.iter().filter_map(move |phrase| {
        let found = glob_match(&phrase.glob, text.as_ref()?);
        found.then(|| (phrase.rule.clone(), part.clone()))
    })
}

// Edge has a zero-width space in its window titles, and some apps use spaces
// that do not break. Nobody can see either of them to type it into a rule.
fn letters(text: &str) -> Vec<char> {
    text.to_lowercase()
        .chars()
        .filter(|c| !matches!(c, '\u{200b}'..='\u{200f}' | '\u{feff}'))
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect()
}

fn path_letters(path: &str) -> Vec<char> {
    let mut letters = letters(&path.replace('/', "\\"));
    letters.dedup_by(|a, b| (*a, *b) == ('\\', '\\'));
    letters
}

fn glob_match(glob: &[char], name: &[char]) -> bool {
    let (mut g, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        match glob.get(g) {
            Some('*') => {
                star = Some((g, n));
                g += 1;
            }
            Some(&c) if c == '?' || c == name[n] => {
                g += 1;
                n += 1;
            }
            _ => match star {
                Some((sg, sn)) => {
                    star = Some((sg, sn + 1));
                    g = sg + 1;
                    n = sn + 1;
                }
                None => return false,
            },
        }
    }
    glob[g..].iter().all(|&c| c == '*')
}

fn filled(list: &[String]) -> Vec<String> {
    let names = list.iter().map(|s| s.trim()).filter(|s| !s.is_empty());
    names.map(String::from).collect()
}

fn chosen_formats(spec: &AppFormats) -> Option<Wanted> {
    let (only, without) = (filled(&spec.only), filled(&spec.without));
    if !only.is_empty() {
        Some(Wanted::Only(only))
    } else if !without.is_empty() {
        Some(Wanted::Without(without))
    } else {
        None
    }
}

fn scanned_text(c: &Capture) -> Option<Cow<'_, str>> {
    let bytes = &c.formats.iter().find(|f| f.name == "text/plain")?.data;
    let bytes = &bytes[..bytes.len().min(SCAN_LIMIT)];
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
    Some(String::from_utf8_lossy(bytes))
}

impl Rules {
    pub fn compile(spec: &RuleSpec) -> Result<Rules, RuleError> {
        let mut dead = Vec::new();
        let mut patterns = Vec::new();
        for p in &spec.skip_patterns {
            patterns.extend(Pattern::new(p, &mut dead)?);
        }
        let mut file_rules = Vec::new();
        for f in &spec.file_rules {
            let group = filled(&f.group);
            if !group.is_empty() {
                file_rules.extend(Test::new(f, &mut dead)?.map(|test| (test, group)));
            }
        }
        let mut app_names = |list: &[String]| -> Vec<AppName> {
            list.iter()
                .filter_map(|s| AppName::new(s, &mut dead))
                .collect()
        };
        let skip_apps = app_names(&spec.skip_apps);
        let only_apps = app_names(&spec.only_apps);
        let app_formats = spec.app_formats.iter().filter_map(|f| {
            let wanted = chosen_formats(f)?;
            Some((AppName::new(&f.app, &mut dead)?, wanted))
        });
        Ok(Rules {
            app_formats: app_formats.collect(),
            skip_apps,
            only_apps,
            skip_windows: phrases(&spec.skip_windows),
            skip_pages: phrases(&spec.skip_pages),
            patterns,
            file_rules,
            time: TIME_LIMIT,
            dead,
        })
    }

    /// Rules to warn about when they are written, since they do nothing.
    pub fn dead(&self) -> &[DeadRule] {
        &self.dead
    }

    pub fn needs_title(&self) -> bool {
        !self.skip_windows.is_empty()
    }

    pub fn needs_address(&self) -> bool {
        !self.skip_pages.is_empty()
    }

    /// Decides by the source alone, so that nothing is read in vain. A title or
    /// an address that is not known yet is judged by `allows`.
    pub fn before_reading(&self, s: &Source) -> Wanted {
        match self.left_out_by(s).next() {
            Some(found) => Wanted::Nothing { rule: found.rule },
            None => match self.formats_for(s) {
                Some((_, wanted)) => wanted.clone(),
                None => Wanted::All,
            },
        }
    }

    /// Goes by the program in `s`, not by `c.source_app`.
    pub fn allows(&self, c: &Capture, s: &Source) -> Verdict {
        if let Some(found) = self.left_out_by(s).next() {
            return Verdict::No { rule: found.rule };
        }
        let Some(text) = scanned_text(c) else {
            return Verdict::Yes;
        };
        // The rest of the time is for `group_for`.
        let mut clock = Clock::until(Instant::now() + self.time * 3 / 4);
        for pattern in &self.patterns {
            let rule = || pattern.rule.clone();
            match pattern.fits(&text, s, &mut clock) {
                Ok(false) => {}
                Ok(true) => return Verdict::No { rule: rule() },
                Err(Exceeded) => return Verdict::Stopped { rule: rule() },
            }
        }
        Verdict::Yes
    }

    /// The group for a copy, the outermost name first. A pattern that takes too
    /// long files nothing.
    pub fn group_for(&self, c: &Capture, s: &Source) -> Option<Vec<String>> {
        let text = scanned_text(c);
        let mut clock = Clock::until(Instant::now() + self.time / 4);
        let mut rules = self.file_rules.iter();
        let (_, group) = rules.find(|(test, _)| test.fits(text.as_deref(), s, &mut clock))?;
        Some(group.clone())
    }

    /// Every rule that applies to a copy, for showing what the rules do. Each
    /// pattern gets all of the time here, so this can take longer than `allows`.
    pub fn explain(&self, c: &Capture, s: &Source) -> Vec<Matched> {
        let text = scanned_text(c);
        let mut found: Vec<Matched> = self.left_out_by(s).collect();
        if let Some(text) = &text {
            let patterns = self.patterns.iter();
            let effect = RuleEffect::LeaveOut;
            found.extend(patterns.filter_map(|p| p.explain(text, s, effect, self.time)));
        }
        found.extend(self.formats_for(s).map(|(rule, _)| rule));
        for (test, _) in &self.file_rules {
            let Some(rule) = test.explain(text.as_deref(), s, self.time) else {
                continue;
            };
            let files = rule.part != RulePart::Stopped;
            found.push(rule);
            if files {
                break;
            }
        }
        found
    }

    fn formats_for(&self, s: &Source) -> Option<(Matched, &Wanted)> {
        let mut rules = self.app_formats.iter();
        rules.find_map(|(app, wanted)| Some((app.matched(s, RuleEffect::ChooseFormats)?, wanted)))
    }

    fn left_out_by(&self, s: &Source) -> impl Iterator<Item = Matched> {
        let title = s.window_title.as_deref();
        let address = s.page_address.as_deref();
        let apps = self.skip_apps.iter();
        apps.filter_map(|a| Some((a.rule.clone(), a.find(s)?)))
            .chain(self.missing_from_only_apps(s))
            .chain(find_phrases(&self.skip_windows, title, RulePart::Title))
            .chain(find_phrases(&self.skip_pages, address, RulePart::Address))
            .map(|(rule, part)| Matched {
                rule,
                effect: RuleEffect::LeaveOut,
                guessed: s.guessed && part != RulePart::Address,
                part,
            })
    }

    fn missing_from_only_apps(&self, s: &Source) -> Option<(String, RulePart)> {
        let only = &self.only_apps;
        if only.is_empty() || only.iter().any(|a| a.find(s).is_some()) {
            return None;
        }
        let names: Vec<&str> = only.iter().map(|a| a.rule.as_str()).collect();
        Some((names.join(", "), RulePart::OtherApp))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Format;

    fn clip(text: &str, app: Option<&str>) -> Capture {
        Capture {
            formats: vec![Format {
                name: "text/plain".into(),
                data: text.as_bytes().to_vec(),
            }],
            source_app: app.map(String::from),
            at: 0,
        }
    }

    fn from(program: &str, path: &str) -> Source {
        Source {
            program: Some(program.into()),
            path: Some(path.into()),
            ..Default::default()
        }
    }

    fn saved(r: &Rules, c: &Capture) -> bool {
        let source = Source {
            program: c.source_app.clone(),
            ..Default::default()
        };
        r.allows(c, &source) == Verdict::Yes
    }

    fn strs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn pat(p: &str, app: Option<&str>) -> PatternSpec {
        PatternSpec {
            pattern: p.into(),
            app: app.map(String::from),
        }
    }

    fn formats(app: &str, only: &[&str], without: &[&str]) -> AppFormats {
        AppFormats {
            app: app.into(),
            only: strs(only),
            without: strs(without),
        }
    }

    fn file(app: Option<&str>, pattern: Option<&str>, group: &[&str]) -> FileRule {
        FileRule {
            app: app.map(String::from),
            pattern: pattern.map(String::from),
            group: strs(group),
        }
    }

    // Far more time than any test needs, so that a busy machine can't fail them.
    fn rules(spec: RuleSpec) -> Rules {
        Rules {
            time: Duration::from_secs(60),
            ..Rules::compile(&spec).unwrap()
        }
    }

    #[test]
    fn skips_listed_app() {
        let r = rules(RuleSpec {
            skip_apps: strs(&["keepass*", " 1PASSWORD.exe "]),
            ..Default::default()
        });
        assert!(!saved(&r, &clip("x", Some("KeePass.exe"))));
        assert!(!saved(&r, &clip("x", Some("1password.exe"))));
        assert!(saved(&r, &clip("x", Some("1Password"))));
        assert!(saved(&r, &clip("x", Some("notepad.exe"))));
        assert!(saved(&r, &clip("x", None)));
    }

    #[test]
    fn rule_without_exe_matches_windows_name() {
        let r = rules(RuleSpec {
            skip_apps: strs(&["keepass"]),
            ..Default::default()
        });
        assert!(!saved(&r, &clip("x", Some("KeePass.exe"))));
        assert!(!saved(&r, &clip("x", Some("keepass"))));
        assert!(saved(&r, &clip("x", Some("keepassxc.exe"))));
    }

    #[test]
    fn bundle_ids_and_wildcards() {
        let r = rules(RuleSpec {
            skip_apps: strs(&["com.1password.*", "?ote.exe"]),
            ..Default::default()
        });
        assert!(!saved(&r, &clip("x", Some("com.1password.1password"))));
        assert!(!saved(&r, &clip("x", Some("Note.exe"))));
        assert!(saved(&r, &clip("x", Some("com.apple.Notes"))));
    }

    #[test]
    fn only_list_blocks_others() {
        let r = rules(RuleSpec {
            only_apps: strs(&["code.exe", "", "  "]),
            ..Default::default()
        });
        assert!(saved(&r, &clip("x", Some("Code.exe"))));
        assert!(!saved(&r, &clip("x", Some("chrome.exe"))));
    }

    #[test]
    fn blank_entries_are_ignored() {
        let r = rules(RuleSpec {
            skip_apps: strs(&["", " "]),
            only_apps: strs(&[" "]),
            skip_windows: strs(&[""]),
            skip_pages: strs(&[" "]),
            skip_patterns: vec![pat("  ", None)],
            app_formats: vec![
                formats(" ", &["text/plain"], &[]),
                formats("*", &[" "], &[]),
            ],
            file_rules: vec![
                file(Some(""), Some(" "), &["Work"]),
                file(None, Some("x"), &[" "]),
            ],
        });
        assert!(saved(&r, &clip("x", Some("anything.exe"))));
        assert!(!r.needs_title() && !r.needs_address() && r.dead().is_empty());
        assert_eq!(r.before_reading(&Source::default()), Wanted::All);
        let known = from("anything.exe", r"C:\anything.exe");
        assert_eq!(r.group_for(&clip("x", None), &known), None);
    }

    #[test]
    fn unknown_app_with_only_list() {
        let only = rules(RuleSpec {
            only_apps: strs(&["code.exe"]),
            ..Default::default()
        });
        assert!(!saved(&only, &clip("x", None)));
        let skip = rules(RuleSpec {
            skip_apps: strs(&["code.exe"]),
            ..Default::default()
        });
        assert!(saved(&skip, &clip("x", None)));
    }

    #[test]
    fn pattern_limited_to_app() {
        let r = rules(RuleSpec {
            skip_patterns: vec![pat(r"^sk-[a-z0-9]+$", Some("chrome"))],
            ..Default::default()
        });
        assert!(!saved(&r, &clip("sk-abc123", Some("Chrome.exe"))));
        assert!(saved(&r, &clip("sk-abc123", Some("firefox.exe"))));
        assert!(saved(&r, &clip("sk-abc123", None)));
        assert!(saved(&r, &clip("hello", Some("chrome.exe"))));
    }

    #[test]
    fn pattern_without_app_searches_anywhere() {
        let r = rules(RuleSpec {
            skip_patterns: vec![pat(r"\d{4}-\d{4}", None)],
            ..Default::default()
        });
        assert!(!saved(&r, &clip("card 1234-5678 ok", None)));
        assert!(saved(&r, &clip("card 1234 5678", None)));
    }

    #[test]
    fn bad_pattern_names_itself() {
        let err = Rules::compile(&RuleSpec {
            skip_patterns: vec![pat("fine", None), pat("(unclosed", None)],
            ..Default::default()
        })
        .unwrap_err();
        let RuleError::BadPattern { pattern, reason } = &err;
        assert_eq!(pattern, "(unclosed");
        assert!(!reason.is_empty());
        assert!(err.to_string().contains("(unclosed"));
    }

    #[test]
    fn oversized_pattern_is_refused() {
        let spec = RuleSpec {
            skip_patterns: vec![pat(r"(\w+\s*){1000}{1000}", None)],
            ..Default::default()
        };
        assert!(Rules::compile(&spec).is_err());
    }

    #[test]
    fn images_ignore_patterns() {
        let image = Capture {
            formats: vec![Format {
                name: "image/png".into(),
                data: b"\x89PNG secret".to_vec(),
            }],
            source_app: None,
            at: 0,
        };
        let r = rules(RuleSpec {
            skip_patterns: vec![pat(".*", None)],
            ..Default::default()
        });
        assert!(saved(&r, &image));
    }

    fn raw(data: Vec<u8>) -> Capture {
        Capture {
            formats: vec![Format {
                name: "text/plain".into(),
                data,
            }],
            source_app: None,
            at: 0,
        }
    }

    #[test]
    fn secret_before_invalid_byte_is_caught() {
        let r = rules(RuleSpec {
            skip_patterns: vec![pat("sk-abc", None)],
            ..Default::default()
        });
        assert!(!saved(&r, &raw(b"sk-abc\xfftail".to_vec())));
        assert!(saved(&r, &raw(b"nothing\xfftail".to_vec())));
    }

    #[test]
    fn invalid_byte_past_the_limit_does_not_disable_patterns() {
        let r = rules(RuleSpec {
            skip_patterns: vec![pat("sk-abc", None)],
            ..Default::default()
        });
        let mut data = b"sk-abc".to_vec();
        data.resize(SCAN_LIMIT, b'a');
        data.push(0xff);
        assert!(!saved(&r, &raw(data)));
    }

    #[test]
    fn character_split_by_the_cut_is_handled() {
        let r = rules(RuleSpec {
            skip_patterns: vec![pat("sk-abc", None)],
            ..Default::default()
        });
        let mut data = b"sk-abc".to_vec();
        data.resize(SCAN_LIMIT - 1, b'a');
        data.extend_from_slice("é tail".as_bytes());
        assert!(!saved(&r, &raw(data.clone())));
        let only_tail = rules(RuleSpec {
            skip_patterns: vec![pat("tail", None)],
            ..Default::default()
        });
        assert!(saved(&only_tail, &raw(data)));
    }

    #[test]
    fn pattern_keeps_its_spaces() {
        let r = rules(RuleSpec {
            skip_patterns: vec![pat(" b", None)],
            ..Default::default()
        });
        assert!(saved(&r, &clip("ab", None)));
        assert!(!saved(&r, &clip("a b", None)));
    }

    #[test]
    fn invalid_utf8_still_gets_app_rules() {
        let mut bad = raw(vec![0xff, 0xfe, b'a']);
        bad.source_app = Some("keepass.exe".into());
        let r = rules(RuleSpec {
            skip_apps: strs(&["keepass"]),
            ..Default::default()
        });
        assert!(!saved(&r, &bad));
    }

    #[test]
    fn only_first_256_kib_is_scanned() {
        let r = rules(RuleSpec {
            skip_patterns: vec![pat("needle", None)],
            ..Default::default()
        });
        let mut text = "a".repeat(SCAN_LIMIT);
        text.push_str("needle");
        assert!(saved(&r, &clip(&text, None)));
        let early = format!("needle{}", "a".repeat(SCAN_LIMIT));
        assert!(!saved(&r, &clip(&early, None)));
    }

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn path_rule_needs_the_whole_path() {
        let skips = |rule: &str, path: &str| {
            let r = rules(RuleSpec {
                skip_apps: strs(&[rule]),
                ..Default::default()
            });
            assert_eq!(r.dead(), [], "{rule}");
            let s = from("KeePass.exe", path);
            r.before_reading(&s) != Wanted::All
        };
        let path = r"C:\Program Files\KeePass\KeePass.exe";
        assert!(skips(r"c:\program files\keepass\keepass.exe", path));
        assert!(skips("C:/Program Files/KeePass/KeePass", path));
        assert!(skips(r"C:\\Program Files\\KeePass\\*", path));
        assert!(skips(r"*\keepass.exe", path));
        assert!(skips(r"\\server\apps\*", r"\\server\apps\KeePass.exe"));
        assert!(skips(&format!("\"{path}\""), path));
        assert!(!skips(r"D:\Program Files\KeePass\KeePass.exe", path));
        assert!(!skips(r"C:\Program Files\KeePass", path));
        assert!(skips("keepass", path));
    }

    #[test]
    fn path_rule_without_a_known_path_does_not_match() {
        let r = rules(RuleSpec {
            skip_apps: strs(&[r"*\keepass.exe"]),
            ..Default::default()
        });
        assert!(saved(&r, &clip("x", Some("keepass.exe"))));
        let mac = from("KeePassXC", "org.keepassxc.keepassxc");
        assert_eq!(r.before_reading(&mac), Wanted::All);
    }

    #[test]
    fn mac_app_goes_by_name_and_identifier() {
        let s = from("1Password", "com.1password.1password");
        for rule in ["1password", "com.1password.*"] {
            let r = rules(RuleSpec {
                skip_apps: strs(&[rule]),
                ..Default::default()
            });
            assert_eq!(r.before_reading(&s), Wanted::Nothing { rule: rule.into() });
        }
    }

    #[test]
    fn title_is_asked_for_only_with_a_title_rule() {
        let r = rules(RuleSpec {
            skip_apps: strs(&["keepass"]),
            skip_patterns: vec![pat("secret", None)],
            ..Default::default()
        });
        assert!(!r.needs_title() && !r.needs_address());
        let title = rules(RuleSpec {
            skip_windows: strs(&["private"]),
            ..Default::default()
        });
        assert!(title.needs_title() && !title.needs_address());
        let page = rules(RuleSpec {
            skip_pages: strs(&["example.com"]),
            ..Default::default()
        });
        assert!(page.needs_address() && !page.needs_title());
    }

    #[test]
    fn title_rule_is_found_anywhere_in_the_title() {
        let skips = |rule: &str, title: &str| {
            let r = rules(RuleSpec {
                skip_windows: strs(&[rule]),
                ..Default::default()
            });
            let s = Source {
                window_title: Some(title.into()),
                ..Default::default()
            };
            r.before_reading(&s) != Wanted::All && r.allows(&clip("x", None), &s) != Verdict::Yes
        };
        assert!(skips("private browsing", "News - Private Browsing"));
        assert!(skips("Tresor*Übersicht", "Mein Tresor: übersicht (2)"));
        assert!(skips(
            "InPrivate - Microsoft Edge",
            "News - InPrivate - Microsoft\u{200b}\u{a0}Edge"
        ));
        assert!(!skips("private browsing", "Private notes"));
    }

    #[test]
    fn address_rule_without_an_address_does_not_match() {
        let r = rules(RuleSpec {
            skip_pages: strs(&["bank.example/*", "*"]),
            ..Default::default()
        });
        let mut s = Source::default();
        assert_eq!(r.before_reading(&s), Wanted::All);
        assert_eq!(r.allows(&clip("bank.example/", None), &s), Verdict::Yes);
        s.page_address = Some("https://www.Bank.example/account?id=1".into());
        let rule = "bank.example/*".to_string();
        assert_eq!(r.before_reading(&s), Wanted::Nothing { rule: rule.clone() });
        assert_eq!(r.allows(&clip("x", None), &s), Verdict::No { rule });
    }

    #[test]
    fn guessed_source_is_marked_in_explain() {
        let r = rules(RuleSpec {
            skip_apps: strs(&["chrome"]),
            only_apps: strs(&["code", "word"]),
            skip_windows: strs(&["inbox"]),
            skip_pages: strs(&["mail"]),
            skip_patterns: vec![pat("sk-", None), pat("-a", Some("chrome"))],
            app_formats: vec![formats("chr*", &["text/plain"], &[])],
            file_rules: vec![file(None, Some("abc"), &["Keys"])],
        });
        let mut s = Source {
            window_title: Some("Inbox".into()),
            page_address: Some("https://mail.example/".into()),
            guessed: true,
            ..from("chrome.exe", r"C:\chrome.exe")
        };
        let of = |rule: &str, part, guessed| Matched {
            rule: rule.into(),
            effect: RuleEffect::LeaveOut,
            part,
            guessed,
        };
        let c = clip("key sk-abc", None);
        assert_eq!(
            r.explain(&c, &s),
            [
                of("chrome", RulePart::Program, true),
                of("code, word", RulePart::OtherApp, true),
                of("inbox", RulePart::Title, true),
                of("mail", RulePart::Address, false),
                of("sk-", RulePart::Text(4..7), false),
                of("-a", RulePart::Text(6..8), true),
                Matched {
                    effect: RuleEffect::ChooseFormats,
                    ..of("chr*", RulePart::Program, true)
                },
                Matched {
                    effect: RuleEffect::File,
                    ..of("abc", RulePart::Text(7..10), false)
                },
            ]
        );
        s.guessed = false;
        assert!(r.explain(&c, &s).iter().all(|m| !m.guessed));
        assert_eq!(
            r.allows(&c, &s),
            Verdict::No {
                rule: "chrome".into()
            }
        );
    }

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn rule_that_never_matches_says_so() {
        let r = rules(RuleSpec {
            skip_apps: strs(&[r"KeePass\*.exe", r"C:\Apps\KeePass\", "keepass"]),
            only_apps: strs(&["/Applications/Notes.app", r"%APPDATA%\x.exe", r"c*\x.exe"]),
            skip_windows: strs(&["*"]),
            skip_patterns: vec![
                pat(r"a[^\s\S]", None),
                pat("a", Some(r"\a.exe")),
                pat("", None),
            ],
            file_rules: vec![file(Some(r"a\b"), None, &["Work"])],
            ..Default::default()
        });
        let dead: Vec<_> = r.dead().iter().map(|d| (&*d.rule, d.reason)).collect();
        assert_eq!(
            dead,
            [
                (r"a[^\s\S]", DeadReason::Pattern),
                (r"\a.exe", DeadReason::NotAFullPath),
                (r"a\b", DeadReason::NotAFullPath),
                (r"KeePass\*.exe", DeadReason::NotAFullPath),
                (r"C:\Apps\KeePass\", DeadReason::Folder),
                ("/Applications/Notes.app", DeadReason::NotAFullPath),
                (r"%APPDATA%\x.exe", DeadReason::NotAFullPath),
            ]
        );
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn path_rule_says_that_it_never_matches_on_macos() {
        let r = rules(RuleSpec {
            skip_apps: strs(&["/Applications/Notes.app", "notes"]),
            ..Default::default()
        });
        let dead = DeadRule {
            rule: "/Applications/Notes.app".into(),
            reason: DeadReason::NoPathsOnMac,
        };
        assert_eq!(r.dead(), [dead]);
    }

    #[test]
    fn text_only_app_wants_only_text() {
        let r = rules(RuleSpec {
            skip_apps: strs(&["keepass"]),
            app_formats: vec![
                formats("excel", &["text/plain"], &["text/plain"]),
                formats("excel", &[], &["text/html"]),
                formats("*", &[], &["Text/RTF ", "win:*"]),
            ],
            ..Default::default()
        });
        let wants = |app: &str| r.before_reading(&from(app, r"C:\app.exe"));

        let excel = wants("EXCEL.EXE");
        assert_eq!(excel, Wanted::Only(strs(&["text/plain"])));
        assert!(excel.takes("text/plain"));
        assert!(!excel.takes("text/html") && !excel.takes("image/png"));

        let word = wants("winword.exe");
        assert_eq!(word, Wanted::Without(strs(&["Text/RTF", "win:*"])));
        assert!(word.takes("text/plain") && word.takes("mac:com.example"));
        assert!(!word.takes("text/rtf") && !word.takes("win:Embed Source"));

        assert!(!wants("keepass.exe").takes("text/plain"));
        assert_eq!(r.before_reading(&Source::default()), Wanted::All);
        assert!(Wanted::All.takes("image/png"));
    }

    #[test]
    fn file_rule_names_a_group() {
        let r = rules(RuleSpec {
            file_rules: vec![
                file(Some("code"), Some("^fn "), &["Work", " Snippets"]),
                file(Some("code"), None, &["Work"]),
                file(None, Some("^https://"), &["Links"]),
            ],
            ..Default::default()
        });
        let group = |text: &str, app: &str| {
            let c = clip(text, None);
            let s = from(app, r"C:\app.exe");
            assert_eq!(r.allows(&c, &s), Verdict::Yes);
            r.group_for(&c, &s)
        };
        let named = |names: &[&str]| Some(strs(names));
        assert_eq!(group("fn main", "Code.exe"), named(&["Work", "Snippets"]));
        assert_eq!(group("https://a", "Code.exe"), named(&["Work"]));
        assert_eq!(group("https://a", "chrome.exe"), named(&["Links"]));
        assert_eq!(group("fn main", "chrome.exe"), None);

        let image = Capture {
            formats: Vec::new(),
            ..clip("", None)
        };
        let code = from("Code.exe", r"C:\app.exe");
        assert_eq!(r.group_for(&image, &code), named(&["Work"]));
        assert_eq!(r.group_for(&image, &Source::default()), None);
    }

    const HOSTILE: &str = "(a|aa|aaa|aaaa){1,1000}b";

    #[test]
    fn slow_pattern_is_stopped_and_counts_as_a_match() {
        let c = clip(&"a".repeat(SCAN_LIMIT), None);
        let s = Source::default();
        let r = Rules::compile(&RuleSpec {
            skip_patterns: vec![pat(HOSTILE, None), pat("^a", None)],
            file_rules: vec![
                file(None, Some(HOSTILE), &["Slow"]),
                file(None, Some("^a"), &["Work"]),
            ],
            ..Default::default()
        })
        .unwrap();
        let started = Instant::now();
        let rule = HOSTILE.to_string();
        assert_eq!(r.allows(&c, &s), Verdict::Stopped { rule });
        assert_eq!(r.group_for(&c, &s), None);
        // The limit is a tenth of this, but the machine may be busy.
        assert!(started.elapsed() < Duration::from_secs(1));

        let found = r.explain(&c, &s);
        let stopped = |m: &Matched| m.part == RulePart::Stopped;
        assert_eq!(
            found.iter().map(stopped).collect::<Vec<_>>(),
            [true, false, true, false]
        );
    }

    #[test]
    fn pattern_with_anchor_quote_and_umlaut_matches() {
        let place = |pattern: &str, text: &str| {
            let r = rules(RuleSpec {
                skip_patterns: vec![pat(pattern, None)],
                ..Default::default()
            });
            let c = clip(text, None);
            let found = r.explain(&c, &Source::default());
            assert_eq!(saved(&r, &c), found.is_empty());
            found.first().map(|m| match &m.part {
                RulePart::Text(range) => text[range.clone()].to_string(),
                part => panic!("{part:?}"),
            })
        };
        let found = |text: &str| Some(text.to_string());
        let quoted = "\"Schlüssel: geheim\"";
        for end in ["", "\n", "\r\n"] {
            let text = format!("{quoted}{end}");
            assert_eq!(place("^\"Schlüssel: .+\"$", &text), found(quoted));
        }
        assert_eq!(place("^\"Schlüssel", "ein \"Schlüssel"), None);
        assert_eq!(place("(?i)SCHLÜSSEL$", "ein Schlüssel"), found("Schlüssel"));
        assert_eq!(place("(?m)^geheim$", "ä\r\ngeheim\r\nö"), found("geheim"));
        assert_eq!(place("(?x) \\d+ # number", "nr 12"), found("12"));
        assert_eq!(place("(ü)(b)", "\u{e000}über üb"), found("üb"));
    }

    #[test]
    #[ignore = "timing, run it in release: cargo test --release -p hoardling-core -- --ignored --nocapture rule_time"]
    fn rule_time() {
        let prose = "Mail a.b@c.de or see https://a.com/p?id=1 on 25/12/2026, costs 12.50.\n";
        let prose = prose.repeat(SCAN_LIMIT / prose.len() + 1);
        let every = [
            r"\b(?:\d[ -]?){13,16}\b",
            r"sk-[a-zA-Z0-9]{20,}",
            r"(?i)password\s*[:=]",
            r"^[A-Z]{2}\d{2}[A-Z0-9 ]{11,30}$",
            r"-----BEGIN [A-Z ]*PRIVATE KEY-----",
            r"[\w.+-]+@example\.com",
            r"eyJ[\w-]+\.[\w-]+\.[\w-]+",
            r"\b\d{3}-\d{2}-\d{4}\b",
            r"(?m)^secret",
            r"ghp_\w{36}",
        ];
        let mut cases: Vec<(&str, &[&str], &str)> = vec![("all ten", &every, &prose)];
        cases.extend(
            every
                .iter()
                .map(|p| (*p, std::slice::from_ref(p), &prose[..])),
        );
        let long_run = "a".repeat(SCAN_LIMIT);
        cases.push(("hostile", &[HOSTILE], &long_run));
        for (name, patterns, text) in cases {
            let r = Rules::compile(&RuleSpec {
                skip_patterns: patterns.iter().map(|p| pat(p, None)).collect(),
                ..Default::default()
            })
            .unwrap();
            let c = clip(text, None);
            let mut times: Vec<_> = (0..20)
                .map(|_| {
                    let started = Instant::now();
                    let verdict = r.allows(&c, &Source::default());
                    (started.elapsed(), verdict == Verdict::Yes)
                })
                .collect();
            times.sort();
            let worst = times[times.len() - 1];
            println!(
                "{name}: median {:?}, worst {:?}, finished {}",
                times[10].0, worst.0, worst.1
            );
            assert!(worst.0 < TIME_LIMIT);
        }
    }

    #[test]
    fn title_and_address_stay_out_of_debug_output() {
        let s = Source {
            window_title: Some("payroll".into()),
            page_address: Some("https://bank.example".into()),
            ..from("a.exe", r"C:\a.exe")
        };
        let shown = format!("{s:?}");
        assert!(shown.contains("a.exe") && shown.contains("hidden"));
        assert!(!shown.contains("payroll") && !shown.contains("bank"));
    }
}
