// The app is built without an edition of the Slint language, and so are its parts here. Slint warns
// about that with a deprecated constant.
#![allow(deprecated)]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use hoardling::help;
use hoardling::lang::Lang;
use hoardling::rules_view::{Compiled, Outcome, RuleTest, compile};
use hoardling::settings::{AppFormats, CleanReplace, FileRule, Loaded, PatternRule, Settings};
use hoardling::settings_view;
use hoardling_core::{Capture, Format, Seen, Source};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery, mock_elapsed_time};
use slint::language::ColorScheme;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Key, Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{
    ComponentHandle, LogicalPosition, LogicalSize, Model, ModelRc, PhysicalSize, PlatformError,
    Rgb8Pixel, SharedString, VecModel,
};

slint::slint! {
    import { Theme } from "../../ui/ui/theme.slint";
    import { Describe, Descriptions, Help } from "../../ui/ui/describe.slint";
    import { Keys, QuietLabel } from "../../ui/ui/parts.slint";
    import { ReadyRule, RuleField, RuleKind, RuleList, RuleRow, RuleSpot, RuleStep, RuleSwitch, Rules, RulesScreen } from "../../ui/ui/rules.slint";

    export { Describe, Help, Keys, ReadyRule, RuleField, RuleKind, RuleList, RuleRow, RuleStep, RuleSwitch, Rules, Theme }

    export struct Hint {
        key: string,
        action: string,
    }

    // What the window puts around a screen.
    export component Frame inherits Window {
        in property <[Hint]> keys;
        in property <string> search: "Search";
        out property <RuleSpot> spot: Rules.spot;
        callback escaped();

        public function open() {
            screen.open();
        }

        public function leave() {
            Rules.leave();
        }

        preferred-width: 720px;
        preferred-height: 440px;
        background: Theme.surface;
        default-font-size: Theme.body;

        Descriptions {
            FocusScope {
                focus-on-click: false;
                focus-on-tab-navigation: false;
                key-pressed(event) => {
                    if event.text == Key.Escape {
                        root.escaped();
                        return accept;
                    }
                    return reject;
                }

                VerticalLayout {
                    Rectangle {
                        height: 48px;

                        QuietLabel {
                            x: Theme.edge;
                            text: root.search;
                            font-size: 15px;
                        }
                    }

                    Rectangle {
                        height: 1px;
                        background: Theme.line;
                    }

                    screen := RulesScreen {
                        vertical-stretch: 1;
                    }

                    Rectangle {
                        height: 1px;
                        background: Theme.line;
                    }

                    Rectangle {
                        height: 32px;

                        HorizontalLayout {
                            x: Theme.edge;
                            width: self.preferred-width;
                            spacing: 2 * Theme.gap;

                            for hint in root.keys: HorizontalLayout {
                                spacing: 5px;

                                QuietLabel {
                                    text: hint.key;
                                    color: Theme.text;
                                }

                                QuietLabel { text: hint.action; }
                            }
                        }
                    }
                }
            }
        }

        Rectangle {
            border-width: 1px;
            border-color: Theme.mark;
        }
    }
}

// From here to the end of `connect` it is what the feature task does.

const KINDS: [(&str, &[&str]); 5] = [
    (
        "apps",
        &["skip-apps", "only-apps", "skip-windows", "skip-pages"],
    ),
    ("text", &["skip-patterns"]),
    ("formats", &["app-formats"]),
    ("groups", &["file-rules"]),
    ("clean", &["clean-replace"]),
];
const TEST: usize = KINDS.len();
const CLEAN_SWITCHES: [&str; 4] = [
    "clean-links",
    "clean-empty-lines",
    "clean-line-ends",
    "clean-clipboard",
];
const FORMATS: [(&str, &str); 5] = [
    ("text", "text/plain"),
    ("html", "text/html"),
    ("rtf", "text/rtf"),
    ("image", "image/png"),
    ("files", "text/uri-list"),
];

/// A rule that nobody has to write.
struct Ready {
    list: &'static str,
    key: &'static str,
    pattern: &'static str,
    /// Only for clean-up.
    replace: &'static str,
    sample: &'static str,
}

const fn leave_out(key: &'static str, pattern: &'static str, sample: &'static str) -> Ready {
    Ready {
        list: "skip-patterns",
        key,
        pattern,
        replace: "",
        sample,
    }
}

const fn clean(
    key: &'static str,
    pattern: &'static str,
    replace: &'static str,
    sample: &'static str,
) -> Ready {
    Ready {
        list: "clean-replace",
        key,
        pattern,
        replace,
        sample,
    }
}

/// Each knows common shapes and not all there are. `ready_made_rules_find_what_they_promise` has
/// examples of what they find and what they leave alone.
const READY: [Ready; 10] = [
    leave_out(
        "cards",
        // Only first digits that cards have, so that four years in a row are none.
        concat!(
            r"\b(?:62\d\d(?:[ .-]{0,2}\d{4}){3}[ .-]?\d{3}",
            r"|(?:2[2-7]|35|[4-6]\d)\d\d(?:[ .-]{0,2}\d{4}){3}",
            r"|3[47]\d\d[ -]?\d{6}[ -]?\d{5}",
            r"|3[0689]\d\d[ -]?\d{6}[ -]?\d{4})\b",
        ),
        "4111 1111 1111 1111",
    ),
    // Only a text that is nothing but the code. Six digits stand in many others.
    leave_out("codes", r"^\s*\d{3}[ -]?\d{3}\s*$", "492 817"),
    leave_out(
        "passwords",
        concat!(
            // The short ones are a part of other words, such as NOPASSWD in a list of rights.
            r"(?i)(?:password|passwort|kennwort|passphrase|passcode|(?:\b|_)(?:passwd|pwd|pw))",
            r#"["']?\s*[:=]\s*\S"#,
            // Pins of a circuit have numbers too, but short ones.
            r#"|\bpin["']?\s*[:=]\s*["']?\d{4}"#,
        ),
        "Password: tulip",
    ),
    leave_out(
        "keys",
        // The digit or capital sets them apart from names such as sk-estimator-html.
        concat!(
            r"\b(?:(?:sk-|[rs]k_live_|gh[pousr]_|github",
            r"_pat_|glpat-|xox[abprs]-|xapp-|npm_|hf_",
            r"|GOCSPX-|AIza)[0-9A-Za-z_-]*[0-9A-Z][0-9A-Za-z_-]{15}",
            r"|A[KS]IA[0-9A-Z]{16}\b|SG\.[0-9A-Za-z_-]{22}\.|eyJ[0-9A-Za-z_-]{8,}\.eyJ)",
        ),
        concat!("AKIA", "IOSFODNN7EXAMPLE"),
    ),
    leave_out(
        "private-keys",
        concat!(
            r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----",
            r"|PuTTY-User-Key-File-|---- BEGIN SSH2 ENCRYPTED PRIVATE KEY",
        ),
        concat!("-----BEGIN ", "PRIVATE KEY-----"),
    ),
    leave_out(
        "accounts",
        // The shortest one has 15 characters. Numbers of shares, parcels and taxes have fewer.
        concat!(
            r"\b[A-Z]{2}\d{2}(?: ?[A-Z0-9]{4}){2}",
            r"(?: ?[A-Z0-9]{3}|(?: ?[A-Z0-9]{4}){1,5}(?: ?[A-Z0-9]{1,3})?)\b",
        ),
        "DE02 1203 0000 0000 2020 51",
    ),
    Ready {
        list: "file-rules",
        key: "links",
        pattern: r"^\s*https?://\S+\s*$",
        replace: "",
        sample: "https://www.bahn.de/",
    },
    clean("prompts", r"(?m)^\$ ", "", "$ git status"),
    clean(
        "quotes",
        "[\u{201c}\u{201d}\u{201e}]",
        "\"",
        "\u{201c}Thursday\u{201d}",
    ),
    clean("spaces", "\u{a0}", " ", "10\u{a0}000\u{a0}\u{20ac}"),
];

/// Nobody would see the spaces at its ends.
fn quoted(text: &str) -> String {
    match text.trim() == text {
        true => text.into(),
        false => format!("\u{201c}{text}\u{201d}"),
    }
}

fn say(lang: &Lang, key: &str) -> SharedString {
    say_with(lang, key, &[])
}

fn say_with(lang: &Lang, key: &str, values: &[(&str, &str)]) -> SharedString {
    lang.say(&format!("rules-screen.{key}"), values).into()
}

fn describe(lang: &Lang, id: &str) -> Help {
    let entry = help::entry(id).expect("the ids of this file are in help.rs");
    let cost = match entry.cost {
        help::Cost::Measured(text) => text.into(),
        help::Cost::None | help::Cost::NotMeasured => "".into(),
    };
    Help {
        label: lang.label(entry).into(),
        description: lang.text(entry).into(),
        cost,
    }
}

/// The last place in a text to cut before `most` characters are over.
fn cut(text: &str, most: usize) -> usize {
    let Some((end, _)) = text.char_indices().nth(most) else {
        return text.len();
    };
    let space = text[..end].rfind(char::is_whitespace);
    space.filter(|at| *at > 0).unwrap_or(end)
}

/// The text around a match, and where the match is in it.
fn excerpt(text: &str, found: Range<usize>) -> (String, Range<usize>) {
    if text.chars().nth(180).is_none() {
        return (text.into(), found);
    }
    let before = &text[..found.start];
    let near = before.char_indices().rev().take(60).last();
    let mut from = near.map_or(found.start, |(at, _)| at);
    if from > 0 {
        let word = text[from..found.start].find(char::is_whitespace);
        from = word.map_or(from, |at| from + at);
    }
    let matched = &text[found.clone()];
    let end = found.start + cut(matched, 300);
    let to = match end == found.end {
        true => end + cut(&text[end..], 120),
        false => end,
    };
    let start = if from > 0 { "\u{2026}" } else { "" };
    let more = if to < text.len() { "\u{2026}" } else { "" };
    let shown = format!("{start}{}{more}", &text[from..to]);
    let place = start.len() + found.start - from;
    (shown, place..place + end - found.start)
}

/// Where a text begins to differ from the one it was made from.
fn first_change(before: &str, after: &str) -> usize {
    let same = before.chars().zip(after.chars());
    let same = same.take_while(|(before, after)| before == after);
    same.map(|(letter, _)| letter.len_utf8()).sum()
}

fn is_rtl(text: &str) -> bool {
    let first = text.chars().find(|c| c.is_alphabetic());
    first.is_some_and(|c| ('\u{590}'..'\u{900}').contains(&c))
}

/// The clip that was selected in the list.
#[derive(Clone)]
struct Tested {
    capture: Capture,
    source: Source,
}

/// A rule of any list.
#[derive(Clone, PartialEq)]
enum Rule {
    /// An app, a window title or a web page.
    Name(String),
    Pattern(PatternRule),
    Formats(AppFormats),
    File(FileRule),
    Clean(CleanReplace),
}

fn is_nothing(text: &Option<String>) -> bool {
    text.as_deref().is_none_or(|text| text.trim().is_empty())
}

impl Rule {
    fn new(list: &str) -> Rule {
        match list {
            "skip-patterns" => Rule::Pattern(PatternRule::default()),
            "app-formats" => Rule::Formats(AppFormats::default()),
            "file-rules" => Rule::File(FileRule::default()),
            "clean-replace" => Rule::Clean(CleanReplace::default()),
            _ => Rule::Name(String::new()),
        }
    }

    /// There is nothing in it.
    fn is_blank(&self) -> bool {
        self.lacks_something()
            && match self {
                Rule::Name(_) => true,
                Rule::Pattern(rule) => is_nothing(&rule.app),
                Rule::Formats(rule) => rule.keep.is_empty() && rule.skip.is_empty(),
                Rule::File(rule) => {
                    is_nothing(&rule.pattern) && is_nothing(&rule.app) && rule.group.is_empty()
                }
                Rule::Clean(rule) => rule.replace.is_empty() && is_nothing(&rule.app),
            }
    }

    /// It does nothing without a text that is missing.
    fn lacks_something(&self) -> bool {
        match self {
            Rule::Name(name) => name.trim().is_empty(),
            Rule::Pattern(rule) => rule.pattern.trim().is_empty(),
            Rule::Formats(rule) => rule.app.trim().is_empty(),
            Rule::File(rule) => {
                rule.group.is_empty() || is_nothing(&rule.pattern) && is_nothing(&rule.app)
            }
            Rule::Clean(rule) => rule.pattern.is_empty(),
        }
    }

    /// It writes something else into copies, and does not only take from them.
    fn rewrites(&self) -> bool {
        matches!(self, Rule::Clean(rule) if !rule.pattern.is_empty() && !rule.replace.is_empty())
    }

    fn write(&mut self, field: usize, text: &str) {
        let name = text.trim().to_string();
        let maybe = (!name.is_empty()).then(|| name.clone());
        match (self, field) {
            (Rule::Name(old), _) => *old = name,
            // The end of a line that was pasted would keep it from ever matching.
            (Rule::Pattern(rule), 0) => rule.pattern = name,
            (Rule::Pattern(rule), _) => rule.app = maybe,
            (Rule::Formats(rule), _) => rule.app = name,
            (Rule::File(rule), 0) => rule.pattern = maybe,
            (Rule::File(rule), 1) => rule.app = maybe,
            (Rule::File(rule), _) => {
                let names = name.split('/').map(str::trim).filter(|n| !n.is_empty());
                rule.group = names.map(String::from).collect();
            }
            // Here spaces can be what somebody wants to change.
            (Rule::Clean(rule), 0) => rule.pattern = text.into(),
            (Rule::Clean(rule), 1) => rule.replace = text.into(),
            (Rule::Clean(rule), _) => rule.app = maybe,
        }
    }
}

fn rules_of(settings: &Settings, list: &str) -> Vec<Rule> {
    let named = |names: &[String]| names.iter().cloned().map(Rule::Name).collect();
    match list {
        "only-apps" => named(&settings.only_apps),
        "skip-windows" => named(&settings.skip_windows),
        "skip-pages" => named(&settings.skip_pages),
        "skip-patterns" => {
            let rules = settings.skip_patterns.iter().cloned();
            rules.map(Rule::Pattern).collect()
        }
        "app-formats" => {
            let rules = settings.app_formats.iter().cloned();
            rules.map(Rule::Formats).collect()
        }
        "file-rules" => settings
            .file_rules
            .iter()
            .cloned()
            .map(Rule::File)
            .collect(),
        "clean-replace" => {
            let rules = settings.clean_replace.iter().cloned();
            rules.map(Rule::Clean).collect()
        }
        _ => named(&settings.skip_apps),
    }
}

fn set_rules(settings: &mut Settings, list: &str, rules: Vec<Rule>) {
    macro_rules! all {
        ($kind:ident) => {{
            let rules = rules.into_iter().filter_map(|rule| match rule {
                Rule::$kind(rule) => Some(rule),
                _ => None,
            });
            rules.collect()
        }};
    }
    match list {
        "only-apps" => settings.only_apps = all!(Name),
        "skip-windows" => settings.skip_windows = all!(Name),
        "skip-pages" => settings.skip_pages = all!(Name),
        "skip-patterns" => settings.skip_patterns = all!(Pattern),
        "app-formats" => settings.app_formats = all!(Formats),
        "file-rules" => settings.file_rules = all!(File),
        "clean-replace" => settings.clean_replace = all!(Clean),
        _ => settings.skip_apps = all!(Name),
    }
}

fn every_list() -> impl Iterator<Item = &'static str> {
    KINDS.iter().flat_map(|(_, lists)| *lists).copied()
}

#[derive(Clone)]
struct Kept {
    id: i32,
    rule: Rule,
    /// Somebody added it and has not closed it on purpose since.
    unfinished: bool,
    /// The rule with a text that stood in a field when the window went away. It does not count until
    /// it is handed over.
    typed: Option<Rule>,
}

impl Kept {
    /// It is on the screen but not in the settings. A new rule without a text is none yet. One for
    /// clean-up would remove what it finds until its replacement is written, so it waits for that or
    /// until somebody closes it and means it like this.
    fn waits(&self) -> bool {
        let removes = matches!(&self.rule, Rule::Clean(rule) if rule.replace.is_empty());
        self.unfinished && (removes || self.rule.is_blank())
    }

    /// The rule with another text in one of its fields, or the key of the sentence that says why the
    /// text is not taken.
    fn with(&self, field: usize, text: &str) -> Result<Rule, &'static str> {
        let mut rule = self.rule.clone();
        rule.write(field, text);
        // Only a new one may be without its text. What protected something would be gone otherwise.
        let loses = !self.rule.lacks_something() && rule.lacks_something()
            || !self.rule.is_blank() && rule.is_blank();
        match loses && text.trim().is_empty() {
            true => Err("rules.unfinished"),
            false => Ok(rule),
        }
    }
}

/// The rule that was removed last.
struct Gone {
    list: &'static str,
    at: usize,
    kept: Kept,
}

/// The id of a list with its rules and those that are ready-made.
type Shown = (&'static str, Rc<VecModel<RuleRow>>, Rc<VecModel<ReadyRule>>);

struct Desk {
    lang: Lang,
    /// What is saved and in force.
    loaded: Loaded,
    compiled: Compiled,
    /// The rules of each list as the screen has them. `loaded` has the same in the same order, but
    /// not one that `waits`.
    rules: HashMap<&'static str, Vec<Kept>>,
    last_id: i32,
    /// What is wrong with those for clean-up that wait.
    wrong: HashMap<i32, SharedString>,
    gone: Option<Gone>,
    clip: Option<Tested>,
    /// The test takes longer than until the next key.
    slow: bool,

    kinds: Rc<VecModel<RuleKind>>,
    switches: Rc<VecModel<RuleSwitch>>,
    /// Of the kind that is shown.
    shown: Vec<Shown>,
    lists: Rc<VecModel<RuleList>>,
    fields: Rc<VecModel<RuleField>>,
    parts: Rc<VecModel<RuleSwitch>>,
    open: i32,
}

/// Changes only the rows that differ, so that the others keep the focus.
fn bring<T: Clone + PartialEq + 'static>(
    model: &VecModel<T>,
    rows: Vec<T>,
    same: impl Fn(&T, &T) -> bool,
) {
    let (mut at, count) = (0, rows.len());
    while let Some(old) = model.row_data(at) {
        if rows.iter().any(|row| same(row, &old)) {
            at += 1;
        } else {
            model.remove(at);
        }
    }
    for (at, row) in rows.into_iter().enumerate() {
        match model.row_data(at) {
            Some(old) if old == row => {}
            Some(old) if same(&old, &row) => model.set_row_data(at, row),
            _ => model.insert(at, row),
        }
    }
    // Left over from rows that changed places.
    while model.row_count() > count {
        model.remove(count);
    }
}

impl Desk {
    fn new(settings: Settings, lang: Lang) -> Desk {
        let folder = tempfile::tempdir().unwrap();
        let loaded = Settings::load(folder.path());
        let mut desk = Desk {
            compiled: compile(&loaded, &lang),
            lang,
            loaded,
            rules: HashMap::new(),
            last_id: 0,
            wrong: HashMap::new(),
            gone: None,
            clip: None,
            slow: false,
            kinds: Rc::default(),
            switches: Rc::default(),
            shown: Vec::new(),
            lists: Rc::default(),
            fields: Rc::default(),
            parts: Rc::default(),
            open: 0,
        };
        desk.take_settings(settings);
        desk
    }

    fn next_id(&mut self) -> i32 {
        self.last_id += 1;
        self.last_id
    }

