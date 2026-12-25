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
use hoardling::rules_view::{Compiled, Outcome, compile};
use hoardling::settings::{AppFormats, CleanReplace, FileRule, Loaded, PatternRule, Settings};
use hoardling::settings_view;
use hoardling_core::{Capture, Format, Source};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery, mock_elapsed_time};
use slint::language::ColorScheme;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Key, Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{
    ComponentHandle, LogicalPosition, LogicalSize, Model, ModelRc, PhysicalSize, PlatformError,
    Rgb8Pixel, SharedString, VecModel,
};

slint::slint! {
    import { Theme } from "../ui/theme.slint";
    import { Describe, Descriptions, Help } from "../ui/describe.slint";
    import { Label, QuietLabel } from "../ui/parts.slint";
    import { ReadyRule, RuleField, RuleKind, RuleList, RuleRow, RuleSpot, RuleStep, RuleSwitch, Rules, RulesScreen } from "../ui/rules.slint";

    export { Describe, Help, ReadyRule, RuleField, RuleKind, RuleList, RuleRow, RuleStep, RuleSwitch, Rules, Theme }

    export struct Hint {
        key: string,
        action: string,
    }

    // What the window puts around a screen.
    export component Frame inherits Window {
        in property <[Hint]> keys;
        in property <string> search: "Search";
        out property <RuleSpot> spot: screen.spot;
        callback escaped();

        public function open() {
            screen.open();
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

const READY: [Ready; 10] = [
    leave_out(
        "cards",
        r"\b(?:[2-6]\d{3}(?:[ -]?\d{4}){3}|3[47]\d{2}[ -]?\d{6}[ -]?\d{5})\b",
        "4111 1111 1111 1111",
    ),
    // Only a text that is nothing but the code. Six digits stand in many others.
    leave_out("codes", r"^\s*\d{3}[ -]?\d{3}\s*$", "492 817"),
    leave_out(
        "passwords",
        r"(?i)\b(?:password|passwort|passphrase|pwd|pin)\s*[:=]\s*\S",
        "Password: tulip-49-harbour",
    ),
    leave_out(
        "keys",
        r"\b(?:sk-|gh[pousr]_|github_pat_|glpat-|xox[abprs]-|AKIA|AIza)[0-9A-Za-z_-]{16,}",
        concat!("AKIA", "IOSFODNN7EXAMPLE"),
    ),
    leave_out(
        "private-keys",
        r"-----BEGIN [A-Z ]*PRIVATE KEY-----",
        concat!("-----", "BEGIN PRIVATE KEY-----"),
    ),
    leave_out(
        "accounts",
        r"\b[A-Z]{2}\d{2}(?: ?[A-Z0-9]{4}){2,7}(?: ?[A-Z0-9]{1,3})?\b",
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

fn say(lang: &Lang, key: &str) -> SharedString {
    say_with(lang, key, &[])
}

fn say_with(lang: &Lang, key: &str, values: &[(&str, &str)]) -> SharedString {
    lang.say(&format!("rules-screen.{key}"), values).into()
}

fn describe(lang: &Lang, id: &str) -> Help {
    let entry = help::entry(id).expect("the ids of this file are in help.rs");
    let cost = match entry.cost {
        help::Cost::None => "".into(),
        help::Cost::NotMeasured => say(lang, "not-measured"),
        help::Cost::Measured(text) => text.into(),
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

/// The id of a list with its rules and those that are ready-made.
type Shown = (&'static str, Rc<VecModel<RuleRow>>, Rc<VecModel<ReadyRule>>);

struct Desk {
    lang: Lang,
    loaded: Loaded,
    compiled: Compiled,
    /// The ids of the rules of each list, in the order of the settings.
    ids: HashMap<&'static str, Vec<i32>>,
    last_id: i32,
    clip: Option<Tested>,

    kinds: Rc<VecModel<RuleKind>>,
    switches: Rc<VecModel<RuleSwitch>>,
    /// Of the kind that is shown.
    lists: Vec<Shown>,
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
    let mut at = 0;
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
}

impl Desk {
    fn new(settings: Settings, lang: Lang) -> Desk {
        let folder = tempfile::tempdir().unwrap();
        let mut loaded = Settings::load(folder.path());
        loaded.settings = settings;
        let mut desk = Desk {
            compiled: compile(&loaded, &lang),
            lang,
            loaded,
            ids: HashMap::new(),
            last_id: 0,
            clip: None,
            kinds: Rc::default(),
            switches: Rc::default(),
            lists: Vec::new(),
            fields: Rc::default(),
            parts: Rc::default(),
            open: 0,
        };
        for (_, lists) in KINDS {
            for list in lists {
                let ids = (0..desk.length(list)).map(|_| desk.next_id()).collect();
                desk.ids.insert(list, ids);
            }
        }
        desk
    }

    fn next_id(&mut self) -> i32 {
        self.last_id += 1;
        self.last_id
    }

    fn texts(&self, list: &str) -> &Vec<String> {
        let settings = &self.loaded.settings;
        match list {
            "only-apps" => &settings.only_apps,
            "skip-windows" => &settings.skip_windows,
            "skip-pages" => &settings.skip_pages,
            _ => &settings.skip_apps,
        }
    }

    fn texts_mut(&mut self, list: &str) -> &mut Vec<String> {
        let settings = &mut self.loaded.settings;
        match list {
            "only-apps" => &mut settings.only_apps,
            "skip-windows" => &mut settings.skip_windows,
            "skip-pages" => &mut settings.skip_pages,
            _ => &mut settings.skip_apps,
        }
    }

    fn length(&self, list: &str) -> usize {
        let settings = &self.loaded.settings;
        match list {
            "skip-patterns" => settings.skip_patterns.len(),
            "app-formats" => settings.app_formats.len(),
            "file-rules" => settings.file_rules.len(),
            "clean-replace" => settings.clean_replace.len(),
            _ => self.texts(list).len(),
        }
    }

    /// The list and the row of a rule. It may be gone.
    fn find(&self, id: i32) -> Option<(&'static str, usize)> {
        self.ids.iter().find_map(|(list, ids)| {
            let at = ids.iter().position(|other| *other == id)?;
            Some((*list, at))
        })
    }

    fn problem(&self, list: &str, at: usize) -> SharedString {
        let mut problems = self.compiled.problems.iter();
        let found = problems.find(|p| p.list == list && p.at == Some(at));
        found.map_or("".into(), |p| p.sentence.as_str().into())
    }

    fn kind(&self, at: usize) -> RuleKind {
        let lang = &self.lang;
        if at == TEST {
            return RuleKind {
                id: "test".into(),
                name: describe(lang, "rule-test").label,
                apart: true,
                ..Default::default()
            };
        }
        let (id, lists) = KINDS[at];
        let settings = &self.loaded.settings;
        let mut rules: usize = lists.iter().map(|list| self.length(list)).sum();
        if id == "clean" {
            let switches = [
                settings.clean_links,
                settings.clean_empty_lines,
                settings.clean_line_ends,
            ];
            rules += switches.iter().filter(|on| **on).count();
        }
        let problems = self.compiled.problems.iter();
        let unused = problems.filter(|p| lists.contains(&p.list)).count();
        let note = match unused {
            0 => String::new(),
            _ => lang.count("rules-screen.unused", unused as u64, &[]),
        };
        let mut spoken = lang.count("rules-screen.rules", rules as u64, &[]);
        if unused > 0 {
            spoken = format!("{spoken}, {note}");
        }
        RuleKind {
            id: id.into(),
            name: say(lang, id),
            section: match id {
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
    fn name(&self, list: &str, at: usize) -> (SharedString, bool) {
        let settings = &self.loaded.settings;
        let pattern = match list {
            "skip-patterns" => settings.skip_patterns[at].pattern.as_str(),
            "clean-replace" => settings.clean_replace[at].pattern.as_str(),
            "app-formats" => return (settings.app_formats[at].app.as_str().into(), false),
            "file-rules" => {
                let rule = &settings.file_rules[at];
                match &rule.pattern {
                    Some(pattern) => pattern,
                    None => return (rule.app.clone().unwrap_or_default().into(), false),
                }
            }
            _ => return (self.texts(list)[at].as_str().into(), false),
        };
        let mut ready = READY.iter().filter(|ready| ready.list == list);
        match ready.find(|ready| ready.pattern == pattern) {
            Some(ready) => (say(&self.lang, &format!("ready-made.{}", ready.key)), false),
            None => (pattern.into(), true),
        }
    }

    fn detail(&self, list: &str, at: usize) -> String {
        let (settings, lang) = (&self.loaded.settings, &self.lang);
        let mut parts = Vec::new();
        let app = match list {
            "skip-patterns" => settings.skip_patterns[at].app.as_ref(),
            "clean-replace" => {
                let rule = &settings.clean_replace[at];
                if !rule.pattern.is_empty() {
                    parts.push(match rule.replace.as_str() {
                        "" => say(lang, "removed").to_string(),
                        text => say_with(lang, "becomes", &[("text", text)]).to_string(),
                    });
                }
                rule.app.as_ref()
            }
            "app-formats" => {
                let (formats, rest) = formats(&settings.app_formats[at]);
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
            "file-rules" => {
                let rule = &settings.file_rules[at];
                if !rule.group.is_empty() {
                    let group = rule.group.join(" / ");
                    parts.push(say_with(lang, "into", &[("group", &group)]).to_string());
                }
                rule.app.as_ref().filter(|_| rule.pattern.is_some())
            }
            _ => None,
        };
        if let Some(app) = app {
            parts.push(say_with(lang, "only-in", &[("app", app)]).to_string());
        }
        parts.join(", ")
    }

    fn rows(&self, list: &'static str) -> Vec<RuleRow> {
        let ids = self.ids[list].iter().enumerate();
        ids.map(|(at, id)| {
            let (name, code) = self.name(list, at);
            RuleRow {
                id: *id,
                name,
                code,
                detail: self.detail(list, at).into(),
                problem: self.problem(list, at),
            }
        })
        .collect()
    }

    fn ready(&self, list: &str) -> Vec<ReadyRule> {
        let settings = &self.loaded.settings;
        let has = |pattern: &str| match list {
            "skip-patterns" => settings.skip_patterns.iter().any(|r| r.pattern == pattern),
            "clean-replace" => settings.clean_replace.iter().any(|r| r.pattern == pattern),
            _ => {
                let mut rules = settings.file_rules.iter();
                rules.any(|r| r.pattern.as_deref() == Some(pattern))
            }
        };
        let left = READY.iter().filter(|r| r.list == list && !has(r.pattern));
        left.map(|ready| ReadyRule {
            id: ready.key.into(),
            name: say(&self.lang, &format!("ready-made.{}", ready.key)),
            sample: ready.sample.into(),
        })
        .collect()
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

    fn field_rows(&self, list: &str, at: usize) -> Vec<RuleField> {
        let (settings, lang) = (&self.loaded.settings, &self.lang);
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
            hint: match key {
                "only-app" => say(lang, "every-app"),
                _ => "".into(),
            },
        };
        let app = |app: &Option<String>| field("only-app", app.as_deref().unwrap_or(""));
        match list {
            "skip-patterns" => {
                let rule = &settings.skip_patterns[at];
                vec![field("pattern", &rule.pattern), app(&rule.app)]
            }
            "app-formats" => vec![field("app", &settings.app_formats[at].app)],
            "file-rules" => {
                let rule = &settings.file_rules[at];
                vec![
                    field("pattern", rule.pattern.as_deref().unwrap_or("")),
                    app(&rule.app),
                    field("group", &rule.group.join(" / ")),
                ]
            }
            "clean-replace" => {
                let rule = &settings.clean_replace[at];
                vec![
                    field("pattern", &rule.pattern),
                    field("replace", &rule.replace),
                    app(&rule.app),
                ]
            }
            "skip-windows" => vec![field("title", &self.texts(list)[at])],
            "skip-pages" => vec![field("page", &self.texts(list)[at])],
            _ => vec![field("app", &self.texts(list)[at])],
        }
    }

    fn part_rows(&self, list: &str, at: usize) -> Vec<RuleSwitch> {
        if list != "app-formats" {
            return Vec::new();
        }
        let (formats, rest) = formats(&self.loaded.settings.app_formats[at]);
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

    fn edit(&mut self, id: i32, field: usize, text: &str) -> bool {
        let Some((list, at)) = self.find(id) else {
            return false;
        };
        let text = text.trim().to_string();
        let maybe = (!text.is_empty()).then(|| text.clone());
        let settings = &mut self.loaded.settings;
        match (list, field) {
            ("skip-patterns", 0) => settings.skip_patterns[at].pattern = text,
            ("skip-patterns", _) => settings.skip_patterns[at].app = maybe,
            ("app-formats", _) => settings.app_formats[at].app = text,
            ("file-rules", 0) => settings.file_rules[at].pattern = maybe,
            ("file-rules", 1) => settings.file_rules[at].app = maybe,
            ("file-rules", _) => {
                let names = text.split('/').map(str::trim).filter(|n| !n.is_empty());
                settings.file_rules[at].group = names.map(String::from).collect();
            }
            ("clean-replace", 0) => settings.clean_replace[at].pattern = text,
            ("clean-replace", 1) => settings.clean_replace[at].replace = text,
            ("clean-replace", _) => settings.clean_replace[at].app = maybe,
            _ => self.texts_mut(list)[at] = text,
        }
        true
    }

    fn switch_part(&mut self, id: i32, part: &str, on: bool) {
        let Some(("app-formats", at)) = self.find(id) else {
            return;
        };
        let rule = &mut self.loaded.settings.app_formats[at];
        let (named, mut rest) = formats(rule);
        let mut named: Vec<_> = named
            .into_iter()
            .map(|(name, on)| (name.to_string(), on))
            .collect();
        match named.iter_mut().find(|(name, _)| name == part) {
            Some(format) => format.1 = on,
            None => rest = on,
        }
        let of = |wanted: bool| {
            let chosen = named.iter().filter(move |(_, on)| *on == wanted);
            chosen.map(|(name, _)| name.clone()).collect()
        };
        (rule.keep, rule.skip) = match rest {
            true => (Vec::new(), of(false)),
            false => (of(true), Vec::new()),
        };
    }

    fn add(&mut self, list: &str) -> i32 {
        let settings = &mut self.loaded.settings;
        match list {
            "skip-patterns" => settings.skip_patterns.push(PatternRule::default()),
            "app-formats" => settings.app_formats.push(AppFormats::default()),
            "file-rules" => settings.file_rules.push(FileRule::default()),
            "clean-replace" => settings.clean_replace.push(CleanReplace::default()),
            _ => self.texts_mut(list).push(String::new()),
        }
        let id = self.next_id();
        self.ids.get_mut(list).unwrap().push(id);
        id
    }

    fn take(&mut self, list: &str, key: &str) -> i32 {
        let ready = READY.iter().find(|r| r.list == list && r.key == key);
        let ready = ready.expect("one that is listed");
        let id = self.add(list);
        self.edit(id, 0, ready.pattern);
        if list == "clean-replace" {
            let rules = &mut self.loaded.settings.clean_replace;
            // Not through `edit`, which trims it.
            let rule = rules.last_mut().unwrap();
            rule.pattern = ready.pattern.into();
            rule.replace = ready.replace.into();
        }
        if list == "file-rules" {
            let group = say(&self.lang, &format!("ready-made.{key}-group"));
            self.edit(id, 2, &group);
        }
        id
    }

    fn remove(&mut self, id: i32) {
        let Some((list, at)) = self.find(id) else {
            return;
        };
        let settings = &mut self.loaded.settings;
        match list {
            "skip-patterns" => drop(settings.skip_patterns.remove(at)),
            "app-formats" => drop(settings.app_formats.remove(at)),
            "file-rules" => drop(settings.file_rules.remove(at)),
            "clean-replace" => drop(settings.clean_replace.remove(at)),
            _ => drop(self.texts_mut(list).remove(at)),
        }
        self.ids.get_mut(list).unwrap().remove(at);
    }

    /// Nothing was ever written into it.
    fn is_blank(&self, id: i32) -> bool {
        let settings = &self.loaded.settings;
        match self.find(id) {
            Some(("skip-patterns", at)) => settings.skip_patterns[at] == PatternRule::default(),
            Some(("app-formats", at)) => settings.app_formats[at] == AppFormats::default(),
            Some(("file-rules", at)) => settings.file_rules[at] == FileRule::default(),
            Some(("clean-replace", at)) => settings.clean_replace[at] == CleanReplace::default(),
            Some((list, at)) => self.texts(list)[at].is_empty(),
            None => false,
        }
    }

    /// The verdict with the rules by name. `RuleTest::verdict` only says "a rule".
    fn verdict(&self, tested: &Tested, found: &hoardling::rules_view::RuleTest) -> SharedString {
        let lang = &self.lang;
        let name = |list: &str, at: Option<usize>| match at {
            Some(at) => self.name(list, at).0,
            None => describe(lang, list).label,
        };
        let named = |lists: &[&str]| {
            let steps = found.steps.iter().filter(|s| lists.contains(&s.list));
            let names: Vec<_> = steps.map(|s| name(s.list, s.at).to_string()).collect();
            names.join(", ")
        };
        match &found.outcome {
            Outcome::LeftOut { .. } if !found.steps.is_empty() => {
                let step = &found.steps[0];
                let rule = name(step.list, step.at);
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

    /// The recording runs this off the window's thread, since patterns can take a while.
    fn show_test(&self, rules: &Rules) {
        let lang = &self.lang;
        let nothing = ModelRc::new(VecModel::<RuleStep>::default());
        rules.set_steps(nothing);
        rules.set_notes(ModelRc::new(VecModel::<SharedString>::default()));
        rules.set_result("".into());
        rules.set_tested("".into());
        let Some(tested) = &self.clip else {
            rules.set_verdict(say(lang, "test.nothing"));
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
            let (name, place, rule) = match step.at {
                Some(at) => (
                    self.name(step.list, at).0,
                    describe(lang, step.list).label,
                    self.ids[step.list][at],
                ),
                None => (describe(lang, step.list).label, "".into(), 0),
            };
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
            cleaned: Some(text),
            ..
        } = &found.outcome
        {
            rules.set_result(excerpt(text, 0..0).0.into());
            rules.set_result_rtl(is_rtl(text));
        }
        let notes = found.notes.iter().map(SharedString::from);
        rules.set_notes(ModelRc::new(notes.collect::<VecModel<_>>()));
    }

    /// Everything that a change of the rules can change on the screen.
    fn refresh(&mut self, rules: &Rules) {
        self.compiled = compile(&self.loaded, &self.lang);
        let kinds = (0..=TEST).map(|at| self.kind(at)).collect();
        bring(&self.kinds, kinds, |a, b| a.id == b.id);
        for (list, rows, ready) in &self.lists {
            bring(rows, self.rows(list), |a, b| a.id == b.id);
            bring(ready, self.ready(list), |a, b| a.id == b.id);
        }
        if self.switches.row_count() > 0 {
            bring(&self.switches, self.switch_rows(), |a, b| a.id == b.id);
        }
        if let Some((list, at)) = self.find(self.open) {
            let same = |a: &RuleField, b: &RuleField| a.help.label == b.help.label;
            bring(&self.fields, self.field_rows(list, at), same);
            bring(&self.parts, self.part_rows(list, at), |a, b| a.id == b.id);
        }
        let paused = match self.compiled.paused() {
            true => self.lang.say("rules.paused", &[]),
            false => String::new(),
        };
        rules.set_paused(paused.into());
    }

    fn show_kind(&mut self, rules: &Rules, id: &str) {
        let of_kind = KINDS.iter().find(|(kind, _)| *kind == id);
        let shown = of_kind.map_or(&[][..], |(_, lists)| *lists);
        self.lists = shown
            .iter()
            .map(|list| (*list, Rc::default(), Rc::default()))
            .collect();
        let switches = match id {
            "clean" => self.switch_rows(),
            _ => Vec::new(),
        };
        self.switches = Rc::new(VecModel::from(switches));
        rules.set_switches(self.switches.clone().into());
        self.refresh(rules);
        let lists = self.lists.iter().map(|(list, rows, ready)| RuleList {
            id: (*list).into(),
            help: describe(&self.lang, list),
            add: say(&self.lang, &format!("add.{list}")),
            rules: rows.clone().into(),
            ready: ready.clone().into(),
        });
        rules.set_lists(ModelRc::new(lists.collect::<VecModel<_>>()));
        if id == "test" {
            self.show_test(rules);
        }
    }

    fn show_rule(&mut self, rules: &Rules, id: i32) {
        self.open = id;
        // New ones, because the fields of another rule may have the same names.
        self.fields = Rc::default();
        self.parts = Rc::default();
        if let Some((list, at)) = self.find(id) {
            self.fields.extend(self.field_rows(list, at));
            self.parts.extend(self.part_rows(list, at));
        }
        rules.set_fields(self.fields.clone().into());
        rules.set_parts(self.parts.clone().into());
    }
}

/// The formats a rule names and the five common ones, each with whether it is saved, and whether
/// all others are.
fn formats(rule: &AppFormats) -> (Vec<(&str, bool)>, bool) {
    let has = |list: &[String], name: &str| list.iter().any(|n| n.eq_ignore_ascii_case(name));
    let mut names: Vec<&str> = FORMATS.iter().map(|(short, _)| *short).collect();
    for name in rule.keep.iter().chain(&rule.skip) {
        if !names.iter().any(|other| other.eq_ignore_ascii_case(name)) {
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
        rules.set_refusal(say(lang, "gone"));
        rules.set_result_label(say(lang, "test.result"));
        rules.set_notes_label(say(lang, "test.notes"));
        rules.set_remove(Help {
            label: say(lang, "remove"),
            ..Default::default()
        });
        rules.set_kinds(desk.kinds.clone().into());
    }
    desk.borrow_mut().refresh(&rules);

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
        desk.refresh(&rules);
    });
    on!(on_added, |desk, rules, list| {
        let id = desk.add(&list);
        desk.refresh(&rules);
        id
    });
    on!(on_took, |desk, rules, list, ready| {
        let id = desk.take(&list, &ready);
        desk.refresh(&rules);
        id
    });
    on!(on_opened, |desk, rules, id| desk.show_rule(&rules, id));
    on!(on_edited, |desk, rules, id, field, text| {
        let taken = desk.edit(id, field as usize, &text);
        desk.refresh(&rules);
        taken
    });
    on!(on_part_switched, |desk, rules, id, part, on| {
        desk.switch_part(id, &part, on);
        desk.refresh(&rules);
    });
    on!(on_closed, |desk, rules, id| {
        desk.open = 0;
        if desk.is_blank(id) {
            desk.remove(id);
        }
        desk.refresh(&rules);
    });
    on!(on_removed, |desk, rules, id| {
        desk.remove(id);
        desk.refresh(&rules);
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

    fn press(&self, key: impl Into<SharedString>) {
        let text = key.into();
        self.send(WindowEvent::KeyPressed { text: text.clone() });
        self.send(WindowEvent::KeyReleased { text });
    }

    fn times(&self, count: usize, key: Key) {
        for _ in 0..count {
            self.press(key);
        }
    }

    fn write(&self, text: &str) {
        for letter in text.chars() {
            self.press(letter);
        }
    }

    fn click(&self, element: &ElementHandle) {
        let (at, size) = (element.absolute_position(), element.size());
        let position = LogicalPosition::new(at.x + 30.0, at.y + size.height / 2.0);
        let button = PointerEventButton::Left;
        self.send(WindowEvent::PointerMoved { position });
        self.send(WindowEvent::PointerPressed { position, button });
        self.send(WindowEvent::PointerReleased { position, button });
    }

    /// Goes to a kind with the keys and on to its first control.
    fn enter(&self, kind: &str) {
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
        let rows = desk.lists.iter().flat_map(|(_, rows, _)| rows.iter());
        rows.map(|row| row.name.to_string()).collect()
    }

    fn drawn(&self) -> usize {
        ElementHandle::find_by_element_type_name(&self.frame, "Face").count()
    }

    fn resize(&self, width: f32, height: f32) {
        let size = LogicalSize::new(width, height);
        self.send(WindowEvent::Resized { size });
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
        ["Card numbers", "One-time codes", r"\bACME-\d{5}\b"]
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
    fixture.press(Key::Delete);
    assert!(fixture.settings().skip_patterns.is_empty());
    assert_eq!(fixture.desk.borrow().ready("skip-patterns").len(), 6);
}

#[test]
fn ready_made_rules_find_what_they_promise() {
    let mut desk = Desk::new(Settings::default(), Lang::new("en", &[]));
    for ready in &READY {
        desk.take(ready.list, ready.key);
    }
    let compiled = compile(&desk.loaded, &desk.lang);
    assert_eq!(compiled.problems, []);

    let lang = Lang::new("en", &[]);
    let steps = |text: &str| -> Vec<String> {
        let found = compiled.test(typed(text), &from("notepad.exe"), &lang);
        let steps = found.steps.iter();
        steps
            .map(|step| desk.name(step.list, step.at.unwrap()).0.to_string())
            .collect()
    };
    for ready in &READY {
        let name = lang.say(&format!("rules-screen.ready-made.{}", ready.key), &[]);
        assert_eq!(steps(ready.sample), [name], "{}", ready.key);
    }
    assert_eq!(steps("378282246310005"), ["Card numbers"]);
    assert_eq!(steps("5500-0000-0000-0004"), ["Card numbers"]);
    assert_eq!(
        steps("GB29 NWBK 6016 1331 9268 19"),
        ["Bank account numbers"]
    );
    for ordinary in [
        "Could we move Thursday's call to 3 pm? The room is booked until half past two.",
        "Order 492817 arrives on 2026-12-28",
        "2026-12-25 14:02:11.482915",
        "+49 30 901820, +1 (555) 010-9999",
        "1735135331482",
        "git show 3f2a9c1d4b5e6f708192a3b4c5d6e7f8091a2b3c",
        "SELECT customer_id, count(*) FROM orders GROUP BY 1",
        "It costs $ 40, pinned to the board: see below",
        "\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{5de}\u{5d9}\u{5e8}\u{5d4}",
    ] {
        assert_eq!(steps(ordinary), [""; 0], "{ordinary}");
    }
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
            assert_eq!(fixture.desk.borrow().length(list), 1, "{list}");
            fixture.press(Key::Escape);
            assert_eq!(fixture.desk.borrow().length(list), 0, "{list}");
            fixture.press(Key::Tab);
        }
        fixture.click(&fixture.part(AccessibleRole::ListItem, "Text, 0 rules"));
    }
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
    fixture.press(Key::End);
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
    rest.invoke_accessible_default_action();
    turns();
    assert_eq!(rule(&fixture).keep, ["text", "html", "image", "files"]);
    assert!(rule(&fixture).skip.is_empty());
    for label in ["HTML", "Images", "Files"] {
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
    fixture.press(Key::End);
    fixture.write("x");

    // Another window or the settings file puts one before it.
    {
        let mut desk = fixture.desk.borrow_mut();
        desk.loaded
            .settings
            .skip_patterns
            .insert(0, pattern("salary"));
        let id = desk.next_id();
        desk.ids.get_mut("skip-patterns").unwrap().insert(0, id);
        desk.refresh(&fixture.rules());
    }
    turns();
    // What was typed is still there, and goes to the rule it was typed for.
    let field = fixture.part(AccessibleRole::TextInput, "Pattern");
    assert_eq!(field.accessible_value().unwrap(), r"\bACME-\d{5}\bx");
    fixture.write("y");
    fixture.press(Key::Return);
    let patterns = fixture.settings().skip_patterns;
    assert_eq!(patterns[3].pattern, r"\bACME-\d{5}\bxy");
    assert_eq!(patterns[0].pattern, "salary");

    // A rule that is gone takes nothing, and nothing else is changed.
    fixture.press(Key::Return);
    fixture.write("z");
    let (id, others) = {
        let desk = fixture.desk.borrow();
        let ids = &desk.ids["skip-patterns"];
        (ids[3], desk.loaded.settings.skip_patterns[..3].to_vec())
    };
    fixture.desk.borrow_mut().remove(id);
    fixture.press(Key::Tab);
    assert_eq!(fixture.settings().skip_patterns, others);
    // The app opens the screen again when the rule that somebody writes in is gone.
    fixture.desk.borrow_mut().refresh(&fixture.rules());
    fixture.frame.invoke_open();
    turns();
    assert_eq!(fixture.rules().get_kind(), 1);
    fixture.press(Key::DownArrow);
    assert_eq!(fixture.rules().get_kind(), 2);
}

#[test]
fn what_was_typed_is_handed_over_before_the_page_changes() {
    let fixture = Fixture::new(lived_in());
    fixture.enter("apps");
    fixture.press(Key::Return);
    fixture.press(Key::End);
    fixture.write("2");
    fixture.click(&fixture.part(AccessibleRole::ListItem, "Text, 3 rules"));
    assert_eq!(fixture.settings().skip_apps[0], "KeePassXC.exe2");
    assert_eq!(fixture.rules().get_kind(), 1);

    // The same with a click on another rule.
    fixture.enter("text");
    fixture.times(2, Key::DownArrow);
    fixture.press(Key::Return);
    fixture.press(Key::End);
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
    fixture.click(&fixture.part(AccessibleRole::ListItem, "One-time codes"));
    fixture.click(&fixture.part(AccessibleRole::Button, "Remove"));
    let left = fixture.listed();
    assert_eq!(left, ["Card numbers", r"\bACME-\d{5}\b", "Private keys"]);
    fixture.click(&fixture.part(AccessibleRole::Button, "Add a pattern"));
    assert_eq!(fixture.settings().skip_patterns.len(), 4);
}

#[test]
fn a_held_key_adds_and_removes_one_rule() {
    let fixture = Fixture::new(lived_in());
    fixture.enter("text");
    for key in [Key::Delete, Key::Return] {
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
    assert_eq!(fixture.listed(), ["One-time codes", r"\bACME-\d{5}\b"]);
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
    let last = fixture.part(AccessibleRole::Button, "Bank account numbers");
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
    fixture.desk.borrow_mut().loaded.settings.skip_patterns[1].app = Some("signal.exe".into());
    let rules = fixture.rules();
    fixture.desk.borrow_mut().refresh(&rules);
    turns();
    let rule = fixture.part(
        AccessibleRole::ListItem,
        "One-time codes, only in signal.exe",
    );
    assert_eq!(rule.accessible_item_selected(), Some(true));
    fixture.press(Key::Delete);
    assert_eq!(fixture.listed(), ["Card numbers", r"\bACME-\d{5}\b"]);

    // On the last line of a list that gets shorter they go to what is the last line then.
    fixture.press(Key::End);
    let ids = fixture.desk.borrow().ids["skip-patterns"].clone();
    for id in ids {
        fixture.desk.borrow_mut().remove(id);
    }
    fixture.desk.borrow_mut().refresh(&fixture.rules());
    turns();
    fixture.press(Key::Return);
    assert_eq!(fixture.listed(), ["Bank account numbers"]);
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
    let desk = fixture.desk.borrow();
    for note in ["rules.note-no-title", "rules.note-app-only"] {
        assert!(fixture.says(&desk.lang.say(note, &[])), "{note}");
    }
    assert!(fixture.says("the text that is saved") && fixture.says("not checked"));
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
    let sample = fixture.part(AccessibleRole::Button, "Bank account numbers");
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
    let fixture = Fixture::new(settings);
    fixture.resize(480.0, 260.0);
    for kind in 0..=TEST {
        fixture.press(Key::Home);
        fixture.times(kind, Key::DownArrow);
        for element in ElementQuery::from_root(&fixture.frame).find_all() {
            let end = element.absolute_position().x + element.size().width;
            assert!(end <= 481.0, "{kind}: {:?} ends at {end}", element.id());
        }
    }
    // The left side scrolls to the line the keys are on.
    let last = fixture.part(AccessibleRole::ListItem, "Test the rules");
    let end = last.absolute_position().y + last.size().height;
    assert!(end <= 260.0 - 33.0 - 8.0 + 0.5, "{end}");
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

/// Whether the row of pixels at `middle` ends with an ellipsis, which has nothing but its dots at
/// the foot of the letters.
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
    let bottom = inked.iter().map(|(_, _, low)| *low).max().unwrap();
    let mut end = inked.iter().filter(|(x, ..)| x + 6 > last);
    end.all(|(_, top, _)| top + 3 > bottom)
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
    let keys = match spot {
        RuleSpot::Rule => vec![
            ("Enter", word("change", "\u{e4}ndern")),
            ("Delete", word("remove", "entfernen")),
            back,
        ],
        RuleSpot::Add | RuleSpot::Ready => {
            vec![("Enter", word("add", "hinzuf\u{fc}gen")), back]
        }
        RuleSpot::Inside => vec![
            ("Enter", word("next", "weiter")),
            ("Esc", word("done", "fertig")),
        ],
        RuleSpot::Kind => vec![("Enter", word("open", "\u{f6}ffnen")), back],
        RuleSpot::Switch => vec![("Enter", word("on or off", "ein oder aus")), back],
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