    /// Before the screen opens, and after every change of the settings that was not made here. A
    /// rule that is still the same keeps its id. True if the one that somebody writes in is gone.
    /// Then the screen has to open again.
    fn take_settings(&mut self, settings: Settings) -> bool {
        self.loaded.settings = settings;
        for list in every_list() {
            let old = self.rules.remove(list).unwrap_or_default();
            let (waiting, mut old): (Vec<_>, Vec<_>) = old.into_iter().partition(Kept::waits);
            let mut rules = Vec::new();
            for rule in rules_of(&self.loaded.settings, list) {
                let same = old.iter().position(|kept| kept.rule == rule);
                rules.push(match same {
                    Some(at) => old.remove(at),
                    None => Kept {
                        id: self.next_id(),
                        rule,
                        unfinished: false,
                        typed: None,
                    },
                });
            }
            rules.extend(waiting);
            self.rules.insert(list, rules);
        }
        self.change();
        self.open != 0 && self.find(self.open).is_none()
    }

    fn all(&self, list: &str) -> &[Kept] {
        self.rules.get(list).map_or(&[], |rules| rules)
    }

    /// Those of the settings, at the places that `compiled` gives them.
    fn in_force(&self, list: &str) -> impl Iterator<Item = &Kept> {
        let all = self.all(list).iter();
        all.filter(|kept| !kept.waits())
    }

    /// The list and the row of a rule. It may be gone.
    fn find(&self, id: i32) -> Option<(&'static str, usize)> {
        self.rules.iter().find_map(|(list, rules)| {
            let at = rules.iter().position(|kept| kept.id == id)?;
            Some((*list, at))
        })
    }

    fn kept_mut(&mut self, id: i32) -> Option<&mut Kept> {
        self.rules.values_mut().flatten().find(|kept| kept.id == id)
    }

    /// Nothing that was removed before can be put back after it.
    fn change(&mut self) {
        self.gone = None;
        self.commit();
    }

    fn commit(&mut self) {
        for list in every_list() {
            let rules = self.in_force(list).map(|kept| kept.rule.clone());
            let rules = rules.collect();
            set_rules(&mut self.loaded.settings, list, rules);
        }
        let waiting = self.all("clean-replace").iter().filter(|kept| kept.waits());
        let waiting: Vec<_> = waiting
            .filter_map(|kept| match &kept.rule {
                Rule::Clean(rule) => Some((kept.id, rule.clone())),
                _ => None,
            })
            .collect();
        self.wrong.clear();
        if !waiting.is_empty() {
            let first = self.loaded.settings.clean_replace.len();
            let rules = waiting.iter().map(|(_, rule)| rule.clone());
            self.loaded.settings.clean_replace.extend(rules);
            let compiled = compile(&self.loaded, &self.lang);
            let wrong = |at| problem(&compiled, "clean-replace", Some(at));
            let places = waiting.iter().zip(first..);
            self.wrong = places.map(|((id, _), at)| (*id, wrong(at))).collect();
            self.loaded.settings.clean_replace.truncate(first);
        }
        self.compiled = compile(&self.loaded, &self.lang);
    }

    fn kind(&self, at: usize) -> RuleKind {
        let lang = &self.lang;
        let Some((id, lists)) = KINDS.get(at) else {
            return RuleKind {
                id: "test".into(),
                name: describe(lang, "rule-test").label,
                apart: true,
                ..Default::default()
            };
        };
        let settings = &self.loaded.settings;
        let mut rules: usize = lists.iter().map(|list| self.in_force(list).count()).sum();
        if *id == "clean" {
            let switches = [
                settings.clean_links,
                settings.clean_empty_lines,
                settings.clean_line_ends,
            ];
            rules += switches.iter().filter(|on| **on).count();
        }
        // A list without a rule that can be used is a problem of its own.
        let problems = self.compiled.problems.iter();
        let (single, whole): (Vec<_>, Vec<_>) = problems
            .filter(|p| lists.contains(&p.list))
            .partition(|p| p.at.is_some());
        let unused = single.len().max(whole.len());
        let note = match unused {
            0 => String::new(),
            _ => lang.count("rules-screen.unused", unused as u64, &[]),
        };
        let mut spoken = lang.count("rules-screen.rules", rules as u64, &[]);
        if unused > 0 {
            spoken = format!("{spoken}, {note}");
        }
        RuleKind {
            id: (*id).into(),
            name: say(lang, id),
            section: match *id {
                "apps" => say(lang, "not-saved"),
                "formats" => say(lang, "saved-otherwise"),
                _ => "".into(),
            },
            apart: false,
            count: match rules {
                0 => "".into(),
                _ => rules.to_string().into(),
            },
            note: note.into(),
            spoken: spoken.into(),
        }
    }

    fn format_names(&self, names: &[&str]) -> String {
        let names = names.iter().map(|name| {
            match FORMATS
                .iter()
                .any(|(short, _)| short.eq_ignore_ascii_case(name))
            {
                true => {
                    say(&self.lang, &format!("format.{}", name.to_ascii_lowercase())).to_string()
                }
                false => name.to_string(),
            }
        });
        names.collect::<Vec<_>>().join(", ")
    }

    /// What a person calls the rule, and whether that is a pattern.
    fn name(&self, rule: &Rule) -> (SharedString, bool) {
        let (list, pattern) = match rule {
            Rule::Name(name) => return (name.into(), false),
            Rule::Formats(rule) => return (rule.app.as_str().into(), false),
            Rule::Pattern(rule) => ("skip-patterns", &rule.pattern),
            Rule::Clean(rule) => ("clean-replace", &rule.pattern),
            Rule::File(rule) => match &rule.pattern {
                Some(pattern) => ("file-rules", pattern),
                None => return (rule.app.clone().unwrap_or_default().into(), false),
            },
        };
        let mut ready = READY.iter().filter(|ready| ready.list == list);
        match ready.find(|ready| ready.pattern == pattern) {
            Some(ready) => (say(&self.lang, &format!("ready-made.{}", ready.key)), false),
            None => (quoted(pattern).into(), true),
        }
    }

    /// What a ready-made rule takes beyond its name.
    fn also(&self, pattern: &str) -> Option<String> {
        let is_it = |ready: &Ready| ready.key == "passwords" && ready.pattern == pattern;
        let found = READY.iter().any(is_it);
        found.then(|| say(&self.lang, "ready-made.passwords-also").into())
    }

    fn detail(&self, rule: &Rule) -> String {
        let lang = &self.lang;
        let mut parts = Vec::new();
        let app = match rule {
            Rule::Name(_) => None,
            Rule::Pattern(rule) => {
                parts.extend(self.also(&rule.pattern));
                rule.app.as_ref()
            }
            Rule::Clean(rule) => {
                let text = rule.replace.as_str();
                if rule.pattern.is_empty() {
                } else if text.is_empty() {
                    parts.push(say(lang, "removed").to_string());
                } else if text.chars().all(|letter| letter == ' ') {
                    let spaces = text.chars().count() as u64;
                    parts.push(lang.count("rules-screen.spaces", spaces, &[]));
                } else {
                    let text = quoted(text);
                    parts.push(say_with(lang, "becomes", &[("text", &text)]).to_string());
                }
                rule.app.as_ref()
            }
            Rule::Formats(rule) => {
                let (formats, rest) = formats(rule);
                let named = |on| -> Vec<&str> {
                    let chosen = formats.iter().filter(|(_, is_on)| *is_on == on);
                    chosen.map(|(name, _)| *name).collect()
                };
                let (on, off) = (named(true), named(false));
                if !rest {
                    parts.push(self.format_names(&on));
                } else if !off.is_empty() {
                    let names = self.format_names(&off);
                    parts.push(say_with(lang, "without", &[("formats", &names)]).to_string());
                }
                None
            }
            Rule::File(rule) => {
                if !rule.group.is_empty() {
                    let group = rule.group.join(" / ");
                    parts.push(say_with(lang, "into", &[("group", &group)]).to_string());
                }
                rule.app.as_ref().filter(|_| rule.pattern.is_some())
            }
        };
        if let Some(app) = app {
            parts.push(say_with(lang, "only-in", &[("app", app)]).to_string());
        }
        parts.join(", ")
    }

    fn rows(&self, list: &'static str) -> Vec<RuleRow> {
        let mut places = 0..;
        let row = |kept: &Kept| {
            let (name, code) = self.name(&kept.rule);
            let waits = kept.waits();
            let wrong = match waits {
                true => self.wrong.get(&kept.id).cloned().unwrap_or_default(),
                false => problem(&self.compiled, list, places.next()),
            };
            RuleRow {
                id: kept.id,
                name,
                code,
                // One that waits removes nothing.
                detail: match waits {
                    true => "".into(),
                    false => self.detail(&kept.rule).into(),
                },
                problem: match waits && wrong.is_empty() && self.open != kept.id {
                    true => self.lang.say("rules.unfinished", &[]).into(),
                    false => wrong,
                },
                pending: match kept.typed.is_some() && !waits {
                    true => say(&self.lang, "pending"),
                    false => "".into(),
                },
            }
        };
        self.all(list).iter().map(row).collect()
    }

    fn ready(&self, list: &str) -> Vec<ReadyRule> {
        let has = |pattern: &str| {
            self.all(list).iter().any(|kept| match &kept.rule {
                Rule::Pattern(rule) => rule.pattern == pattern,
                Rule::Clean(rule) => rule.pattern == pattern,
                Rule::File(rule) => rule.pattern.as_deref() == Some(pattern),
                _ => false,
            })
        };
        let left = READY.iter().filter(|r| r.list == list && !has(r.pattern));
        left.map(|ready| ReadyRule {
            id: ready.key.into(),
            name: say(&self.lang, &format!("ready-made.{}", ready.key)),
            sample: match self.also(ready.pattern) {
                Some(also) => format!("{}, {also}", ready.sample).into(),
                None => ready.sample.into(),
            },
        })
        .collect()
    }

    fn list_row(&self, (list, rules, ready): &Shown) -> RuleList {
        let gone = self.gone.as_ref().filter(|gone| gone.list == *list);
        RuleList {
            id: (*list).into(),
            help: describe(&self.lang, list),
            problem: problem(&self.compiled, list, None),
            add: say(&self.lang, &format!("add.{list}")),
            rules: rules.clone().into(),
            ready: ready.clone().into(),
            gone: gone.map_or("".into(), |gone| {
                let name = match self.name(&gone.kept.rule).0 {
                    name if name.is_empty() => say(&self.lang, "unnamed"),
                    name => name,
                };
                let short = &name[..cut(&name, 60)];
                let more = if short.len() < name.len() {
                    "\u{2026}"
                } else {
                    ""
                };
                let short = format!("{short}{more}");
                say_with(&self.lang, "taken-out", &[("rule", &short)])
            }),
            gone_at: gone.map_or(-1, |gone| gone.at as i32),
        }
    }

    fn switch_rows(&self) -> Vec<RuleSwitch> {
        let settings = &self.loaded.settings;
        let state = settings_view::State::default();
        let sections = settings_view::sections(settings, state, &self.lang);
        let rows = CLEAN_SWITCHES.iter().map(|id| {
            let item = settings_view::item(&sections, id).expect("a setting");
            RuleSwitch {
                id: (*id).into(),
                help: describe(&self.lang, id),
                on: item.widget == settings_view::Widget::Switch(true),
                held: item.held.clone().unwrap_or_default().into(),
                locked: false,
            }
        });
        rows.collect()
    }

    fn field_rows(&self, list: &str, rule: &Rule) -> Vec<RuleField> {
        let lang = &self.lang;
        let field = |key: &str, value: &str| RuleField {
            help: Help {
                label: say(lang, &format!("field.{key}")),
                description: match key {
                    "only-app" => "".into(),
                    _ => say(lang, &format!("field.{key}-help")),
                },
                cost: "".into(),
            },
            value: value.into(),
            pending: false,
            hint: match key {
                "only-app" => say(lang, "every-app"),
                _ => "".into(),
            },
            code: key == "pattern" && matches!(rule, Rule::Pattern(_) | Rule::Clean(_)),
        };
        let app = |app: &Option<String>| field("only-app", app.as_deref().unwrap_or(""));
        match rule {
            Rule::Pattern(rule) => vec![field("pattern", &rule.pattern), app(&rule.app)],
            Rule::Formats(rule) => vec![field("app", &rule.app)],
            Rule::File(rule) => vec![
                field("pattern", rule.pattern.as_deref().unwrap_or("")),
                app(&rule.app),
                field("group", &rule.group.join(" / ")),
            ],
            Rule::Clean(rule) => vec![
                field("pattern", &rule.pattern),
                field("replace", &rule.replace),
                app(&rule.app),
            ],
            Rule::Name(name) => match list {
                "skip-windows" => vec![field("title", name)],
                "skip-pages" => vec![field("page", name)],
                _ => vec![field("app", name)],
            },
        }
    }

    /// Those of an open rule. What was typed before the window went away stands there again.
    fn open_fields(&self, list: &str, kept: &Kept) -> Vec<RuleField> {
        let mut rows = self.field_rows(list, kept.typed.as_ref().unwrap_or(&kept.rule));
        for (row, old) in rows.iter_mut().zip(self.field_rows(list, &kept.rule)) {
            row.pending = row.value != old.value;
        }
        rows
    }

    fn part_rows(&self, rule: &Rule) -> Vec<RuleSwitch> {
        let Rule::Formats(rule) = rule else {
            return Vec::new();
        };
        let (formats, rest) = formats(rule);
        let only = formats.iter().filter(|(_, on)| *on).count() + usize::from(rest) == 1;
        let row = |id: &str, name: SharedString, on: bool| RuleSwitch {
            id: id.into(),
            help: Help {
                label: name,
                ..Default::default()
            },
            on,
            held: match on && only {
                true => say(&self.lang, "last-format"),
                false => "".into(),
            },
            locked: on && only,
        };
        let named = formats.iter();
        let mut rows: Vec<_> = named
            .map(|(name, on)| row(name, self.format_names(&[*name]).into(), *on))
            .collect();
        rows.push(row("rest", say(&self.lang, "format.rest"), rest));
        rows
    }

    /// The key of the sentence that says why the text is not taken.
    fn edit(&mut self, id: i32, field: usize, text: &str) -> Result<(), &'static str> {
        let kept = self.kept_mut(id).ok_or("rules-screen.gone")?;
        let rule = kept.with(field, text)?;
        kept.typed = None;
        if rule != kept.rule {
            kept.rule = rule;
            self.commit();
        }
        Ok(())
    }

    /// The window went away while this text stands in a field. A new rule takes it, since the person
    /// may be gone for good. One that is in force goes on as it was, because a letter typed over its
    /// pattern can match nearly every copy. One for clean-up must not begin to change copies either.
    fn look_away(&mut self, id: i32, field: usize, text: &str) {
        let Some(kept) = self.kept_mut(id).filter(|kept| kept.unfinished) else {
            return;
        };
        if let Ok(rule) = kept.with(field, text)
            && !rule.rewrites()
        {
            kept.typed = None;
            kept.rule = rule;
            self.commit();
        }
    }

    /// Without Enter or Esc. What does not count yet stays with the rule.
    fn put_aside(&mut self, id: i32, field: Option<usize>, text: &str) {
        if let Some(field) = field {
            self.look_away(id, field, text);
        }
        self.open = 0;
        let Some(kept) = self.kept_mut(id) else {
            return;
        };
        let typed = field.and_then(|field| kept.with(field, text).ok());
        kept.typed = typed.filter(|rule| *rule != kept.rule);
        kept.unfinished = kept.waits();
        if kept.unfinished && kept.rule.is_blank() {
            self.remove(id);
        }
    }

    /// Back to the text that counts.
    fn drop_typed(&mut self, id: i32) {
        if let Some(kept) = self.kept_mut(id) {
            kept.typed = None;
        }
    }

    fn switch_part(&mut self, id: i32, part: &str, on: bool) {
        let Some(Rule::Formats(rule)) = self.kept_mut(id).map(|kept| &mut kept.rule) else {
            return;
        };
        let (named, mut rest) = formats(rule);
        let mut named: Vec<_> = named
            .into_iter()
            .map(|(name, on)| (name.to_string(), on))
            .collect();
        if part == "rest" {
            rest = on;
        }
        for (name, is_on) in &mut named {
            // `text/*` cannot stay off when HTML goes on.
            if name == part || covers(name, part) || covers(part, name) {
                *is_on = on;
            }
        }
        let of = |wanted: bool| {
            let chosen = named.iter().filter(move |(_, on)| *on == wanted);
            chosen.map(|(name, _)| name.clone()).collect()
        };
        (rule.keep, rule.skip) = match rest {
            true => (Vec::new(), of(false)),
            false => (of(true), Vec::new()),
        };
        self.change();
    }

    fn push(&mut self, list: &str, rule: Rule, unfinished: bool) -> i32 {
        let id = self.next_id();
        match self.rules.get_mut(list) {
            Some(rules) => rules.push(Kept {
                id,
                rule,
                unfinished,
                typed: None,
            }),
            None => return 0,
        }
        id
    }

    /// The screen opens it at once.
    fn add(&mut self, list: &str) -> i32 {
        self.open = self.push(list, Rule::new(list), true);
        self.open
    }

    fn take(&mut self, list: &str, key: &str) -> i32 {
        let Some(ready) = READY.iter().find(|r| r.list == list && r.key == key) else {
            return 0;
        };
        let pattern = ready.pattern.to_string();
        let rule = match list {
            "file-rules" => Rule::File(FileRule {
                app: None,
                pattern: Some(pattern),
                group: vec![say(&self.lang, &format!("ready-made.{key}-group")).into()],
            }),
            "clean-replace" => Rule::Clean(CleanReplace {
                pattern,
                replace: ready.replace.into(),
                app: None,
            }),
            _ => Rule::Pattern(PatternRule { pattern, app: None }),
        };
        let id = self.push(list, rule, false);
        self.change();
        id
    }

    fn remove(&mut self, id: i32) {
        let Some((list, at)) = self.find(id) else {
            return;
        };
        if self.open == id {
            self.open = 0;
        }
        let Some(rules) = self.rules.get_mut(list) else {
            return;
        };
        let kept = rules.remove(at);
        // Of a new one without a text there is nothing to put back.
        if !(kept.unfinished && kept.rule.is_blank()) {
            self.gone = Some(Gone { list, at, kept });
            self.commit();
        }
    }

    fn put_back(&mut self) {
        if let Some(gone) = self.gone.take()
            && let Some(rules) = self.rules.get_mut(gone.list)
        {
            rules.insert(gone.at.min(rules.len()), gone.kept);
            self.commit();
        }
    }

    /// On purpose.
    fn close(&mut self, id: i32) {
        self.open = 0;
        let Some(kept) = self.kept_mut(id) else {
            return;
        };
        kept.typed = None;
        if kept.unfinished && kept.rule.is_blank() {
            self.remove(id);
            return;
        }
        let waited = kept.waits();
        kept.unfinished = false;
        if waited {
            self.commit();
        }
    }

    /// The verdict with the rules by name. `RuleTest::verdict` only says "a rule".
    fn verdict(&self, tested: &Tested, found: &RuleTest) -> SharedString {
        let lang = &self.lang;
        let named = |lists: &[&str]| {
            let steps = found.steps.iter().filter(|s| lists.contains(&s.list));
            let names: Vec<_> = steps
                .map(|s| self.step_name(s.list, s.at).0.to_string())
                .collect();
            names.join(", ")
        };
        match &found.outcome {
            Outcome::LeftOut { .. } if !found.steps.is_empty() => {
                let step = &found.steps[0];
                let rule = self.step_name(step.list, step.at).0;
                say_with(lang, "test.left-out", &[("rule", &rule)])
            }
            Outcome::Save {
                capture,
                partly: false,
                group,
                cleaned,
                ..
            } => {
                let dropped: Vec<&str> = tested
                    .capture
                    .formats
                    .iter()
                    .filter(|f| !capture.formats.contains(f))
                    .map(|f| {
                        let short = FORMATS.iter().find(|(_, name)| *name == f.name);
                        short.map_or(f.name.as_str(), |(short, _)| short)
                    })
                    .collect();
                let formats = self.format_names(&dropped);
                match (dropped.is_empty(), cleaned, group) {
                    (false, Some(_), _) => {
                        say_with(lang, "test.fewer-changed", &[("formats", &formats)])
                    }
                    (false, None, _) => {
                        let rule = named(&["app-formats"]);
                        let values = [("formats", formats.as_str()), ("rule", &rule)];
                        say_with(lang, "test.fewer", &values)
                    }
                    (true, Some(_), _) => {
                        let mut lists = CLEAN_SWITCHES.to_vec();
                        lists.push("clean-replace");
                        say_with(lang, "test.changed", &[("rule", &named(&lists))])
                    }
                    (true, None, Some(group)) => {
                        let group = group.join(" / ");
                        say_with(lang, "test.saved-into", &[("group", &group)])
                    }
                    (true, None, None) => say(lang, "test.saved"),
                }
            }
            _ => found.verdict.as_str().into(),
        }
    }

    /// The name of what did something, the list it is in, and its id. A switch is in no list and has
    /// the id 0.
    fn step_name(&self, list: &str, at: Option<usize>) -> (SharedString, SharedString, i32) {
        let label = describe(&self.lang, list).label;
        match at {
            Some(at) => match self.in_force(list).nth(at) {
                Some(kept) => (self.name(&kept.rule).0, label, kept.id),
                None => ("".into(), label, 0),
            },
            None => (label, "".into(), 0),
        }
    }

    /// The test runs off the window's thread, since patterns can take a while.
    fn start_test(&self, rules: &Rules) {
        rules.set_steps(ModelRc::new(VecModel::<RuleStep>::default()));
        rules.set_notes(ModelRc::new(VecModel::<SharedString>::default()));
        rules.set_result("".into());
        rules.set_tested("".into());
        let key = match self.clip {
            Some(_) => "test.checking",
            None => "test.nothing",
        };
        rules.set_verdict(say(&self.lang, key));
        if !self.slow {
            self.show_test(rules);
        }
    }

    fn show_test(&self, rules: &Rules) {
        let lang = &self.lang;
        let Some(tested) = &self.clip else {
            return;
        };
        let found = self
            .compiled
            .test(tested.capture.clone(), &tested.source, lang);
        let text = found.text.clone().unwrap_or_default();
        let steps = found.steps.iter().map(|step| {
            let kind = KINDS
                .iter()
                .position(|(_, lists)| lists.contains(&step.list));
            let (name, place, rule) = self.step_name(step.list, step.at);
            let (shown, marked) = match &step.matched {
                Some(range) => excerpt(&text, range.clone()),
                None => (String::new(), 0..0),
            };
            let matched = say_with(lang, "test.matched", &[("text", &shown[marked.clone()])]);
            RuleStep {
                kind: kind.unwrap_or(TEST - 1) as i32,
                rule,
                help: Help {
                    label: name,
                    description: step.sentence.as_str().into(),
                    cost: "".into(),
                },
                place,
                from: marked.start as i32,
                to: marked.end as i32,
                rtl: is_rtl(&text),
                excerpt: shown.into(),
                spoken: matched,
            }
        });
        rules.set_steps(ModelRc::new(steps.collect::<VecModel<_>>()));
        rules.set_verdict(self.verdict(tested, &found));
        let app = tested.source.program.clone().or(tested.source.path.clone());
        let line = text.lines().find(|line| !line.trim().is_empty());
        let about: Vec<String> = [app, line.map(|line| line.trim().to_string())]
            .into_iter()
            .flatten()
            .collect();
        rules.set_tested(about.join(": ").into());
        if let Outcome::Save {
            cleaned: Some(cleaned),
            ..
        } = &found.outcome
        {
            let change = first_change(&text, cleaned);
            rules.set_result(excerpt(cleaned, change..change).0.into());
            rules.set_result_rtl(is_rtl(cleaned));
        }
        let notes = found.notes.iter().map(SharedString::from);
        rules.set_notes(ModelRc::new(notes.collect::<VecModel<_>>()));
    }

    /// Everything that a change of the rules can change on the screen.
    fn draw(&self, rules: &Rules) {
        let kinds = (0..=TEST).map(|at| self.kind(at)).collect();
        bring(&self.kinds, kinds, |a, b| a.id == b.id);
        for (list, rows, ready) in &self.shown {
            bring(rows, self.rows(list), |a, b| a.id == b.id);
            bring(ready, self.ready(list), |a, b| a.id == b.id);
        }
        let lists = self.shown.iter().map(|shown| self.list_row(shown));
        bring(&self.lists, lists.collect(), |a, b| a.id == b.id);
        if self.switches.row_count() > 0 {
            bring(&self.switches, self.switch_rows(), |a, b| a.id == b.id);
        }
        if let Some((list, at)) = self.find(self.open) {
            let kept = &self.all(list)[at];
            let same = |a: &RuleField, b: &RuleField| a.help.label == b.help.label;
            bring(&self.fields, self.open_fields(list, kept), same);
            bring(&self.parts, self.part_rows(&kept.rule), |a, b| a.id == b.id);
        }
        // Without the settings it is not known what to leave out, and no rule is to blame for that.
        let (paused, go_on) = match (self.loaded.pause_recording, self.compiled.paused()) {
            (true, _) => (
                self.lang.say("rules.unread-settings", &[]).into(),
                say(&self.lang, "go-on"),
            ),
            (false, true) => (self.lang.say("rules.paused", &[]).into(), "".into()),
            (false, false) => ("".into(), "".into()),
        };
        rules.set_paused(paused);
        rules.set_go_on(go_on);
    }

    fn show_kind(&mut self, rules: &Rules, id: &str) {
        let of_kind = KINDS.iter().find(|(kind, _)| *kind == id);
        let shown = of_kind.map_or(&[][..], |(_, lists)| *lists);
        self.shown = shown
            .iter()
            .map(|list| (*list, Rc::default(), Rc::default()))
            .collect();
        self.lists = Rc::default();
        let switches = match id {
            "clean" => self.switch_rows(),
            _ => Vec::new(),
        };
        self.switches = Rc::new(VecModel::from(switches));
        rules.set_switches(self.switches.clone().into());
        self.draw(rules);
        rules.set_lists(self.lists.clone().into());
        if id == "test" {
            self.start_test(rules);
        }
    }

    fn show_rule(&mut self, rules: &Rules, id: i32) {
        self.open = id;
        // New ones, because the fields of another rule may have the same names.
        self.fields = Rc::default();
        self.parts = Rc::default();
        if let Some((list, at)) = self.find(id) {
            let kept = &self.all(list)[at];
            self.fields.extend(self.open_fields(list, kept));
            self.parts.extend(self.part_rows(&kept.rule));
        }
        rules.set_fields(self.fields.clone().into());
        rules.set_parts(self.parts.clone().into());
    }
}

/// The sentence for a rule at a place of its list, or for the list as a whole.
fn problem(compiled: &Compiled, list: &str, at: Option<usize>) -> SharedString {
    let mut problems = compiled.problems.iter();
    let found = problems.find(|p| p.list == list && p.at == at);
    found.map_or("".into(), |p| p.sentence.as_str().into())
}

/// Whether a name that somebody wrote by hand stands for one of the common formats too.
/// shortcut: knows one `*` and no `?`. Use `glob_match` of the core when it is public.
fn covers(name: &str, format: &str) -> bool {
    let Some((short, full)) = FORMATS.iter().find(|(short, _)| *short == format) else {
        return false;
    };
    let name = name.trim().to_ascii_lowercase();
    match name.split_once('*') {
        Some((start, end)) => {
            let fits = full.len() >= start.len() + end.len();
            fits && full.starts_with(start) && full.ends_with(end)
        }
        None => name == *short || name == *full,
    }
}

/// The formats a rule names and the five common ones, each with whether it is saved, and whether
/// all others are.
fn formats(rule: &AppFormats) -> (Vec<(&str, bool)>, bool) {
    let has = |list: &[String], name: &str| {
        let mut list = list.iter();
        list.any(|other| other.eq_ignore_ascii_case(name) || covers(other, name))
    };
    let mut names: Vec<&str> = FORMATS.iter().map(|(short, _)| *short).collect();
    for name in rule.keep.iter().chain(&rule.skip) {
        let mut known = names.iter();
        let is_known = |other: &&str| {
            other.eq_ignore_ascii_case(name) || !name.contains('*') && covers(name, other)
        };
        if !known.any(is_known) {
            names.push(name);
        }
    }
    let rest = rule.keep.is_empty();
    let named = names.into_iter().map(|name| {
        let on = (rest || has(&rule.keep, name)) && !has(&rule.skip, name);
        (name, on)
    });
    (named.collect(), rest)
}

fn connect(frame: &Frame, desk: &Rc<RefCell<Desk>>) {
    let rules = frame.global::<Rules>();
    {
        let desk = desk.borrow();
        let lang = &desk.lang;
        rules.set_title(lang.area(help::Area::Recording).into());
        rules.set_ready_label(say(lang, "ready"));
        rules.set_unnamed(say(lang, "unnamed"));
        rules.set_undo(say(lang, "undo"));
        rules.set_result_label(say(lang, "test.result"));
        rules.set_notes_label(say(lang, "test.notes"));
        rules.set_remove(Help {
            label: say(lang, "remove"),
            ..Default::default()
        });
        rules.set_kinds(desk.kinds.clone().into());
        desk.draw(&rules);
    }

    macro_rules! on {
        ($set:ident, |$desk:ident, $rules:ident $(, $arg:ident)*| $body:expr) => {{
            let (desk, frame) = (desk.clone(), frame.as_weak());
            rules.$set(move |$($arg),*| {
                let frame = frame.unwrap();
                let $rules = frame.global::<Rules>();
                let $desk = &mut *desk.borrow_mut();
                $body
            });
        }};
    }
    on!(on_chose, |desk, rules, kind| desk.show_kind(&rules, &kind));
    on!(on_switched, |desk, rules, id, on| {
        let set = desk.loaded.settings.set(&id, on.into());
        set.expect("a switch");
        desk.change();
        desk.draw(&rules);
    });
    on!(on_went_on, |desk, rules| {
        desk.loaded.pause_recording = false;
        desk.commit();
        desk.draw(&rules);
        if rules.get_kind() == TEST as i32 {
            desk.start_test(&rules);
        }
    });
    on!(on_added, |desk, rules, list| {
        let id = desk.add(&list);
        desk.draw(&rules);
        id
    });
    on!(on_took, |desk, rules, list, ready| {
        let id = desk.take(&list, &ready);
        desk.draw(&rules);
        id
    });
    on!(on_opened, |desk, rules, id| {
        desk.show_rule(&rules, id);
        desk.draw(&rules);
    });
    on!(on_edited, |desk, rules, id, field, text| {
        match desk.edit(id, field as usize, &text) {
            Ok(()) => {
                desk.draw(&rules);
                true
            }
            Err(why) => {
                rules.set_refusal(desk.lang.say(why, &[]).into());
                false
            }
        }
    });
    on!(on_part_switched, |desk, rules, id, part, on| {
        desk.switch_part(id, &part, on);
        desk.draw(&rules);
    });
    on!(on_looked_away, |desk, rules, id, field, text| {
        desk.look_away(id, field as usize, &text);
        desk.draw(&rules);
    });
    on!(on_dropped, |desk, rules, id| {
        desk.drop_typed(id);
        desk.draw(&rules);
    });
    on!(on_closed, |desk, rules, id| {
        desk.close(id);
        desk.draw(&rules);
    });
    on!(on_put_aside, |desk, rules, id, field, text| {
        desk.put_aside(id, usize::try_from(field).ok(), &text);
        desk.draw(&rules);
    });
    on!(on_removed, |desk, rules, id| {
        desk.remove(id);
        desk.draw(&rules);
    });
    on!(on_undone, |desk, rules| {
        desk.put_back();
        desk.draw(&rules);
    });
    on!(on_left, |desk, rules| {
        desk.gone = None;
        desk.draw(&rules);
    });
}

struct Fixture {
    frame: Frame,
    desk: Rc<RefCell<Desk>>,
    escaped: Rc<RefCell<usize>>,
}

thread_local! {
    /// The time of `Screen`, which has no clock of its own.
    static NOW: Cell<Option<Duration>> = const { Cell::new(None) };
}

fn wait(millis: u64) {
    let time = Duration::from_millis(millis);
    match NOW.get() {
        Some(now) => {
            NOW.set(Some(now + time));
            slint::platform::update_timers_and_animations();
        }
        None => mock_elapsed_time(time),
    }
}

/// A turn for what was typed, and one for what follows from it.
fn turns() {
    wait(2);
    wait(2);
}

impl Fixture {
    fn new(settings: Settings) -> Fixture {
        i_slint_backend_testing::init_no_event_loop();
        Fixture::on_this_platform(settings, "en")
    }

    fn on_this_platform(settings: Settings, language: &str) -> Fixture {
        let frame = Frame::new().unwrap();
        let desk = Desk::new(settings, Lang::new(language, &[]));
        let desk = Rc::new(RefCell::new(desk));
        connect(&frame, &desk);
        frame.global::<Describe>().set_in_place(true);
        let escaped = Rc::new(RefCell::new(0));
        let count = escaped.clone();
        frame.on_escaped(move || *count.borrow_mut() += 1);
        frame.show().unwrap();
        let fixture = Fixture {
            frame,
            desk,
            escaped,
        };
        fixture.send(WindowEvent::WindowActiveChanged(true));
        fixture.frame.invoke_open();
        turns();
        fixture
    }

    fn rules(&self) -> Rules<'_> {
        self.frame.global::<Rules>()
    }

    fn settings(&self) -> Settings {
        self.desk.borrow().loaded.settings.clone()
    }

    fn send(&self, event: WindowEvent) {
        self.frame.window().dispatch_event(event);
        turns();
    }

    /// Right after what came before.
    fn hit(&self, key: impl Into<SharedString>) {
        let text = key.into();
        self.send(WindowEvent::KeyPressed { text: text.clone() });
        self.send(WindowEvent::KeyReleased { text });
    }

    /// After a look at the screen.
    fn press(&self, key: impl Into<SharedString>) {
        wait(500);
        self.hit(key);
    }

    fn times(&self, count: usize, key: Key) {
        for _ in 0..count {
            self.press(key);
        }
    }

    /// The window goes away, and somebody comes back to the screen.
    fn hide(&self) {
        self.frame.invoke_leave();
        self.frame.invoke_open();
        turns();
    }

    /// To the first rule of a kind.
    fn enter_list(&self, kind: &str) {
        self.enter(kind);
        if kind == "clean" {
            self.times(CLEAN_SWITCHES.len(), Key::Tab);
        }
    }

    /// What is saved of a text.
    fn cleaned(&self, text: &str) -> String {
        let desk = self.desk.borrow();
        match desk.compiled.judge(typed(text), &from("Slack.exe")) {
            Outcome::Save { cleaned, .. } => cleaned.unwrap_or(text.into()),
            _ => panic!("no rule leaves it out"),
        }
    }

    /// To the end of the text in a field. On a Mac the key End does not do that.
    fn to_the_end(&self) {
        self.press(Key::RightArrow);
    }

    fn write(&self, text: &str) {
        for letter in text.chars() {
            self.hit(letter);
        }
    }

    fn click(&self, element: &ElementHandle) {
        wait(500);
        self.click_times(element, 1);
    }

    fn click_times(&self, element: &ElementHandle, times: usize) {
        let (at, size) = (element.absolute_position(), element.size());
        // In its first line, since a description may stand below that.
        let middle = (size.height / 2.0).min(12.0);
        let position = LogicalPosition::new(at.x + 30.0, at.y + middle);
        let button = PointerEventButton::Left;
        self.send(WindowEvent::PointerMoved { position });
        for _ in 0..times {
            self.send(WindowEvent::PointerPressed { position, button });
            self.send(WindowEvent::PointerReleased { position, button });
        }
    }

    /// Goes to a kind with the keys and on to its first control.
    fn enter(&self, kind: &str) {
        // From wherever the keys are.
        while self.spot() != RuleSpot::Kind {
            self.hit(Key::Backtab);
        }
        self.press(Key::Home);
        let at = KINDS.iter().position(|(id, _)| *id == kind);
        self.times(at.unwrap_or(TEST), Key::DownArrow);
        self.press(Key::Return);
    }

    fn all(&self, role: AccessibleRole) -> Vec<ElementHandle> {
        ElementQuery::from_root(&self.frame)
            .match_accessible_role(role)
            .find_all()
    }

    fn labels(&self, role: AccessibleRole) -> Vec<String> {
        let all = self.all(role);
        let labels = all.iter().filter_map(|part| part.accessible_label());
        labels.map(String::from).collect()
    }

    fn part(&self, role: AccessibleRole, label: &str) -> ElementHandle {
        let mut found = self.all(role).into_iter();
        let is_it = |part: &ElementHandle| part.accessible_label().is_some_and(|l| l == label);
        found
            .find(is_it)
            .unwrap_or_else(|| panic!("no {role:?} {label}, but {:?}", self.labels(role)))
    }

    fn texts(&self) -> Vec<String> {
        self.labels(AccessibleRole::Text)
    }

    fn says(&self, text: &str) -> bool {
        self.texts().iter().any(|t| t == text)
    }

    /// The names of the rules on the right.
    fn listed(&self) -> Vec<String> {
        let desk = self.desk.borrow();
        let rows = desk.shown.iter().flat_map(|(_, rows, _)| rows.iter());
        rows.map(|row| row.name.to_string()).collect()
    }

    fn drawn(&self) -> usize {
        ElementHandle::find_by_element_type_name(&self.frame, "Face").count()
    }

    fn resize(&self, width: f32, height: f32) {
        let size = LogicalSize::new(width, height);
        self.send(WindowEvent::Resized { size });
    }

    /// True if the rule that somebody writes in is gone.
    fn change_elsewhere(&self, settings: Settings) -> bool {
        let gone = self.desk.borrow_mut().take_settings(settings);
        self.desk.borrow().draw(&self.rules());
        turns();
        gone
    }

    /// As after a settings file that could not be read whole.
    fn unread(&self) {
        self.desk.borrow_mut().loaded.pause_recording = true;
        self.change_elsewhere(self.settings());
    }

    fn spot(&self) -> RuleSpot {
        self.frame.get_spot()
    }

    fn pointer_word(&self, word: &str) -> ElementHandle {
        let mut buttons = self.all(AccessibleRole::Button).into_iter();
        let ends = |part: &ElementHandle| {
            let label = part.accessible_label();
            label.is_some_and(|label| label.ends_with(word))
        };
        buttons.find(ends).unwrap_or_else(|| panic!("no {word}"))
    }

    fn test(&self, capture: Capture, source: Source) {
        self.desk.borrow_mut().clip = Some(Tested { capture, source });
        self.enter("test");
    }
}

fn from(program: &str) -> Source {
    Source {
        program: Some(program.into()),
        ..Default::default()
    }
}

fn copied(formats: &[(&str, &str)]) -> Capture {
    Capture {
        formats: formats
            .iter()
            .map(|(name, data)| Format {
                name: name.to_string(),
                data: data.as_bytes().to_vec(),
            })
            .collect(),
        source_app: None,
        origin: Default::default(),
        at: 0,
    }
}

fn typed(text: &str) -> Capture {
    copied(&[("text/plain", text)])
}

fn pattern(pattern: &str) -> PatternRule {
    PatternRule {
        pattern: pattern.into(),
        app: None,
    }
}

fn ready(key: &str) -> &'static Ready {
    READY.iter().find(|ready| ready.key == key).unwrap()
}

fn strings(texts: &[&str]) -> Vec<String> {
    texts.iter().map(|text| text.to_string()).collect()
}

/// As somebody has them after some weeks.
fn lived_in() -> Settings {
    Settings {
        skip_apps: strings(&["KeePassXC.exe", "1Password.exe", "mstsc.exe"]),
        skip_windows: strings(&["*online banking*"]),
        skip_patterns: vec![
            pattern(ready("cards").pattern),
            pattern(ready("codes").pattern),
            PatternRule {
                pattern: r"\bACME-\d{5}\b".into(),
                app: Some("Slack.exe".into()),
            },
        ],
        app_formats: vec![
            AppFormats {
                app: "winword.exe".into(),
                keep: vec![],
                skip: strings(&["rtf"]),
            },
            AppFormats {
                app: "excel.exe".into(),
                keep: strings(&["text", "html"]),
                skip: vec![],
            },
        ],
        file_rules: vec![
            FileRule {
                app: None,
                pattern: Some(ready("links").pattern.into()),
                group: strings(&["Links"]),
            },
            FileRule {
                app: Some("Code.exe".into()),
                pattern: None,
                group: strings(&["Work", "Snippets"]),
            },
        ],
        clean_links: true,
        clean_replace: vec![CleanReplace {
            pattern: ready("quotes").pattern.into(),
            replace: "\"".into(),
            app: None,
        }],
        ..Default::default()
    }
}

fn long() -> Settings {
    let mut settings = lived_in();
    settings.skip_patterns[1] = pattern(&"internal|confidential|".repeat(9));
    settings.skip_patterns[2].app = Some("A program with a name that is far too long.exe".into());
    settings
}

fn many() -> Settings {
    let mut settings = lived_in();
    let names = [
        "falcon", "harbour", "juniper", "meridian", "osprey", "quartz",
    ];
    let projects = (0..60).map(|n| format!(r"\b{}-\d{{{}}}\b", names[n % 6], n / 6 + 1));
    settings.skip_patterns.extend(projects.map(|p| pattern(&p)));
    settings
}

#[test]
fn the_keyboard_reaches_every_kind() {
    let fixture = Fixture::new(lived_in());
    let names = fixture.labels(AccessibleRole::ListItem);
    assert!(names.contains(&"Apps and windows, 4 rules".to_string()));
    assert!(names.contains(&"KeePassXC.exe".to_string()));

    fixture.press(Key::DownArrow);
    assert_eq!(
        fixture.listed(),
        ["Card numbers", "Codes of six digits", r"\bACME-\d{5}\b"]
    );
    fixture.press(Key::End);
    assert_eq!(fixture.rules().get_kind(), TEST as i32);
    fixture.press(Key::UpArrow);
    assert!(
        fixture
            .labels(AccessibleRole::Switch)
            .contains(&"Remove trackers on copy".to_string())
    );

    // Space works what Tab has reached, and Shift with Tab goes back.
    fixture.press(Key::Tab);
    fixture.press(" ");
    assert!(!fixture.settings().clean_links);
    fixture.press(Key::Backtab);
    fixture.press(Key::Home);
    assert_eq!(fixture.rules().get_kind(), 0);

    fixture.press(Key::Escape);
    assert_eq!(*fixture.escaped.borrow(), 1);
}

#[test]
fn a_ready_made_rule_needs_one_key() {
    let fixture = Fixture::new(Settings::default());
    fixture.enter("text");
    fixture.press(Key::DownArrow);
    fixture.press(Key::Return);
    assert_eq!(
        fixture.settings().skip_patterns,
        [pattern(ready("cards").pattern)]
    );
    assert_eq!(fixture.listed(), ["Card numbers"]);
    // It is offered no more, and the keys are on the new rule.
    assert_eq!(fixture.desk.borrow().ready("skip-patterns").len(), 5);
    // One says before and after that it takes more than its name tells.
    let offer = fixture.part(AccessibleRole::Button, "Passwords with a label");
    let sample = offer.accessible_description().unwrap();
    assert_eq!(sample, "Password: tulip, also in code");
    fixture.click(&offer);
    let taken = "Passwords with a label, also in code";
    fixture.click(&fixture.part(AccessibleRole::ListItem, taken));
    fixture.click(&fixture.part(AccessibleRole::Button, "Remove"));
    fixture.press(Key::Delete);
    assert!(fixture.settings().skip_patterns.is_empty());
    assert_eq!(fixture.desk.borrow().ready("skip-patterns").len(), 6);
}

/// Invented texts in the shapes that a ready-made rule is for. Those that look like keys are in two
/// pieces, because the file would be refused wherever somebody searches for leaked keys.
const FOUND: [(&str, &[&str]); 9] = [
    (
        "cards",
        &[
            "4111111111111111",
            "5500-0000-0000-0004",
            "2223.0000.4841.0010",
            "4111  1111  1111  1111",
            "Visa 4111\u{20}1111\u{20}1111\u{20}1111, 04/28",
            "378282246310005",
            "3782 822463 10005",
            "30569309025904",
            "3056 930902 5904",
            "3566 0020 2036 0505",
            "6222020000000000000",
            "6222 0200 0000 0000 000",
        ],
    ),
    ("codes", &["492817", "492-817", " 492 817\n"]),
    (
        "passwords",
        &[
            "Passwort: tulip",
            "Kennwort = Tulpe49",
            "Passcode: 4711",
            "pw: tulip",
            "DB_PASSWORD=tulip-49",
            "\"password\": \"tulip-49\"",
            "PIN: 4711",
            "{\"pin\": \"471100\"}",
            "PGPASSWORD=tulip",
            "passwd: tulip",
            "DB_PASSWD=tulip-49",
            "dbPassword: tulip",
            "\"dbPassword\": \"tulip\"",
            "user: mira\npwd: tulip",
        ],
    ),
    (
        "keys",
        &[
            concat!("sk-proj-", "Ab3dEf6hIj9kLmNoPqRsTuVwXyZ0123456789"),
            concat!("sk_live_", "51HxAbCdEfGhIjKlMnOpQrSt"),
            concat!("ghp_", "16C7e42F292c6912E7710c838347Ae178B4a"),
            concat!("github", "_pat_11ABCDEFG0aBcDeFgHiJkLmNoPqRsTuVwXyZ"),
            concat!("glpat-", "Ab3dEf6hIj9kLmNoPqRs"),
            concat!("xoxb-", "123456789012-1234567890123-AbCdEfGhIjKl"),
            concat!("export AWS_ACCESS_KEY_ID=ASIA", "IOSFODNN7EXAMPLE"),
            concat!("npm_", "Ab3dEf6hIj9kLmNoPqRsTuVwXyZ012345678"),
            concat!("hf_", "AbCdEfGhIjKlMnOpQrStUvWxYz01234567"),
            concat!(
                "SG.",
                "Ab3dEf6hIj9kLmNoPqRsTu.VwXyZ0123456789AbCdEfGhIjKlMnOpQrStUvWxYz01"
            ),
            concat!("GOCSPX-", "Ab3dEf6hIj9kLmNoPqRsTuVwXyZ0"),
            concat!("AIza", "SyA1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q"),
            concat!(
                "Bearer eyJ",
                "hbGciOiJIUzI1NiJ9.eyJzdWIiOiJtaXJhIn0.c2lnbmF0dXJl"
            ),
        ],
    ),
    (
        "private-keys",
        &[
            concat!("-----BEGIN ", "RSA PRIVATE KEY-----"),
            concat!("-----BEGIN ", "OPENSSH PRIVATE KEY-----"),
            concat!("-----BEGIN ", "PGP PRIVATE KEY BLOCK-----"),
            "PuTTY-User-Key-File-3: ssh-ed25519",
            concat!("---- BEGIN ", "SSH2 ENCRYPTED PRIVATE KEY ----"),
        ],
    ),
    (
        "accounts",
        &[
            "GB29 NWBK 6016 1331 9268 19",
            "DE02120300000000202051",
            "NO9386011117947",
            "NO93 8601 1117 947",
            "FR14 2004 1010 0505 0001 3M02 606",
            "MT84MALT011000012345MTLCAST001S",
        ],
    ),
    (
        "links",
        &["http://localhost:8080/a?b=c", " https://a.org\n"],
    ),
    ("prompts", &["$ cargo test\n$ git push"]),
    ("spaces", &["Seite\u{a0}4"]),
];

/// Ordinary texts that no ready-made rule touches.
const LEFT_ALONE: [&str; 35] = [
    "Could we move Thursday's call to 3 pm? The room is booked until half past two.",
    "Order 492817 arrives on 2026-12-28",
    "2026-12-25 14:02:11.482915",
    "+49 30 901820, +1 (555) 010-9999",
    "1735135331482",
    "20261225140211",
    "1735135331482915267",
    "431544605209788416",
    "2019 2020 2021 2022",
    "2019\n2020\n2021\n2022",
    "3200\t4100\t2800\t5000",
    "4711",
    "git show 3f2a9c1d4b5e6f708192a3b4c5d6e7f8091a2b3c",
    "1b4e28ba-2fa1-11d2-883f-0016d3cca427",
    "SELECT customer_id, count(*) FROM orders GROUP BY 1",
    "It costs $ 40, pinned to the board: see below",
    "$100 per month",
    "Forgot your password? Ask Mira.",
    "The password is in the safe.",
    "Pin: 3 (GPIO 17)",
    "const int LED_PIN = 13;",
    "Spin: 4500 rpm",
    "ppw = 2",
    "%sudo ALL=(ALL) NOPASSWD: ALL",
    "mira ALL=(root) NOPASSWD: /usr/bin/systemctl restart nginx",
    concat!("sk-", "estimator-html-doc-link"),
    "npm_config_user_agent_is_set",
    "hf_text_generation_pipeline",
    "ASIA-PACIFIC-REGION-2026.xlsx",
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIB7e mira@desk",
    "-----BEGIN PUBLIC KEY-----",
    "DE0007164600",
    "RR123456785DE",
    "NL123456789B01, IT12345678901",
    "\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{5de}\u{5d9}\u{5e8}\u{5d4}",
];

/// Ordinary texts that one takes all the same. A pattern that spares them would miss more of what it
/// is for, or nobody could read it.
const KNOWN: [(&str, &str); 6] = [
    ("120000", "codes"),
    ("251225", "codes"),
    ("password: string", "passwords"),
    ("showPassword: boolean", "passwords"),
    ("5000 6000 7000 8000", "cards"),
    ("JD01 1600 0061 2345 6789", "accounts"),
];

#[test]
fn ready_made_rules_find_what_they_promise() {
    let mut desk = Desk::new(Settings::default(), Lang::new("en", &[]));
    for ready in &READY {
        desk.take(ready.list, ready.key);
    }
    assert_eq!(desk.compiled.problems, []);

    let steps = |text: &str| -> Vec<String> {
        let source = from("notepad.exe");
        let found = desk.compiled.test(typed(text), &source, &desk.lang);
        let steps = found.steps.iter();
        steps
            .map(|step| desk.step_name(step.list, step.at).0.to_string())
            .collect()
    };
    let name = |key: &str| say(&desk.lang, &format!("ready-made.{key}")).to_string();
    let mut wrong = Vec::new();
    let mut check = |text: &str, wanted: &[String]| {
        let found = steps(text);
        if found != wanted {
            wrong.push(format!("{text:?} gives {found:?}"));
        }
    };
    for ready in &READY {
        check(ready.sample, &[name(ready.key)]);
    }
    for (key, texts) in FOUND {
        texts.iter().for_each(|text| check(text, &[name(key)]));
    }
    LEFT_ALONE.iter().for_each(|text| check(text, &[]));
    KNOWN
        .iter()
        .for_each(|(text, key)| check(text, &[name(key)]));
    assert_eq!(wrong, [""; 0]);
}

#[test]
fn a_rule_is_written_by_keyboard() {
    let fixture = Fixture::new(Settings::default());
    fixture.enter("text");
    fixture.press(Key::Return);
    // The new rule is open, with the focus in its first field.
    fixture.write(r"\bACME-\d{5}\b");
    fixture.press(Key::Return);
    fixture.write("Slack.exe");
    fixture.press(Key::Return);
    let expected = PatternRule {
        pattern: r"\bACME-\d{5}\b".into(),
        app: Some("Slack.exe".into()),
    };
    assert_eq!(fixture.settings().skip_patterns, [expected]);
    // After the last field it is closed, and the keys are back in the list.
    assert_eq!(fixture.all(AccessibleRole::TextInput).len(), 0);
    let rule = fixture.part(
        AccessibleRole::ListItem,
        r"\bACME-\d{5}\b, only in Slack.exe",
    );
    assert_eq!(rule.accessible_item_selected(), Some(true));

    // Esc closes what is open first, and only then does it leave.
    fixture.press(Key::Return);
    assert_eq!(fixture.all(AccessibleRole::TextInput).len(), 2);
    fixture.press(Key::Escape);
    assert_eq!(fixture.all(AccessibleRole::TextInput).len(), 0);
    assert_eq!(*fixture.escaped.borrow(), 0);
    fixture.press(Key::Escape);
    assert_eq!(*fixture.escaped.borrow(), 1);
}

#[test]
fn a_new_rule_that_stays_empty_goes() {
    let fixture = Fixture::new(Settings::default());
    for (kind, lists) in KINDS {
        fixture.enter(kind);
        // Past the switches.
        if kind == "clean" {
            fixture.times(CLEAN_SWITCHES.len(), Key::Tab);
        }
        for list in lists {
            fixture.press(Key::Return);
            assert_eq!(fixture.desk.borrow().all(list).len(), 1, "{list}");
            fixture.press(Key::Escape);
            assert_eq!(fixture.desk.borrow().all(list).len(), 0, "{list}");
            fixture.press(Key::Tab);
        }
        fixture.click(&fixture.part(AccessibleRole::ListItem, "Text, 0 rules"));
    }

    // The same when another kind is chosen.
    fixture.enter("apps");
    fixture.press(Key::Return);
    assert_eq!(fixture.desk.borrow().all("skip-apps").len(), 1);
    fixture.click(&fixture.part(AccessibleRole::ListItem, "Text, 0 rules"));
    assert_eq!(fixture.desk.borrow().all("skip-apps").len(), 0);
    assert_eq!(fixture.settings(), Settings::default());
}

#[test]
fn a_rule_with_one_field_is_written_where_it_stands() {
    let fixture = Fixture::new(lived_in());
    fixture.enter("apps");
    let before = fixture.part(AccessibleRole::ListItem, "1Password.exe");
    let place = before.absolute_position().y;
    fixture.press(Key::DownArrow);
    fixture.press(Key::Return);
    let names = fixture.labels(AccessibleRole::ListItem);
    assert!(!names.contains(&"1Password.exe".to_string()));
    let field = fixture.part(AccessibleRole::TextInput, "App");
    assert!((field.absolute_position().y - place).abs() < 4.0);
    assert_eq!(field.accessible_value().unwrap(), "1Password.exe");
}

#[test]
fn a_rule_that_cannot_be_used_says_so_where_it_is() {
    let mut settings = lived_in();
    settings.skip_apps.push("backup.exe --quiet".into());
    settings.clean_replace.push(CleanReplace {
        pattern: "(".into(),
        ..Default::default()
    });
    let fixture = Fixture::new(settings);
    let problems = fixture.desk.borrow().compiled.problems.clone();
    assert_eq!(problems.len(), 2);

    let rule = fixture.part(AccessibleRole::ListItem, "backup.exe --quiet");
    assert_eq!(
        rule.accessible_description().unwrap().as_str(),
        problems[0].sentence
    );
    assert!(fixture.says(&problems[0].sentence));
    let sentence = fixture.part(AccessibleRole::Text, &problems[0].sentence);
    let gap = sentence.absolute_position().y - rule.absolute_position().y - rule.size().height;
    assert!((0.0..8.0).contains(&gap), "{gap}");

    // Nothing is recorded because of it, and the kinds with a problem say so on the left.
    let paused = fixture.desk.borrow().lang.say("rules.paused", &[]);
    assert!(fixture.says(&paused));
    fixture.part(
        AccessibleRole::ListItem,
        "Apps and windows, 5 rules, 1 not used",
    );
    fixture.part(AccessibleRole::ListItem, "Clean-up, 3 rules, 1 not used");
    fixture.part(AccessibleRole::ListItem, "Text, 3 rules");

    // Mended, it says nothing more.
    fixture.enter("apps");
    fixture.times(3, Key::DownArrow);
    fixture.press(Key::Return);
    fixture.to_the_end();
    fixture.times(8, Key::Backspace);
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().skip_apps[3], "backup.exe");
    assert!(!fixture.says(&paused) && !fixture.says(&problems[0].sentence));
}

#[test]
fn a_broken_pattern_is_kept_and_explained() {
    let fixture = Fixture::new(Settings::default());
    fixture.enter("text");
    fixture.press(Key::Return);
    fixture.write("invoice (");
    fixture.press(Key::Return);
    // The rule stays open and the text in it, with the sentence of `compile` beneath.
    assert_eq!(fixture.settings().skip_patterns[0].pattern, "invoice (");
    let sentence = fixture.desk.borrow().compiled.problems[0].sentence.clone();
    assert!(sentence.starts_with("This pattern cannot be read"));
    assert!(fixture.says(&sentence));
    let field = fixture.part(AccessibleRole::TextInput, "Pattern");
    assert_eq!(field.accessible_value().unwrap(), "invoice (");
}

#[test]
fn an_unfinished_rule_says_what_is_missing() {
    let fixture = Fixture::new(Settings::default());
    fixture.enter("groups");
    fixture.press(Key::Return);
    fixture.write("invoice");
    fixture.press(Key::Return);
    fixture.press(Key::Return);
    let unfinished = fixture.desk.borrow().lang.say("rules.unfinished", &[]);
    assert!(fixture.texts().iter().any(|t| t.starts_with(&unfinished)));
    fixture.write("Work / Invoices");
    fixture.press(Key::Return);
    assert!(!fixture.texts().iter().any(|t| t.starts_with(&unfinished)));
    let rule = &fixture.settings().file_rules[0];
    assert_eq!(rule.group, ["Work", "Invoices"]);
    fixture.part(AccessibleRole::ListItem, "invoice, into Work / Invoices");
}

#[test]
fn formats_are_switched_one_by_one() {
    let fixture = Fixture::new(Settings::default());
    fixture.enter("formats");
    fixture.press(Key::Return);
    fixture.write("winword.exe");
    // On to the first format, which goes off, and past the second to the third.
    fixture.press(Key::Return);
    fixture.press(Key::Tab);
    fixture.press(Key::Tab);
    fixture.press(" ");
    let rule = |fixture: &Fixture| fixture.settings().app_formats[0].clone();
    assert_eq!(rule(&fixture).skip, ["rtf"]);
    assert!(rule(&fixture).keep.is_empty());
    fixture.part(AccessibleRole::ListItem, "winword.exe, without RTF");

    // Without everything else, it names what stays.
    let rest = fixture.part(AccessibleRole::Switch, "Everything else");
    wait(500);
    rest.invoke_accessible_default_action();
    turns();
    assert_eq!(rule(&fixture).keep, ["text", "html", "image", "files"]);
    assert!(rule(&fixture).skip.is_empty());
    for label in ["HTML", "Images", "Files"] {
        wait(500);
        let format = fixture.part(AccessibleRole::Switch, label);
        format.invoke_accessible_default_action();
        turns();
    }
    // An empty list would stand for all of them, so the last one stays on.
    let last = fixture.part(AccessibleRole::Switch, "Text");
    assert_eq!(last.accessible_enabled(), Some(false));
    last.invoke_accessible_default_action();
    assert_eq!(rule(&fixture).keep, ["text"]);
}

#[test]
fn a_rule_is_known_by_its_id_and_not_by_its_row() {
    let fixture = Fixture::new(lived_in());
    fixture.enter("text");
    fixture.times(2, Key::DownArrow);
    fixture.press(Key::Return);
    fixture.to_the_end();
    fixture.write("x");

    // Another window or the settings file puts one before it.
    let mut settings = fixture.settings();
    settings.skip_patterns.insert(0, pattern("salary"));
    assert!(!fixture.change_elsewhere(settings));
    // What was typed is still there, and goes to the rule it was typed for.
    let field = fixture.part(AccessibleRole::TextInput, "Pattern");
    assert_eq!(field.accessible_value().unwrap(), r"\bACME-\d{5}\bx");
    fixture.write("y");
    fixture.press(Key::Return);
    let patterns = fixture.settings().skip_patterns;
    assert_eq!(patterns[3].pattern, r"\bACME-\d{5}\bxy");
    assert_eq!(patterns[0].pattern, "salary");

    // A rule that is gone takes nothing, and nothing else is changed.
    fixture.times(2, Key::Return);
    fixture.write("z");
    let mut settings = fixture.settings();
    settings.skip_patterns.pop();
    let others = settings.skip_patterns.clone();
    assert!(fixture.change_elsewhere(settings));
    // The app opens the screen again then.
    fixture.frame.invoke_open();
    turns();
    assert_eq!(fixture.settings().skip_patterns, others);
    assert_eq!(fixture.rules().get_kind(), 1);
    fixture.press(Key::DownArrow);
    assert_eq!(fixture.rules().get_kind(), 2);
}

#[test]
fn what_was_typed_is_handed_over_before_the_page_changes() {
    let fixture = Fixture::new(lived_in());
    fixture.enter("apps");
    fixture.press(Key::Return);
    fixture.to_the_end();
    fixture.write("2");
    fixture.click(&fixture.part(AccessibleRole::ListItem, "Text, 3 rules"));
    assert_eq!(fixture.settings().skip_apps[0], "KeePassXC.exe2");
    assert_eq!(fixture.rules().get_kind(), 1);

    // The same with a click on another rule.
    fixture.enter("text");
    fixture.times(2, Key::DownArrow);
    fixture.press(Key::Return);
    fixture.to_the_end();
    fixture.write("s");
    fixture.click(&fixture.part(AccessibleRole::ListItem, "Card numbers"));
    let patterns = fixture.settings().skip_patterns;
    assert_eq!(patterns[2].pattern, r"\bACME-\d{5}\bs");
    let field = fixture.part(AccessibleRole::TextInput, "Pattern");
    assert_eq!(field.accessible_value().unwrap(), ready("cards").pattern);
}

#[test]
fn everything_works_with_the_pointer() {
    let fixture = Fixture::new(lived_in());
    fixture.click(&fixture.part(AccessibleRole::ListItem, "Text, 3 rules"));
    fixture.click(&fixture.part(AccessibleRole::Button, "Private keys"));
    assert_eq!(fixture.settings().skip_patterns.len(), 4);
    fixture.click(&fixture.part(AccessibleRole::ListItem, "Codes of six digits"));
    fixture.click(&fixture.part(AccessibleRole::Button, "Remove"));
    let left = fixture.listed();
    assert_eq!(left, ["Card numbers", r"\bACME-\d{5}\b", "Private keys"]);
    fixture.click(&fixture.part(AccessibleRole::Button, "Add a pattern"));
    assert_eq!(fixture.desk.borrow().all("skip-patterns").len(), 4);
}

#[test]
fn a_held_key_adds_and_removes_one_rule() {
    let fixture = Fixture::new(lived_in());
    fixture.enter("text");
    for key in [Key::Delete, Key::Return] {
        wait(500);
        let text = SharedString::from(key);
        fixture.send(WindowEvent::KeyPressed { text: text.clone() });
        for _ in 0..3 {
            fixture.send(WindowEvent::KeyPressRepeated { text: text.clone() });
        }
        fixture.send(WindowEvent::KeyReleased { text });
    }
    assert_eq!(fixture.settings().skip_patterns.len(), 2);

    // The rule that a held Enter takes does not open under it.
    fixture.press(Key::Escape);
    fixture.press(Key::End);
    wait(500);
    let text = SharedString::from(Key::Return);
    fixture.send(WindowEvent::KeyPressed { text: text.clone() });
    fixture.send(WindowEvent::KeyPressRepeated { text });
    assert_eq!(fixture.settings().skip_patterns.len(), 3);
    assert_eq!(fixture.all(AccessibleRole::TextInput).len(), 0);
}

#[test]
fn two_keys_in_one_turn_reach_the_new_page() {
    let fixture = Fixture::new(lived_in());
    for key in [Key::DownArrow, Key::Return] {
        let text = SharedString::from(key);
        let window = fixture.frame.window();
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
    }
    turns();
    turns();
    fixture.press(Key::Delete);
    assert_eq!(fixture.listed(), ["Codes of six digits", r"\bACME-\d{5}\b"]);
}

#[test]
fn only_the_rules_in_view_are_drawn() {
    let mut settings = Settings::default();
    let numbers = 0..400;
    settings.skip_patterns = numbers
        .map(|n| pattern(&format!("customer {n}\\b")))
        .collect();
    let fixture = Fixture::new(settings);
    fixture.enter("text");
    let drawn = fixture.drawn();
    assert!((5..40).contains(&drawn), "{drawn}");
    // A screen reader still knows of all of them.
    let list = fixture.part(AccessibleRole::List, "Text to leave out");
    assert_eq!(
        list.accessible_item_count(),
        Some(400 + 1 + READY.len() - 4)
    );

    fixture.press(Key::End);
    let last = fixture.part(AccessibleRole::Button, "Bank account numbers (IBAN)");
    let end = last.absolute_position().y + last.size().height;
    assert!(end < 440.0 - 32.0, "{end}");
    fixture.times(10, Key::UpArrow);
    let rule = fixture.part(AccessibleRole::ListItem, "customer 395\\b");
    let top = rule.absolute_position().y;
    assert!((49.0..380.0).contains(&top), "{top}");
    assert!(fixture.drawn() < 40);
}

#[test]
fn the_keys_stay_where_they_are_when_the_rules_change() {
    let fixture = Fixture::new(lived_in());
    fixture.enter("text");
    fixture.press(Key::DownArrow);
    // Written by hand in the settings file, so it is a new rule at the same place.
    let mut settings = fixture.settings();
    settings.skip_patterns[1].app = Some("signal.exe".into());
    fixture.change_elsewhere(settings);
    let rule = fixture.part(
        AccessibleRole::ListItem,
        "Codes of six digits, only in signal.exe",
    );
    assert_eq!(rule.accessible_item_selected(), Some(true));
    fixture.press(Key::Delete);
    assert_eq!(fixture.listed(), ["Card numbers", r"\bACME-\d{5}\b"]);

    // On the last line of a list that gets shorter they go to what is the last line then.
    fixture.press(Key::End);
    let mut settings = fixture.settings();
    settings.skip_patterns.clear();
    fixture.change_elsewhere(settings);
    fixture.press(Key::Return);
    assert_eq!(fixture.listed(), ["Bank account numbers (IBAN)"]);
}

#[test]
fn a_switch_without_effect_says_why() {
    let fixture = Fixture::new(Settings::default());
    fixture.enter("clean");
    let last = fixture.part(AccessibleRole::Switch, "Use cleaned text everywhere");
    let said = last.accessible_description().unwrap();
    assert!(said.contains("Does nothing while"), "{said}");
    fixture.press(" ");
    let said = last.accessible_description().unwrap();
    assert!(!said.contains("Does nothing while"), "{said}");
}

/// The marked part of the first text that has one.
fn marked(fixture: &Fixture) -> String {
    let steps = fixture.rules().get_steps();
    let step = steps.iter().find(|step| step.to > step.from).unwrap();
    step.excerpt[step.from as usize..step.to as usize].to_string()
}

#[test]
fn the_test_names_the_rule_and_marks_the_match() {
    let fixture = Fixture::new(lived_in());
    let text =
        "Hi Mira, please book the train with 4111 1111 1111 1111, valid until 04/28. Thanks!";
    fixture.test(typed(text), from("Thunderbird.exe"));
    assert!(
        fixture
            .says("This copy would be left out, because of the rule \u{201c}Card numbers\u{201d}.")
    );
    assert!(fixture.says(&format!("Thunderbird.exe: {text}")));
    assert_eq!(marked(&fixture), "4111 1111 1111 1111");
    let shown = fixture.part(AccessibleRole::Text, text);
    assert_eq!(
        shown.accessible_description().unwrap(),
        "What matched: 4111 1111 1111 1111"
    );

    // Enter goes on to the first step, and once more to its rule, which is open then.
    let step = fixture.part(AccessibleRole::Button, "Card numbers, Text to leave out");
    assert_eq!(
        step.accessible_description().unwrap(),
        "The text matches, so the copy is left out."
    );
    fixture.press(Key::Return);
    assert_eq!(fixture.rules().get_kind(), 1);
    let field = fixture.part(AccessibleRole::TextInput, "Pattern");
    assert_eq!(field.accessible_value().unwrap(), ready("cards").pattern);
    fixture.write("x");
    assert_ne!(field.accessible_value().unwrap(), ready("cards").pattern);
}

#[test]
fn the_verdict_says_what_becomes_of_a_copy() {
    let fixture = Fixture::new(lived_in());
    let verdict = |capture: Capture, program: &str| {
        fixture.press(Key::Home);
        fixture.test(capture, from(program));
        let said = fixture.rules().get_verdict().to_string();
        assert!(fixture.says(&said));
        fixture.click(&fixture.part(AccessibleRole::ListItem, "Text, 3 rules"));
        said
    };
    assert_eq!(
        verdict(typed("See you at 3 pm"), "Slack.exe"),
        "This copy would be saved."
    );
    let word = copied(&[
        ("text/plain", "Minutes of 14 December"),
        ("text/html", "<p>Minutes of 14 December</p>"),
        ("text/rtf", "{\\rtf1 Minutes of 14 December}"),
    ]);
    assert_eq!(
        verdict(word, "winword.exe"),
        "This copy would be saved without RTF, because of the rule \u{201c}winword.exe\u{201d}."
    );
    assert_eq!(
        verdict(
            typed("See https://www.bahn.de/?utm_source=news today"),
            "firefox.exe"
        ),
        "This copy would be saved, with its text changed by \u{201c}Remove trackers on copy\u{201d}."
    );
    assert_eq!(
        verdict(typed("let x = 5;"), "Code.exe"),
        "This copy would be saved, in the group Work / Snippets."
    );
    assert_eq!(
        verdict(typed("tulip-49-harbour"), "KeePassXC.exe"),
        "This copy would be left out, because of the rule \u{201c}KeePassXC.exe\u{201d}."
    );
    let excel = copied(&[
        ("text/plain", "\u{201c}net\u{201d}\t1,200"),
        ("image/png", "not looked at"),
    ]);
    assert_eq!(
        verdict(excel, "excel.exe"),
        "This copy would be saved without Images, and with its text changed."
    );
}

#[test]
fn the_test_shows_the_cleaned_text_and_what_was_not_checked() {
    let mut settings = lived_in();
    settings.skip_apps.push("C:\\Tools\\*".into());
    let fixture = Fixture::new(settings);
    let link = "https://www.bahn.de/buchung?from=Berlin&utm_source=newsletter";
    fixture.test(typed(link), from("firefox.exe"));
    assert!(fixture.says("https://www.bahn.de/buchung?from=Berlin"));
    assert!(fixture.says("the text that is saved") && fixture.says("not checked"));
    // The font decides whether they are in sight before.
    fixture.press(Key::PageDown);
    let desk = fixture.desk.borrow();
    for note in ["rules.note-no-title", "rules.note-app-only"] {
        assert!(fixture.says(&desk.lang.say(note, &[])), "{note}");
    }
}

#[test]
fn the_test_needs_a_clip() {
    let fixture = Fixture::new(lived_in());
    fixture.enter("test");
    assert!(fixture.says("Select a clip in the list to see what the rules would do with it."));
    assert_eq!(fixture.rules().get_steps().row_count(), 0);
}

#[test]
fn a_match_in_a_long_text_is_cut_out_with_its_surroundings() {
    let text = format!(
        "{} the code is 4711 for the door {}",
        "word ".repeat(5_000),
        "more ".repeat(5_000)
    );
    let at = text.find("4711").unwrap();
    let (shown, marked) = excerpt(&text, at..at + 4);
    assert_eq!(&shown[marked], "4711");
    assert!(shown.starts_with('\u{2026}') && shown.ends_with('\u{2026}'));
    assert!(shown.chars().count() < 200, "{shown}");

    // A match longer than the room for it is marked up to the cut.
    let (shown, marked) = excerpt(&text, 0..text.len());
    assert_eq!(marked.start, 0);
    assert_eq!(marked.end + '\u{2026}'.len_utf8(), shown.len());
    // Letters of several bytes stay whole.
    let text = "\u{5e9}\u{5dc}\u{5d5}\u{5dd} ".repeat(100);
    let (shown, marked) = excerpt(&text, 450..458);
    assert_eq!(&shown[marked], &text[450..458]);
}

#[test]
fn a_screen_reader_gets_lists_with_their_rows() {
    let fixture = Fixture::new(lived_in());
    let left = fixture.part(AccessibleRole::List, "What is recorded");
    assert_eq!(left.accessible_item_count(), Some(TEST + 1));
    fixture.enter("text");
    let list = fixture.part(AccessibleRole::List, "Text to leave out");
    // Three rules, the line that adds one, and four that are ready-made.
    assert_eq!(list.accessible_item_count(), Some(3 + 1 + 4));
    assert!(
        list.accessible_description()
            .unwrap()
            .starts_with("Saves nothing whose text")
    );
    let sample = fixture.part(AccessibleRole::Button, "Bank account numbers (IBAN)");
    assert_eq!(
        sample.accessible_description().unwrap(),
        "DE02 1203 0000 0000 2020 51"
    );
    // The line that adds a rule is the first.
    let rule = fixture.part(AccessibleRole::ListItem, "Card numbers");
    assert_eq!(rule.accessible_item_index(), Some(1));
    assert_eq!(rule.accessible_expandable(), Some(true));
    assert_eq!(rule.accessible_expanded(), Some(false));
    rule.invoke_accessible_default_action();
    turns();
    let rule = fixture.part(AccessibleRole::ListItem, "Card numbers");
    assert_eq!(rule.accessible_expanded(), Some(true));
}

#[test]
fn rings_and_marked_rows_stay_away_from_the_edges() {
    let fixture = Fixture::new(many());
    fixture.enter("text");
    for face in ElementHandle::find_by_element_type_name(&fixture.frame, "Face") {
        let end = face.absolute_position().x + face.size().width;
        assert_eq!(end, 720.0 - 12.0);
    }
    for mark in ElementHandle::find_by_element_type_name(&fixture.frame, "ScrollMark") {
        let end = mark.absolute_position().x + mark.size().width;
        assert!(end == 720.0 || end == 288.0, "{end}");
    }
}

#[test]
fn everything_stays_inside_the_smallest_window() {
    let mut settings = lived_in();
    settings.skip_patterns.push(pattern(&"longword".repeat(60)));
    settings.skip_apps[0] = format!("C:\\Program Files\\{}", "Long Name ".repeat(30));
    settings.skip_patterns.push(pattern("(?i)w{9,}"));
    let fixture = Fixture::new(settings);
    let is_inside = |width: f32, page: &str| {
        for element in ElementQuery::from_root(&fixture.frame).find_all() {
            let end = element.absolute_position().x + element.size().width;
            assert!(
                end <= width + 1.0,
                "{page}: {:?} ends at {end}",
                element.id()
            );
        }
    };
    // Words without a space, one that matches and one in a text that is changed.
    let word = "w".repeat(600);
    let address = format!("https://a.org/{}?utm_source=news", "x".repeat(600));
    for (width, height) in [(720.0, 440.0), (480.0, 260.0)] {
        fixture.resize(width, height);
        for text in [&word, &address] {
            fixture.test(typed(text), from("Slack.exe"));
            is_inside(width, &fixture.rules().get_verdict());
        }
        assert!(!fixture.rules().get_result().is_empty());
    }
    for kind in 0..=TEST {
        fixture.press(Key::Home);
        fixture.times(kind, Key::DownArrow);
        is_inside(480.0, &kind.to_string());
    }
    // Each row that the keys are on is there with all of its height.
    for (kind, lists) in KINDS {
        fixture.enter(kind);
        if kind == "clean" {
            fixture.times(CLEAN_SWITCHES.len(), Key::Tab);
        }
        let mut rules = fixture.desk.borrow().all(lists[0]).len();
        while rules > 0 {
            let rows = fixture.all(AccessibleRole::ListItem).into_iter();
            let mut rows = rows.filter(|row| row.absolute_position().x > 192.0);
            let row = rows.find(|row| row.accessible_item_selected() == Some(true));
            let row = row.unwrap_or_else(|| panic!("{kind}: the row is out of sight"));
            let top = row.absolute_position().y;
            let end = top + row.size().height;
            assert!(top >= 49.0 && end <= 260.0 - 33.0, "{kind}: {top} to {end}");
            fixture.press(Key::DownArrow);
            rules -= 1;
        }
        fixture.press(Key::Home);
        fixture.press(Key::Return);
        let field = &fixture.all(AccessibleRole::TextInput)[0];
        let end = field.absolute_position().y + field.size().height.min(24.0);
        assert!(end <= 260.0 - 33.0, "{kind}: a field ends at {end}");
        fixture.press(Key::Escape);
    }
    // The left side scrolls to the line the keys are on.
    fixture.enter("test");
    let last = fixture.part(AccessibleRole::ListItem, "Test the rules");
    let end = last.absolute_position().y + last.size().height;
    assert!(end <= 260.0 - 33.0 - 8.0 + 0.5, "{end}");
}

#[test]
fn leaving_hands_over_what_was_typed() {
    let fixture = Fixture::new(Settings::default());
    fixture.enter("text");
    fixture.press(Key::Return);
    fixture.write("ACME secret");
    // The window may be gone right after it, so there is no turn to wait for.
    fixture.frame.invoke_leave();
    assert_eq!(fixture.settings().skip_patterns, [pattern("ACME secret")]);
    turns();
    assert_eq!(fixture.all(AccessibleRole::TextInput).len(), 0);
    assert_eq!(fixture.settings().skip_patterns, [pattern("ACME secret")]);

    // A new rule without a text goes, and recording was never paused because of it.
    fixture.frame.invoke_open();
    fixture.enter("apps");
    fixture.press(Key::Tab);
    fixture.press(Key::Return);
    let desk = &fixture.desk;
    assert_eq!(desk.borrow().all("only-apps").len(), 1);
    assert!(!desk.borrow().compiled.paused());
    fixture.frame.invoke_leave();
    assert_eq!(desk.borrow().all("only-apps").len(), 0);

    // Opening leaves first, for a window that was dropped without it.
    fixture.frame.invoke_open();
    fixture.enter("apps");
    fixture.press(Key::Return);
    fixture.write("KeePassXC.exe");
    fixture.frame.invoke_open();
    assert_eq!(fixture.settings().skip_apps, ["KeePassXC.exe"]);
    turns();
    assert_eq!(fixture.all(AccessibleRole::TextInput).len(), 0);
    assert_eq!(fixture.spot(), RuleSpot::Kind);
}

#[test]
fn another_window_in_front_keeps_the_rule_open() {
    let fixture = Fixture::new(Settings::default());
    fixture.enter("text");
    fixture.press(Key::Return);
    fixture.write("ACME");
    fixture.send(WindowEvent::WindowActiveChanged(false));
    assert_eq!(fixture.settings().skip_patterns, [pattern("ACME")]);
    fixture.send(WindowEvent::WindowActiveChanged(true));
    fixture.write(" secret");
    assert_eq!(fixture.spot(), RuleSpot::Draft);
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().skip_patterns, [pattern("ACME secret")]);
}

#[test]
fn only_a_rule_with_something_in_it_is_saved() {
    let folder = tempfile::tempdir().unwrap();
    let fixture = Fixture::new(Settings::default());
    let saved = || {
        fixture
            .desk
            .borrow_mut()
            .loaded
            .save(folder.path())
            .unwrap();
        Settings::load(folder.path()).settings
    };
    fixture.enter("apps");
    fixture.press(Key::Tab);
    fixture.press(Key::Return);
    assert_eq!(saved(), Settings::default());
    fixture.press(Key::Escape);

    // One that cannot be used is written as it is, or a restart would end the pause.
    fixture.enter("text");
    fixture.press(Key::Return);
    fixture.write("invoice (");
    fixture.press(Key::Return);
    assert_eq!(saved().skip_patterns, [pattern("invoice (")]);
}

#[test]
fn the_footer_tells_a_change_from_none() {
    let fixture = Fixture::new(lived_in());
    fixture.enter("apps");
    assert_eq!(fixture.spot(), RuleSpot::Rule);
    fixture.press(Key::Return);
    assert_eq!(fixture.spot(), RuleSpot::Inside);
    fixture.write("Signal");
    assert_eq!(fixture.spot(), RuleSpot::Draft);
    fixture.press(Key::Escape);
    // The old text is back and the rule still open.
    assert_eq!(fixture.spot(), RuleSpot::Inside);
    let field = fixture.part(AccessibleRole::TextInput, "App");
    assert_eq!(field.accessible_value().unwrap(), "KeePassXC.exe");
    fixture.press(Key::Escape);
    assert_eq!(fixture.spot(), RuleSpot::Rule);
    assert_eq!(fixture.settings(), lived_in());

    fixture.enter("formats");
    fixture.press(Key::Return);
    fixture.press(Key::Return);
    assert_eq!(fixture.spot(), RuleSpot::Part);
    fixture.times(6, Key::Tab);
    assert_eq!(fixture.spot(), RuleSpot::Remove);
}

#[test]
fn a_removed_rule_can_be_put_back() {
    let fixture = Fixture::new(lived_in());
    fixture.enter("apps");
    let undo = "Removed \u{201c}KeePassXC.exe\u{201d}. Undo";
    let is_there = |label: &str| {
        let buttons = fixture.labels(AccessibleRole::Button);
        buttons.iter().any(|button| button == label)
    };
    let row = fixture.part(AccessibleRole::ListItem, "KeePassXC.exe");
    let place = row.absolute_position().y;
    fixture.press(Key::Delete);
    assert_eq!(fixture.settings().skip_apps, ["1Password.exe", "mstsc.exe"]);
    let line = fixture.part(AccessibleRole::Button, undo);
    assert!((line.absolute_position().y - place).abs() < 4.0);
    fixture.click(&line);
    assert_eq!(fixture.settings(), lived_in());
    assert!(!is_there(undo));
    let row = fixture.part(AccessibleRole::ListItem, "KeePassXC.exe");
    assert_eq!(row.accessible_item_selected(), Some(true));

    // The last one, with the keys.
    fixture.times(2, Key::DownArrow);
    fixture.press(Key::Delete);
    assert_eq!(fixture.settings().skip_apps.len(), 2);
    fixture.press(Key::Tab);
    assert_eq!(fixture.spot(), RuleSpot::Undo);
    fixture.press(Key::Return);
    assert_eq!(fixture.settings(), lived_in());
    assert_eq!(fixture.spot(), RuleSpot::Rule);

    // Neither another kind in between nor another text matters, but the next change does.
    fixture.press(Key::Delete);
    let undo = "Removed \u{201c}mstsc.exe\u{201d}. Undo";
    fixture.enter("text");
    fixture.enter("apps");
    assert!(is_there(undo));
    fixture.press(Key::Return);
    fixture.write("Signal.exe");
    assert!(is_there(undo));
    fixture.press(Key::Return);
    assert!(is_there(undo));
    fixture.press(Key::Delete);
    let undo = "Removed \u{201c}Signal.exe\u{201d}. Undo";
    assert!(is_there(undo));
    fixture.enter("clean");
    fixture.press(" ");
    fixture.enter("apps");
    assert!(!is_there(undo));

    fixture.press(Key::Delete);
    let undo = "Removed \u{201c}1Password.exe\u{201d}. Undo";
    assert!(is_there(undo));
    fixture.frame.invoke_leave();
    fixture.frame.invoke_open();
    turns();
    assert!(!is_there(undo));

    // What an open rule holds comes back with it.
    fixture.enter("formats");
    fixture.press(Key::Return);
    fixture.times(7, Key::Tab);
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().app_formats.len(), 1);
    fixture.click(&fixture.pointer_word("Undo"));
    assert_eq!(fixture.settings().app_formats, lived_in().app_formats);
}

#[test]
fn undo_works_while_another_rule_holds_a_change() {
    let fixture = Fixture::new(lived_in());
    fixture.enter("apps");
    fixture.press(Key::Delete);
    fixture.press(Key::Return);
    fixture.write("x");
    fixture.click(&fixture.pointer_word("Undo"));
    let expected = ["KeePassXC.exe", "x", "mstsc.exe"];
    assert_eq!(fixture.settings().skip_apps, expected);

    // Neither does a new one for clean-up that somebody closes, which brings it into force.
    let patterns = || -> Vec<String> {
        let rules = fixture.settings().clean_replace.into_iter();
        rules.map(|rule| rule.pattern).collect()
    };
    let add = |text: &str| {
        fixture.press(Key::Home);
        fixture.press(Key::Return);
        fixture.write(text);
    };
    fixture.enter_list("clean");
    fixture.press(Key::Delete);
    add("teh");
    fixture.press(Key::Return);
    fixture.press(Key::Escape);
    assert_eq!(patterns(), ["teh"]);
    fixture.click(&fixture.pointer_word("Undo"));
    assert_eq!(patterns(), [ready("quotes").pattern, "teh"]);
    // The click itself only puts it aside.
    fixture.press(Key::Delete);
    add("tha");
    fixture.click(&fixture.pointer_word("Undo"));
    assert_eq!(patterns(), [ready("quotes").pattern, "teh"]);
    fixture.part(AccessibleRole::ListItem, "tha");
}

#[test]
fn a_second_delete_spares_the_next_rule() {
    let fixture = Fixture::new(lived_in());
    fixture.frame.global::<Keys>().set_is_mac(true);
    fixture.enter("apps");
    for key in [Key::Delete, Key::Backspace] {
        for pause in [0, 120, 300] {
            fixture.press(key);
            wait(pause);
            fixture.hit(key);
            assert_eq!(fixture.settings().skip_apps, ["1Password.exe", "mstsc.exe"]);
            fixture.click(&fixture.pointer_word("Undo"));
            assert_eq!(fixture.settings(), lived_in());
        }
    }
}

#[test]
fn undo_goes_when_the_list_changes() {
    let fixture = Fixture::new(lived_in());
    let is_there = || {
        let buttons = fixture.labels(AccessibleRole::Button);
        buttons.iter().any(|button| button.ends_with("Undo"))
    };
    fixture.enter("apps");
    fixture.press(Key::Delete);
    assert!(is_there());
    // Somebody has put it back in the settings file.
    fixture.change_elsewhere(lived_in());
    assert!(!is_there());

    fixture.enter("text");
    fixture.press(Key::Delete);
    assert!(is_there());
    fixture.click(&fixture.part(AccessibleRole::Button, "Card numbers"));
    assert!(!is_there());
    let names = ["Codes of six digits", r"\bACME-\d{5}\b", "Card numbers"];
    assert_eq!(fixture.listed(), names);
}

#[test]
fn a_quick_writer_loses_no_enter() {
    let fixture = Fixture::new(Settings::default());
    for pause in [150, 200, 240] {
        fixture.change_elsewhere(Settings::default());
        fixture.enter("apps");
        fixture.press(Key::Return);
        let quick = |key: SharedString| {
            wait(pause);
            fixture.hit(key);
        };
        let write = |name: &str| name.chars().for_each(|letter| quick(letter.into()));
        write("Signal.exe");
        quick(Key::Return.into());
        quick(Key::Home.into());
        quick(Key::Return.into());
        write("Discord.exe");
        quick(Key::Return.into());
        let expected = ["Signal.exe", "Discord.exe"];
        assert_eq!(fixture.settings().skip_apps, expected, "{pause} ms");
    }
}

#[test]
fn enter_after_a_correction_is_not_lost() {
    let fixture = Fixture::new(lived_in());
    fixture.enter("apps");
    fixture.press(Key::Return);
    fixture.press(Key::Backspace);
    fixture.press(Key::Return);
    assert!(fixture.says(&fixture.rules().get_refusal()));
    // The sentence goes, and what stands below it moves up.
    fixture.hit("x");
    assert!(!fixture.says(&fixture.rules().get_refusal()));
    fixture.hit(Key::Return);
    assert_eq!(fixture.settings().skip_apps[0], "x");
    assert_eq!(fixture.all(AccessibleRole::TextInput).len(), 0);
}

#[test]
fn the_key_that_deletes_letters_spares_the_rule() {
    let fixture = Fixture::new(lived_in());
    fixture.frame.global::<Keys>().set_is_mac(true);
    fixture.enter("apps");
    fixture.press(Key::Return);
    fixture.to_the_end();
    fixture.hit(Key::Backspace);
    fixture.hit(Key::Return);
    fixture.hit(Key::Backspace);
    wait(500);
    fixture.hit(Key::Backspace);
    assert_eq!(fixture.settings().skip_apps[0], "KeePassXC.ex");
    // A second later it is meant.
    wait(1_000);
    fixture.hit(Key::Backspace);
    assert_eq!(fixture.settings().skip_apps, ["1Password.exe", "mstsc.exe"]);
}

#[test]
fn a_rule_closes_when_the_keys_leave_it_upwards() {
    let fixture = Fixture::new(lived_in());
    for kind in ["apps", "text"] {
        fixture.enter(kind);
        fixture.press(Key::Return);
        assert!(!fixture.all(AccessibleRole::TextInput).is_empty());
        fixture.press(Key::Backtab);
        assert_eq!(fixture.all(AccessibleRole::TextInput).len(), 0, "{kind}");
        assert_eq!(fixture.spot(), RuleSpot::Rule);
        let rows = fixture.all(AccessibleRole::ListItem).into_iter();
        let marked = rows.filter(|row| row.accessible_item_selected() == Some(true));
        // The kind on the left and the rule. The other lists have their own.
        assert!(marked.count() >= 2);
    }
    assert_eq!(fixture.settings(), lived_in());
}

#[test]
fn a_second_click_or_enter_confirms_nothing_new() {
    let fixture = Fixture::new(lived_in());
    fixture.enter("text");
    let twice = |role: AccessibleRole, label: &str| {
        wait(500);
        fixture.click_times(&fixture.part(role, label), 2);
        fixture.settings().skip_patterns.len()
    };
    // The neighbour moves up under the pointer.
    let ready = AccessibleRole::Button;
    assert_eq!(twice(ready, "Common access keys"), 4);
    // The rule opens and stays open.
    assert_eq!(twice(AccessibleRole::ListItem, "Card numbers"), 4);
    assert_eq!(fixture.all(AccessibleRole::TextInput).len(), 2);
    assert_eq!(twice(ready, "Remove"), 3);
    assert_eq!(fixture.all(AccessibleRole::TextInput).len(), 0);
    // The line that puts it back is where the rule was.
    fixture.hit(Key::Tab);
    fixture.hit(Key::Return);
    assert_eq!(fixture.settings().skip_patterns.len(), 3);
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().skip_patterns.len(), 4);

    // Enter goes from the name of a kind to its first switch, and another one does not switch it.
    fixture.enter("clean");
    fixture.hit(Key::Return);
    assert!(fixture.settings().clean_links);
    fixture.press(Key::Return);
    assert!(!fixture.settings().clean_links);
    // The same from the app of a rule to its formats.
    fixture.enter("formats");
    fixture.press(Key::Return);
    fixture.press(Key::Return);
    fixture.hit(Key::Return);
    assert_eq!(fixture.settings().app_formats, lived_in().app_formats);

    // Arrows, letters and Esc wait for nothing.
    fixture.press(Key::Escape);
    fixture.enter("apps");
    fixture.press(Key::Return);
    fixture.hit("x");
    fixture.hit(Key::Escape);
    fixture.hit(Key::Escape);
    fixture.hit(Key::DownArrow);
    let row = fixture.part(AccessibleRole::ListItem, "1Password.exe");
    assert_eq!(row.accessible_item_selected(), Some(true));

    // A sentence that comes or goes moves what is below it as well.
    wait(500);
    let mut settings = fixture.settings();
    settings.skip_apps[0] = "backup.exe --quiet".into();
    fixture.change_elsewhere(settings);
    fixture.hit(Key::Return);
    assert_eq!(fixture.all(AccessibleRole::TextInput).len(), 0);
}

#[test]
fn the_test_opens_no_rule_that_has_only_just_appeared() {
    let fixture = Fixture::new(lived_in());
    fixture.desk.borrow_mut().slow = true;
    fixture.test(typed("4111 1111 1111 1111"), from("Slack.exe"));
    // While it runs, no older answer is there.
    assert!(fixture.says("Checking\u{2026}"));
    assert_eq!(fixture.rules().get_steps().row_count(), 0);
    wait(500);
    fixture.desk.borrow().show_test(&fixture.rules());
    turns();
    let step = fixture.part(AccessibleRole::Button, "Card numbers, Text to leave out");
    fixture.click_times(&step, 1);
    assert_eq!(fixture.rules().get_kind(), TEST as i32);
    fixture.click(&step);
    assert_eq!(fixture.rules().get_kind(), 1);
}

#[test]
fn an_existing_rule_refuses_an_empty_text() {
    let fixture = Fixture::new(lived_in());
    let missing = fixture.desk.borrow().lang.say("rules.unfinished", &[]);
    for (kind, label) in [("apps", "App"), ("text", "Pattern"), ("clean", "Pattern")] {
        fixture.enter(kind);
        if kind == "clean" {
            fixture.times(CLEAN_SWITCHES.len(), Key::Tab);
        }
        fixture.press(Key::Return);
        // Its old text is selected.
        fixture.press(Key::Backspace);
        let field = fixture.part(AccessibleRole::TextInput, label);
        assert_eq!(field.accessible_value().unwrap(), "");
        fixture.press(Key::Return);
        assert!(fixture.says(&missing), "{kind}");
        assert_eq!(fixture.settings(), lived_in());
        fixture.press(Key::Escape);
        assert!(!fixture.says(&missing), "{kind}");

        // Without Enter it is said where the rule stands again with its old text.
        fixture.press(Key::Escape);
        fixture.press(Key::Return);
        fixture.press(Key::Backspace);
        fixture.press(Key::Backtab);
        assert_eq!(fixture.all(AccessibleRole::TextInput).len(), 0);
        assert!(fixture.says(&missing), "{kind}");
        assert_eq!(fixture.settings(), lived_in());
    }
    // Also if a click leads to another kind, until the next step in a list.
    fixture.enter("apps");
    fixture.press(Key::Return);
    fixture.press(Key::Backspace);
    fixture.click(&fixture.part(AccessibleRole::ListItem, "Text, 3 rules"));
    assert!(!fixture.says(&missing));
    fixture.enter("apps");
    assert!(fixture.says(&missing));
    fixture.press(Key::Return);
    fixture.press(Key::Escape);
    assert!(!fixture.says(&missing));

    // And when the window goes away.
    fixture.press(Key::Return);
    fixture.press(Key::Backspace);
    fixture.frame.invoke_leave();
    assert_eq!(fixture.settings(), lived_in());

    // An app is no more than a part of a pattern.
    fixture.frame.invoke_open();
    fixture.enter("text");
    fixture.times(2, Key::DownArrow);
    fixture.press(Key::Return);
    fixture.press(Key::Return);
    fixture.press(Key::Backspace);
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().skip_patterns[2].app, None);

    // Unless there is nothing else in the rule.
    let mut settings = lived_in();
    settings.skip_patterns[2].pattern = "".into();
    fixture.change_elsewhere(settings.clone());
    fixture.press(Key::Return);
    fixture.press(Key::Return);
    fixture.press(Key::Backspace);
    fixture.press(Key::Return);
    assert!(fixture.says(&missing));
    assert_eq!(fixture.settings(), settings);
}

#[test]
fn a_part_of_an_address_is_enough() {
    let fixture = Fixture::new(Settings::default());
    fixture.enter("apps");
    fixture.times(3, Key::Tab);
    fixture.press(Key::Return);
    let field = fixture.part(AccessibleRole::TextInput, "Web address");
    let about = field.accessible_description().unwrap();
    assert!(about.contains("as in example-bank.com."), "{about}");
    fixture.write("example-bank.com");
    fixture.press(Key::Return);
    let desk = fixture.desk.borrow();
    for address in [
        "https://example-bank.com/login",
        "https://www.example-bank.com/login",
        "https://banking.example-bank.com",
        "https://www.example-bank.com:8443/x",
        "http://example-bank.com",
    ] {
        let source = Source {
            page_address: Seen::Text(address.into()),
            ..from("firefox.exe")
        };
        let outcome = desk.compiled.judge(typed("DE02 1203"), &source);
        assert!(matches!(outcome, Outcome::LeftOut { .. }), "{address}");
    }
}

#[test]
fn unread_settings_are_no_fault_of_a_rule() {
    let fixture = Fixture::new(lived_in());
    fixture.unread();
    fixture.enter("test");
    fixture.enter("apps");
    let lang = Lang::new("en", &[]);
    let unread = lang.say("rules.unread-settings", &[]);
    assert_eq!(fixture.rules().get_paused(), unread.as_str());
    assert!(fixture.desk.borrow().compiled.paused());

    // The test has the same sentence, and says it once.
    fixture.test(typed("tulip"), from("Slack.exe"));
    let word = fixture.part(AccessibleRole::Button, &format!("{unread} Go on"));
    assert!(!fixture.says(&unread));
    fixture.click(&word);
    assert!(!fixture.desk.borrow().compiled.paused());
    assert_eq!(fixture.rules().get_paused(), "");
    assert!(fixture.says("This copy would be saved."));
    assert_eq!(fixture.spot(), RuleSpot::Kind);

    // A rule that cannot be used is the way out itself.
    let mut settings = lived_in();
    settings.skip_patterns[0].pattern = "(".into();
    fixture.change_elsewhere(settings);
    fixture.enter("text");
    assert!(fixture.says(&lang.say("rules.paused", &[])));
    assert_eq!(fixture.rules().get_go_on(), "");
}

#[test]
fn rules_that_change_elsewhere_keep_their_ids() {
    let fixture = Fixture::new(lived_in());
    fixture.enter("apps");
    let apps = |names: &[&str]| Settings {
        skip_apps: strings(names),
        ..lived_in()
    };
    let ids = || -> Vec<i32> {
        let desk = fixture.desk.borrow();
        desk.all("skip-apps").iter().map(|kept| kept.id).collect()
    };
    let rows = || -> Vec<String> {
        let mut rows = fixture.listed();
        rows.truncate(rows.len() - 1);
        rows
    };
    let before = ids();
    fixture.change_elsewhere(apps(&["KeePassXC.exe", "mstsc.exe"]));
    assert_eq!(rows(), ["KeePassXC.exe", "mstsc.exe"]);
    assert_eq!(ids(), [before[0], before[2]]);
    fixture.change_elsewhere(apps(&["Signal.exe", "mstsc.exe", "KeePassXC.exe"]));
    assert_eq!(rows(), ["Signal.exe", "mstsc.exe", "KeePassXC.exe"]);
    assert_eq!(ids()[1..], [before[2], before[0]]);
    assert!(!before.contains(&ids()[0]));

    // One gone and one new. The keys stay on their rule.
    fixture.press(Key::Home);
    fixture.times(2, Key::DownArrow);
    fixture.change_elsewhere(apps(&["mstsc.exe", "Bitwarden.exe"]));
    let row = fixture.part(AccessibleRole::ListItem, "mstsc.exe");
    assert_eq!(row.accessible_item_selected(), Some(true));
    fixture.press(Key::Delete);
    assert_eq!(fixture.settings().skip_apps, ["Bitwarden.exe"]);

    // What the pointer still knows of may be gone.
    let (rules, gone) = (fixture.rules(), before[1]);
    rules.invoke_removed(gone);
    rules.invoke_opened(gone);
    assert!(!rules.invoke_edited(gone, 0, "x".into()));
    rules.invoke_part_switched(gone, "html".into(), false);
    rules.invoke_closed(gone);
    rules.invoke_undone();
    rules.invoke_undone();
    assert_eq!(fixture.settings().skip_apps, ["mstsc.exe", "Bitwarden.exe"]);
}

#[test]
fn a_change_elsewhere_spares_the_rule_that_is_being_added() {
    let fixture = Fixture::new(lived_in());
    fixture.enter("apps");
    fixture.press(Key::UpArrow);
    fixture.press(Key::Return);
    fixture.write("Disc");
    let mut settings = fixture.settings();
    settings.skip_apps.push("Signal.exe".into());
    assert!(!fixture.change_elsewhere(settings.clone()));
    fixture.write("ord.exe");
    fixture.press(Key::Return);
    settings.skip_apps.push("Discord.exe".into());
    assert_eq!(fixture.settings(), settings);

    // One that was removed while it was open is open no more, so nothing has to open again.
    fixture.press(Key::Return);
    fixture.press(Key::Tab);
    assert_eq!(fixture.spot(), RuleSpot::Remove);
    fixture.press(Key::Return);
    assert!(!fixture.change_elsewhere(fixture.settings()));
}

#[test]
fn the_end_of_a_pasted_line_is_no_part_of_a_pattern() {
    let fixture = Fixture::new(Settings::default());
    let write = |list: &str, field, text: &str| {
        let id = fixture.desk.borrow_mut().add(list);
        assert!(fixture.rules().invoke_edited(id, field, text.into()));
        fixture.rules().invoke_closed(id);
    };
    // A field makes a blank of the end of a line.
    write("skip-patterns", 0, "ACME secret\r ");
    let desk = fixture.desk.borrow();
    let outcome = desk
        .compiled
        .judge(typed("ACME secret"), &from("excel.exe"));
    assert!(matches!(outcome, Outcome::LeftOut { .. }));
    drop(desk);
    write("file-rules", 0, " invoice ");
    let file = &fixture.settings().file_rules[0];
    assert_eq!(file.pattern.as_deref(), Some("invoice"));

    // For clean-up it is, and can be seen.
    for (text, name) in [("a ", "\u{201c}a \u{201d}"), (" a", "\u{201c} a\u{201d}")] {
        write("clean-replace", 0, text);
        let desk = fixture.desk.borrow();
        let rule = &desk.all("clean-replace").last().unwrap().rule;
        assert_eq!(desk.name(rule).0, name);
    }
}

#[test]
fn spaces_belong_to_a_pattern_and_not_to_a_name() {
    let mut settings = lived_in();
    settings.clean_links = false;
    settings.clean_replace = vec![CleanReplace {
        pattern: ready("prompts").pattern.into(),
        ..Default::default()
    }];
    let fixture = Fixture::new(settings);
    fixture.enter("clean");
    fixture.times(CLEAN_SWITCHES.len(), Key::Tab);
    fixture.press(Key::UpArrow);
    fixture.press(Key::Return);
    fixture.write("_");
    fixture.press(Key::Return);
    fixture.write(" ");
    fixture.press(Key::Return);
    fixture.write(" Code.exe ");
    fixture.press(Key::Return);
    let rules = fixture.settings().clean_replace;
    assert_eq!((&*rules[1].pattern, &*rules[1].replace), ("_", " "));
    assert_eq!(rules[1].app.as_deref(), Some("Code.exe"));
    let row = "_, becomes a space, only in Code.exe";
    fixture.part(AccessibleRole::ListItem, row);
    let desk = fixture.desk.borrow();
    let spaces = |count: usize| {
        desk.detail(&Rule::Clean(CleanReplace {
            pattern: "\t".into(),
            replace: " ".repeat(count),
            app: None,
        }))
    };
    assert_eq!(spaces(4), "becomes 4 spaces");
    // Pasted with the end of its line, and with a space that somebody forgot.
    for (replace, shown) in [("the\r ", "the\r "), (" the", " the"), ("\r", "\r")] {
        let detail = desk.detail(&Rule::Clean(CleanReplace {
            pattern: "teh".into(),
            replace: replace.into(),
            app: None,
        }));
        assert_eq!(detail, format!("becomes \u{201c}{shown}\u{201d}"));
    }
    drop(desk);

    // The space at the end of a ready-made one survives a change.
    fixture.press(Key::UpArrow);
    fixture.press(Key::Return);
    fixture.to_the_end();
    fixture.write("x");
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().clean_replace[0].pattern, r"(?m)^\$ x");
}

#[test]
fn a_new_clean_up_rule_waits_for_its_replacement() {
    let fixture = Fixture::new(Settings::default());
    fixture.enter("clean");
    fixture.times(CLEAN_SWITCHES.len(), Key::Tab);
    fixture.press(Key::Return);
    fixture.write("teh (");
    fixture.press(Key::Return);
    // What is wrong with it is said all the same.
    let wrong = |fixture: &Fixture| {
        let texts = fixture.texts();
        texts
            .iter()
            .any(|t| t.starts_with("This pattern cannot be read"))
    };
    assert!(wrong(&fixture));
    fixture.press(Key::Backtab);
    let field = fixture.part(AccessibleRole::TextInput, "Pattern");
    assert_eq!(field.accessible_value().unwrap(), "teh (");
    fixture.to_the_end();
    fixture.times(2, Key::Backspace);
    fixture.press(Key::Return);
    assert!(!wrong(&fixture));
    let cleaned = |fixture: &Fixture| {
        let desk = fixture.desk.borrow();
        match desk.compiled.judge(typed("teh cat"), &from("Slack.exe")) {
            Outcome::Save { cleaned, .. } => cleaned,
            _ => panic!("no rule leaves it out"),
        }
    };
    // Without it the rule would only remove.
    assert_eq!(cleaned(&fixture), None);
    fixture.write("the");
    fixture.press(Key::Return);
    assert_eq!(cleaned(&fixture).as_deref(), Some("the cat"));
    fixture.press(Key::Backtab);
    fixture.to_the_end();
    fixture.times(3, Key::Backspace);
    fixture.press(Key::Return);
    assert_eq!(cleaned(&fixture), None);
    // Whoever closes it means it like this.
    fixture.press(Key::Escape);
    assert_eq!(cleaned(&fixture).as_deref(), Some(" cat"));
}

#[test]
fn a_clean_up_rule_without_its_replacement_is_only_put_aside() {
    let fixture = Fixture::new(Settings::default());
    let missing = fixture.desk.borrow().lang.say("rules.unfinished", &[]);
    let begin = |text: &str| {
        fixture.enter_list("clean");
        fixture.press(Key::Home);
        fixture.press(Key::Return);
        fixture.write(text);
    };
    let is_unfinished = |name: &str, way: &str| {
        let row = fixture.part(AccessibleRole::ListItem, name);
        let about = row.accessible_description().unwrap();
        assert_eq!(about, missing.as_str(), "{way}");
        assert!(fixture.says(&missing), "{way}");
        assert!(fixture.settings().clean_replace.is_empty(), "{way}");
        row
    };
    let click = |role, label: &str| fixture.click(&fixture.part(role, label));
    let ways: [(&str, &dyn Fn()); 6] = [
        ("hidden", &|| fixture.hide()),
        ("opened anew", &|| {
            fixture.frame.invoke_open();
            turns();
        }),
        ("behind and then hidden", &|| {
            fixture.send(WindowEvent::WindowActiveChanged(false));
            fixture.frame.invoke_leave();
            fixture.send(WindowEvent::WindowActiveChanged(true));
            fixture.frame.invoke_open();
        }),
        ("another kind", &|| {
            click(AccessibleRole::ListItem, "Text, 0 rules");
        }),
        ("another rule", &|| {
            click(AccessibleRole::Button, "Add a pattern");
        }),
        ("back with Shift and Tab", &|| fixture.press(Key::Backtab)),
    ];
    for (way, go) in ways {
        begin(r"\d");
        go();
        assert_eq!(fixture.cleaned("Room 41"), "Room 41", "{way}");
        fixture.enter_list("clean");
        fixture.click(&is_unfinished(r"\d", way));
        // It is being filled in now.
        assert!(!fixture.says(&missing), "{way}");
        fixture.press(Key::Return);
        fixture.write("#");
        fixture.press(Key::Return);
        assert_eq!(fixture.cleaned("Room 41"), "Room ##", "{way}");
        fixture.press(Key::Escape);
        fixture.press(Key::Delete);
        assert_eq!(fixture.listed(), [""; 0], "{way}");
    }

    // Half of a replacement is none either.
    begin("teh");
    fixture.press(Key::Return);
    fixture.write("t");
    fixture.send(WindowEvent::WindowActiveChanged(false));
    assert_eq!(fixture.cleaned("teh cat"), "teh cat");
    fixture.send(WindowEvent::WindowActiveChanged(true));
    fixture.write("h");
    fixture.hide();
    assert_eq!(fixture.cleaned("teh cat"), "teh cat");
    fixture.enter_list("clean");
    is_unfinished("teh", "half");
    fixture.press(Key::Return);
    let field = fixture.part(AccessibleRole::TextInput, "Replace with");
    assert_eq!(field.accessible_value().unwrap(), "th");
    fixture.write("e");
    fixture.press(Key::Return);
    assert_eq!(fixture.cleaned("teh cat"), "the cat");
    fixture.press(Key::Escape);
    fixture.press(Key::Delete);

    // "Undo" brings back what was there, and that did not count.
    begin("teh");
    fixture.press(Key::Return);
    fixture.times(2, Key::Tab);
    assert_eq!(fixture.spot(), RuleSpot::Remove);
    fixture.press(Key::Return);
    fixture.click(&fixture.pointer_word("Undo"));
    assert_eq!(fixture.cleaned("teh cat"), "teh cat");
    is_unfinished("teh", "undone");
    // A click on its row closes it as Enter and Esc do.
    fixture.press(Key::Return);
    click(AccessibleRole::ListItem, "teh");
    assert_eq!(fixture.cleaned("teh cat"), " cat");
    assert!(!fixture.says(&missing));

    // A space is a replacement, and counts while the rule is still open.
    begin("_");
    fixture.press(Key::Return);
    fixture.write(" ");
    fixture.press(Key::Return);
    assert_eq!(fixture.spot(), RuleSpot::Inside);
    assert_eq!(fixture.cleaned("a_b"), "a b");
    fixture.send(WindowEvent::WindowActiveChanged(false));
    assert_eq!(fixture.cleaned("a_b"), "a b");
}

#[test]
fn a_change_does_not_count_because_the_window_goes() {
    let fixture = Fixture::new(lived_in());
    let pending = say(&fixture.desk.borrow().lang, "pending");
    type Case = (&'static str, usize, usize, &'static str, fn(&mut Settings));
    // The kind, the rule, the field, its label, and the settings with the change.
    let cases: [Case; 8] = [
        ("apps", 0, 0, "App", |s| s.skip_apps[0] = "t".into()),
        ("text", 2, 0, "Pattern", |s| {
            s.skip_patterns[2].pattern = "t".into();
        }),
        ("text", 2, 1, "Only in this app", |s| {
            s.skip_patterns[2].app = Some("t".into());
        }),
        ("formats", 1, 0, "App", |s| {
            s.app_formats[1].app = "t".into()
        }),
        ("groups", 0, 0, "Pattern", |s| {
            s.file_rules[0].pattern = Some("t".into());
        }),
        ("groups", 0, 2, "Group", |s| {
            s.file_rules[0].group = strings(&["t"]);
        }),
        ("clean", 0, 0, "Pattern", |s| {
            s.clean_replace[0].pattern = "t".into();
        }),
        ("clean", 0, 1, "Replace with", |s| {
            s.clean_replace[0].replace = "t".into();
        }),
    ];
    for (kind, rule, field, label, change) in cases {
        let what = format!("{label} of {kind}");
        let stands = || {
            let field = fixture.part(AccessibleRole::TextInput, label);
            let value = field.accessible_value().unwrap().to_string();
            (value, fixture.spot())
        };
        let go = || {
            fixture.enter_list(kind);
            fixture.times(rule, Key::DownArrow);
        };
        let write = || {
            fixture.press(Key::Return);
            fixture.times(field, Key::Return);
            let old = stands().0;
            fixture.write("t");
            old
        };
        let draft = ("t".to_string(), RuleSpot::Draft);
        go();
        let old = write();
        // Behind another window it stays where it is.
        fixture.send(WindowEvent::WindowActiveChanged(false));
        assert_eq!(fixture.settings(), lived_in(), "{what}");
        fixture.send(WindowEvent::WindowActiveChanged(true));
        assert_eq!(stands(), draft, "{what}");
        // Hidden, and once more without a look at it.
        fixture.hide();
        fixture.hide();
        assert_eq!(fixture.settings(), lived_in(), "{what}");
        go();
        assert!(fixture.says(&pending), "{what}");
        fixture.press(Key::Return);
        assert!(!fixture.says(&pending), "{what}");
        assert_eq!(stands(), draft, "{what}");
        // Hidden while it stands there again.
        fixture.hide();
        go();
        assert!(fixture.says(&pending), "{what}");
        // Esc gives it up, and the next one closes the rule.
        fixture.press(Key::Return);
        fixture.press(Key::Escape);
        assert_eq!(stands(), (old, RuleSpot::Inside), "{what}");
        fixture.press(Key::Escape);
        assert_eq!(fixture.spot(), RuleSpot::Rule, "{what}");
        assert!(!fixture.says(&pending), "{what}");
        fixture.hide();
        go();
        assert!(!fixture.says(&pending), "{what}");
        assert_eq!(fixture.settings(), lived_in(), "{what}");
        // Enter brings it into force.
        write();
        fixture.hide();
        go();
        fixture.press(Key::Return);
        fixture.press(Key::Return);
        let mut changed = lived_in();
        change(&mut changed);
        assert_eq!(fixture.settings(), changed, "{what}");
        fixture.hide();
        go();
        assert!(!fixture.says(&pending), "{what}");
        fixture.change_elsewhere(lived_in());
    }
}

#[test]
fn a_change_that_waits_is_handed_over_like_any_text() {
    let fixture = Fixture::new(lived_in());
    let pending = say(&fixture.desk.borrow().lang, "pending");
    let acme = r"\bACME-\d{5}\b";
    let row = format!("{acme}, only in Slack.exe");
    let pattern = || fixture.settings().skip_patterns[2].pattern.clone();
    let go = || {
        fixture.enter("text");
        fixture.times(2, Key::DownArrow);
    };
    let put_aside = || {
        go();
        fixture.press(Key::Return);
        fixture.write("t");
        fixture.hide();
        go();
        assert_eq!(pattern(), acme);
        assert!(fixture.says(&pending));
    };
    let click = |label: &str| fixture.click(&fixture.part(AccessibleRole::ListItem, label));
    let ways: [(&str, &dyn Fn()); 6] = [
        ("t", &|| fixture.press(Key::Tab)),
        ("t", &|| fixture.press(Key::Backtab)),
        ("t", &|| click(&row)),
        ("t", &|| click("Card numbers")),
        ("t", &|| click("Formats, 2 rules")),
        // The caret is behind it.
        ("tu", &|| {
            fixture.write("u");
            fixture.press(Key::Return);
        }),
    ];
    for (at, (expected, go_on)) in ways.into_iter().enumerate() {
        put_aside();
        fixture.press(Key::Return);
        go_on();
        assert_eq!(pattern(), expected, "way {at}");
        fixture.enter("text");
        assert!(!fixture.says(&pending), "way {at}");
        fixture.change_elsewhere(lived_in());
    }

    // It stays with its rule when others change, and when the rule goes and comes back.
    put_aside();
    let mut settings = lived_in();
    settings.skip_patterns.remove(0);
    fixture.change_elsewhere(settings.clone());
    assert!(fixture.says(&pending));
    fixture.press(Key::Delete);
    assert!(!fixture.says(&pending));
    fixture.click(&fixture.pointer_word("Undo"));
    assert!(fixture.says(&pending));
    assert_eq!(fixture.settings(), settings);
    fixture.change_elsewhere(lived_in());

    // A window that is behind another one can hide too.
    fixture.enter("apps");
    fixture.press(Key::Return);
    fixture.write("t");
    fixture.send(WindowEvent::WindowActiveChanged(false));
    fixture.frame.invoke_leave();
    fixture.send(WindowEvent::WindowActiveChanged(true));
    fixture.frame.invoke_open();
    fixture.enter("apps");
    assert!(fixture.says(&pending));
    // The rule goes on as it was, so nothing is wrong with it.
    let row = fixture.part(AccessibleRole::ListItem, "KeePassXC.exe");
    assert_eq!(row.accessible_description().unwrap(), pending);
    fixture.part(AccessibleRole::ListItem, "Apps and windows, 4 rules");
    assert_eq!(fixture.settings(), lived_in());

    // Nothing at all is no text to keep.
    fixture.press(Key::Return);
    fixture.press(Key::Escape);
    fixture.write("x");
    fixture.press(Key::Backspace);
    fixture.hide();
    fixture.enter("apps");
    assert!(!fixture.says(&pending));
    assert_eq!(fixture.settings(), lived_in());
}

#[test]
fn a_list_without_a_usable_rule_says_so() {
    let settings = Settings {
        only_apps: strings(&["backup.exe --quiet"]),
        ..Default::default()
    };
    let fixture = Fixture::new(settings);
    let sentence = fixture.desk.borrow().lang.say("rules.whole-list", &[]);
    let said = fixture.part(AccessibleRole::Text, &sentence);
    let add = fixture.part(AccessibleRole::ListItem, "backup.exe --quiet");
    assert!(said.absolute_position().y < add.absolute_position().y);
    // One rule, and not one more for the list.
    fixture.part(
        AccessibleRole::ListItem,
        "Apps and windows, 1 rule, 1 not used",
    );
}

#[test]
fn a_rule_without_a_name_is_still_called_something() {
    let settings = Settings {
        skip_patterns: vec![PatternRule {
            pattern: "".into(),
            app: Some("Slack.exe".into()),
        }],
        ..Default::default()
    };
    let fixture = Fixture::new(settings);
    fixture.enter("text");
    fixture.part(AccessibleRole::ListItem, "new rule, only in Slack.exe");
}

#[test]
fn formats_written_by_hand_are_understood() {
    let rule = |keep: &[&str], skip: &[&str]| AppFormats {
        app: "winword.exe".into(),
        keep: strings(keep),
        skip: strings(skip),
    };
    let on = |rule: &AppFormats| -> Vec<String> {
        let (named, _) = formats(rule);
        let on = named.iter().filter(|(_, on)| *on);
        on.map(|(name, _)| name.to_string()).collect()
    };
    assert_eq!(
        on(&rule(&[], &["text/plain"])),
        ["html", "rtf", "image", "files"]
    );
    assert_eq!(on(&rule(&[], &["text/*"])), ["image"]);
    assert_eq!(
        on(&rule(&["TEXT/HTML", "win:Link*"], &[])),
        ["html", "win:Link*"]
    );

    let settings = Settings {
        app_formats: vec![rule(&[], &["text/*"])],
        ..Default::default()
    };
    let fixture = Fixture::new(settings);
    let id = fixture.desk.borrow().all("app-formats")[0].id;
    fixture
        .rules()
        .invoke_part_switched(id, "html".into(), true);
    // The rest of what the star stood for stays out.
    assert_eq!(
        fixture.settings().app_formats[0].skip,
        ["text", "rtf", "files"]
    );
}

#[test]
fn the_result_shows_where_the_text_changed() {
    let settings = Settings {
        clean_links: true,
        ..Default::default()
    };
    let fixture = Fixture::new(settings);
    let long = "The minutes of the last meeting are below. ".repeat(20);
    let text = format!("{long}See https://a.org/x?utm_source=news today. {long}");
    fixture.test(typed(&text), from("Slack.exe"));
    let result = fixture.rules().get_result();
    assert!(result.contains("See https://a.org/x today."), "{result}");
    assert!(result.starts_with('\u{2026}') && result.ends_with('\u{2026}'));
}

/// When something moves next without anybody touching it.
fn due() -> Option<Duration> {
    wait(3_000);
    wait(1);
    slint::platform::duration_until_next_timer_update()
}

#[test]
fn a_screen_at_rest_runs_no_timer() {
    let fixture = Fixture::new(lived_in());
    fixture.test(typed("Card 4111 1111 1111 1111"), from("Slack.exe"));
    assert_eq!(fixture.rules().get_steps().row_count(), 1);
    assert_eq!(due(), None);
    fixture.enter("apps");
    fixture.press(Key::Return);
    fixture.write("Signal");
    fixture.press(Key::Return);
    fixture.press(Key::Delete);
    assert_eq!(due(), None);
}

#[test]
fn an_excerpt_is_written_as_it_is() {
    let fixture = Fixture::new(lived_in());
    let text = "# 4111 1111 1111 1111\n\n* a\n<b>\u{a0}\\_x_ [y](z)";
    let height = |text: &str| {
        fixture.test(typed(text), from("Slack.exe"));
        fixture.part(AccessibleRole::Text, text).size().height
    };
    // Four lines, whose heights are rounded together.
    let one = height("4111 1111 1111 1111");
    assert_eq!((height(text) / one).round(), 4.0);
}

/// How many pixels of the page on the right have a colour.
fn count(picture: &[Rgb8Pixel], colour: slint::Color) -> usize {
    let colour = Rgb8Pixel::new(colour.red(), colour.green(), colour.blue());
    let pixels = picture.iter().enumerate();
    pixels
        .filter(|(at, pixel)| at % 720 > 300 && **pixel == colour)
        .count()
}

#[test]
fn a_match_is_marked_on_the_screen() {
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    NOW.set(Some(Duration::ZERO));
    slint::platform::set_platform(Box::new(Screen(screen.clone()))).unwrap();
    let fixture = Fixture::on_this_platform(lived_in(), "en");
    screen.set_size(PhysicalSize::new(720, 440));
    let theme = fixture.frame.global::<Theme>();
    theme.set_wanted(ColorScheme::Light);
    fixture.test(typed("Card 4111 1111 1111 1111"), from("Slack.exe"));
    let marked = count(&draw(&screen), theme.get_marked());
    assert!(marked > 500, "{marked}");

    let steps = fixture.rules().get_steps();
    let mut step = steps.row_data(0).unwrap();
    step.to = step.from;
    steps.set_row_data(0, step);
    turns();
    assert_eq!(count(&draw(&screen), theme.get_marked()), 0);
}

struct Screen(Rc<MinimalSoftwareWindow>);

impl Platform for Screen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }

    fn duration_since_start(&self) -> Duration {
        NOW.get().unwrap()
    }
}

fn draw(screen: &MinimalSoftwareWindow) -> Vec<Rgb8Pixel> {
    slint::platform::update_timers_and_animations();
    screen.request_redraw();
    let size = screen.size();
    let mut pixels = vec![Rgb8Pixel::default(); (size.width * size.height) as usize];
    screen.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, size.width as usize);
    });
    pixels
}

fn save(screen: &MinimalSoftwareWindow, path: std::path::PathBuf) {
    let size = screen.size();
    let pixels = draw(screen);
    let bytes: Vec<u8> = pixels.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    let file = std::fs::File::create(path).unwrap();
    let mut picture = png::Encoder::new(file, size.width, size.height);
    picture.set_color(png::ColorType::Rgb);
    let mut picture = picture.write_header().unwrap();
    picture.write_image_data(&bytes).unwrap();
}

/// Whether the row of pixels at `middle` ends with an ellipsis, whose dots are lower than any letter
/// is high.
fn ends_with_dots(picture: &[Rgb8Pixel], width: usize, across: Range<f32>, middle: f32) -> bool {
    let rows = middle as usize - 7..middle as usize + 7;
    // Between two letters or lines, whatever stands there.
    let paper = picture[(middle as usize + 9) * width + across.start as usize];
    let columns = across.start as usize..across.end as usize;
    let inked: Vec<(usize, usize, usize)> = columns
        .filter_map(|x| {
            let mut ink = rows.clone().filter(|y| picture[y * width + x] != paper);
            let top = ink.next()?;
            Some((x, top, ink.next_back().unwrap_or(top)))
        })
        .collect();
    let Some(&(last, ..)) = inked.last() else {
        return false;
    };
    let mut end = inked.iter().filter(|(x, ..)| x + 6 > last);
    end.all(|(_, top, low)| low - top < 4)
}

#[test]
fn a_long_name_ends_with_a_mark() {
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    NOW.set(Some(Duration::ZERO));
    slint::platform::set_platform(Box::new(Screen(screen.clone()))).unwrap();
    let fixture = Fixture::on_this_platform(long(), "en");
    screen.set_size(PhysicalSize::new(720, 440));
    let theme = fixture.frame.global::<Theme>();
    theme.set_wanted(ColorScheme::Light);
    fixture.enter("text");
    let picture = draw(&screen);
    let faces = ElementHandle::find_by_element_type_name(&fixture.frame, "Face");
    // The first is the line that adds a rule.
    let ends: Vec<bool> = faces
        .skip(1)
        .take(3)
        .map(|face| {
            let (at, size) = (face.absolute_position(), face.size());
            let right = at.x + size.width - 9.0;
            ends_with_dots(&picture, 720, right - 40.0..right, at.y + 13.0)
        })
        .collect();
    assert_eq!(ends, [false, true, true]);
}

fn hints(fixture: &Fixture, german: bool) {
    let spot = fixture.frame.get_spot();
    let word = |en: &'static str, de: &'static str| if german { de } else { en };
    let back = ("Esc", word("back", "zur\u{fc}ck"));
    let done = ("Esc", word("done", "fertig"));
    let toggle = ("Enter", word("on or off", "ein oder aus"));
    let remove = word("remove", "entfernen");
    let keys = match spot {
        RuleSpot::Rule => vec![
            ("Enter", word("change", "\u{e4}ndern")),
            ("Delete", remove),
            back,
        ],
        RuleSpot::Add | RuleSpot::Ready => {
            vec![("Enter", word("add", "hinzuf\u{fc}gen")), back]
        }
        RuleSpot::Undo => vec![("Enter", word("undo", "r\u{fc}ckg\u{e4}ngig")), back],
        RuleSpot::Inside => vec![("Enter", word("next", "weiter")), done],
        RuleSpot::Draft => vec![
            ("Enter", word("keep", "\u{fc}bernehmen")),
            ("Esc", word("drop", "verwerfen")),
        ],
        RuleSpot::Part => vec![toggle, done],
        RuleSpot::Remove => vec![("Enter", remove), done],
        RuleSpot::Kind => vec![("Enter", word("open", "\u{f6}ffnen")), back],
        RuleSpot::Notice => vec![("Enter", word("go on", "fortsetzen")), back],
        RuleSpot::Switch => vec![toggle, back],
        RuleSpot::Step => vec![("Enter", word("show the rule", "Regel zeigen")), back],
        RuleSpot::Elsewhere => vec![back],
    };
    let keys = keys.into_iter().map(|(key, action)| Hint {
        key: key.into(),
        action: action.into(),
    });
    let model = ModelRc::new(keys.collect::<VecModel<_>>());
    fixture.frame.set_keys(model);
}

/// PICTURES=<folder> cargo test -p hoardling --test rules_screen -- --ignored
#[test]
#[ignore = "draws pictures for a person to look at"]
fn pictures() {
    let folder = std::path::PathBuf::from(std::env::var_os("PICTURES").expect("PICTURES is set"));
    std::fs::create_dir_all(&folder).unwrap();
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    NOW.set(Some(Duration::ZERO));
    slint::platform::set_platform(Box::new(Screen(screen.clone()))).unwrap();

    let broken = || {
        let mut settings = lived_in();
        settings.skip_apps.push("backup.exe --quiet".into());
        settings.skip_patterns.insert(1, pattern("(salary|bonus"));
        settings
    };
    let keys = || {
        let mut settings = lived_in();
        settings.skip_patterns.push(pattern(ready("keys").pattern));
        settings
    };
    let spaced = || {
        let mut settings = lived_in();
        settings.clean_replace.push(CleanReplace {
            pattern: "tel. ".into(),
            replace: "phone ".into(),
            app: None,
        });
        settings
    };
    let unfinished = |f: &Fixture| {
        f.enter_list("clean");
        f.press(Key::UpArrow);
        f.press(Key::Return);
        f.write(r"\d");
        f.hide();
        f.enter_list("clean");
        f.press(Key::DownArrow);
    };
    let waiting = |f: &Fixture| {
        f.enter("text");
        f.times(2, Key::DownArrow);
        f.press(Key::Return);
        f.write("t");
        f.hide();
        f.enter("text");
        f.times(2, Key::DownArrow);
    };
    let mail = "Hi Mira, please book the train with 4111 1111 1111 1111, valid until 04/28. The seats are in coach 7. Thanks!";
    let hebrew = "\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{5de}\u{5d9}\u{5e8}\u{5d4}, \u{5d4}\u{5db}\u{5e8}\u{5d8}\u{5d9}\u{5e1} \u{5d4}\u{5d5}\u{5d0} 5500 0000 0000 0004 \u{5d5}\u{5d4}\u{5e8}\u{5db}\u{5d1}\u{5ea} \u{5de}\u{5d2}\u{5d9}\u{5e2}\u{5d4} \u{5d1}-14:20";

    type Set<'a> = Box<dyn Fn(&Fixture) + 'a>;
    type State<'a> = (&'a str, (u32, u32), &'a str, Settings, Set<'a>);
    let normal = (720, 440);
    let states: Vec<State> = vec![
        ("apps", normal, "en", lived_in(), Box::new(|_| ())),
        (
            "text",
            normal,
            "en",
            lived_in(),
            Box::new(|f| {
                f.enter("text");
                f.press(Key::DownArrow);
            }),
        ),
        (
            "text-many",
            normal,
            "en",
            many(),
            Box::new(|f| {
                f.enter("text");
                f.times(24, Key::DownArrow);
            }),
        ),
        (
            "text-long",
            normal,
            "en",
            long(),
            Box::new(|f| f.enter("text")),
        ),
        (
            "text-empty",
            normal,
            "en",
            Settings::default(),
            Box::new(|f| {
                f.enter("text");
                f.press(Key::DownArrow);
            }),
        ),
        (
            "text-open",
            normal,
            "en",
            lived_in(),
            Box::new(|f| {
                f.enter("text");
                f.times(2, Key::DownArrow);
                f.press(Key::Return);
            }),
        ),
        (
            "text-broken",
            normal,
            "en",
            broken(),
            Box::new(|f| {
                f.enter("text");
            }),
        ),
        (
            "apps-broken",
            normal,
            "en",
            broken(),
            Box::new(|f| {
                f.enter("apps");
                f.times(2, Key::DownArrow);
            }),
        ),
        (
            "apps-writing",
            normal,
            "en",
            lived_in(),
            Box::new(|f| {
                f.enter("apps");
                f.press(Key::UpArrow);
                f.press(Key::Return);
                f.write("Signal");
            }),
        ),
        (
            "apps-removed",
            normal,
            "en",
            lived_in(),
            Box::new(|f| {
                f.enter("apps");
                f.press(Key::DownArrow);
                f.press(Key::Delete);
            }),
        ),
        (
            "apps-undo",
            normal,
            "en",
            lived_in(),
            Box::new(|f| {
                f.enter("apps");
                f.press(Key::DownArrow);
                f.press(Key::Delete);
                f.press(Key::Tab);
            }),
        ),
        (
            "apps-refused",
            normal,
            "en",
            lived_in(),
            Box::new(|f| {
                f.enter("apps");
                f.press(Key::Return);
                f.press(Key::Backspace);
                f.press(Key::Return);
            }),
        ),
        (
            "apps-none-usable",
            normal,
            "en",
            Settings {
                only_apps: strings(&["backup.exe --quiet"]),
                ..Default::default()
            },
            Box::new(|f| f.enter("apps")),
        ),
        (
            "text-unread",
            normal,
            "en",
            lived_in(),
            Box::new(|f| {
                f.unread();
                f.enter("text");
            }),
        ),
        (
            "test-unread",
            normal,
            "en",
            lived_in(),
            Box::new(|f| {
                f.unread();
                f.test(typed(mail), from("Thunderbird.exe"));
            }),
        ),
        (
            "formats",
            normal,
            "en",
            lived_in(),
            Box::new(|f| {
                f.enter("formats");
                f.press(Key::Return);
            }),
        ),
        (
            "groups",
            normal,
            "en",
            lived_in(),
            Box::new(|f| f.enter("groups")),
        ),
        (
            "clean",
            normal,
            "en",
            lived_in(),
            Box::new(|f| f.enter("clean")),
        ),
        (
            "test-left-out",
            normal,
            "en",
            lived_in(),
            Box::new(|f| {
                f.test(typed(mail), from("Thunderbird.exe"));
            }),
        ),
        (
            "test-changed",
            normal,
            "en",
            lived_in(),
            Box::new(|f| {
                let link = "https://www.bahn.de/buchung/fahrplan?from=Berlin&to=Prague&utm_source=newsletter&utm_campaign=winter";
                f.test(typed(link), from("firefox.exe"));
            }),
        ),
        (
            "test-long-address",
            normal,
            "en",
            lived_in(),
            Box::new(|f| {
                let page = "k7Qm2xVb9T".repeat(12);
                let link = format!("https://shop.example.org/{page}?utm_source=newsletter");
                f.test(typed(&link), from("firefox.exe"));
            }),
        ),
        (
            "test-long-word",
            normal,
            "en",
            keys(),
            Box::new(|f| {
                let key = format!("sk-proj-{}", "Ab3dEf6hIj9kLmNoPqRs".repeat(30));
                f.test(typed(&key), from("Slack.exe"));
            }),
        ),
        (
            "test-formats",
            normal,
            "en",
            lived_in(),
            Box::new(|f| {
                let word = copied(&[
                    ("text/plain", "Minutes of 14 December"),
                    ("text/html", "<p>Minutes of 14 December</p>"),
                    ("text/rtf", "{\\rtf1 Minutes of 14 December}"),
                ]);
                f.test(word, from("winword.exe"));
            }),
        ),
        (
            "test-saved",
            normal,
            "en",
            lived_in(),
            Box::new(|f| {
                f.test(
                    typed("2 onions, 400 g chickpeas, coconut milk"),
                    from("Signal.exe"),
                );
            }),
        ),
        (
            "test-signs",
            normal,
            "en",
            lived_in(),
            Box::new(|f| {
                let text = "# **4111** 4111 1111 1111 1111\n\n* a\n<b>\u{a0}\\_x_ [y](z)";
                f.test(typed(text), from("Slack.exe"));
            }),
        ),
        (
            "test-rtl",
            normal,
            "en",
            lived_in(),
            Box::new(|f| {
                f.test(typed(hebrew), from("Telegram.exe"));
            }),
        ),
        (
            "test-no-clip",
            normal,
            "en",
            lived_in(),
            Box::new(|f| f.enter("test")),
        ),
        (
            "german-text",
            normal,
            "de",
            broken(),
            Box::new(|f| {
                f.enter("text");
                f.times(3, Key::DownArrow);
                f.press(Key::Return);
            }),
        ),
        (
            "german-clean",
            normal,
            "de",
            lived_in(),
            Box::new(|f| f.enter("clean")),
        ),
        (
            "german-test",
            normal,
            "de",
            lived_in(),
            Box::new(|f| {
                f.test(typed(mail), from("Thunderbird.exe"));
            }),
        ),
        (
            "small-text",
            (480, 260),
            "en",
            lived_in(),
            Box::new(|f| {
                f.enter("text");
            }),
        ),
        (
            "small-broken",
            (480, 260),
            "de",
            broken(),
            Box::new(|f| {
                f.enter("text");
                f.press(Key::DownArrow);
            }),
        ),
        (
            "small-long-address",
            (480, 260),
            "de",
            lived_in(),
            Box::new(|f| {
                let page = "k7Qm2xVb9T".repeat(24);
                let link = format!("https://shop.example.org/{page}?utm_source=newsletter");
                f.test(typed(&link), from("firefox.exe"));
            }),
        ),
        (
            "clean-spaces",
            normal,
            "en",
            spaced(),
            Box::new(|f| {
                f.enter("clean");
                f.times(CLEAN_SWITCHES.len(), Key::Tab);
                f.press(Key::DownArrow);
            }),
        ),
        (
            "clean-unfinished",
            normal,
            "en",
            lived_in(),
            Box::new(unfinished),
        ),
        ("text-pending", normal, "en", lived_in(), Box::new(waiting)),
        (
            "small-unfinished",
            (480, 260),
            "de",
            lived_in(),
            Box::new(unfinished),
        ),
        (
            "small-pending",
            (480, 260),
            "de",
            lived_in(),
            Box::new(waiting),
        ),
        (
            "small-test",
            (480, 260),
            "de",
            lived_in(),
            Box::new(|f| {
                f.test(typed(mail), from("Thunderbird.exe"));
            }),
        ),
    ];
    let only = std::env::var("ONLY").unwrap_or_default();
    for (theme, scheme) in [("light", ColorScheme::Light), ("dark", ColorScheme::Dark)] {
        for scale in [1, 2] {
            for (name, (width, height), language, settings, set) in &states {
                if !format!("{name}-{theme}-{scale}00").contains(&only) {
                    continue;
                }
                let fixture = Fixture::on_this_platform(settings.clone(), language);
                fixture.send(WindowEvent::ScaleFactorChanged {
                    scale_factor: scale as f32,
                });
                screen.set_size(PhysicalSize::new(width * scale, height * scale));
                fixture.frame.global::<Theme>().set_wanted(scheme);
                if *language == "de" {
                    fixture.frame.set_search("Suchen".into());
                }
                set(&fixture);
                hints(&fixture, *language == "de");
                wait(5);
                save(
                    &screen,
                    folder.join(format!("{name}-{theme}-{scale}00.png")),
                );
            }
        }
    }
}
