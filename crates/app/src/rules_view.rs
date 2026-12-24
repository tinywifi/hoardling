//! Between the settings, the capture rules and the screens that show them.

use std::ops::Range;

use hoardling_core::clean::{Action, Cleaner, Rule};
use hoardling_core::{
    App, AppFormats, Capture, FileRule, Format, PatternSpec, Problem, Reason, RuleEffect, RuleList,
    RulePart, RuleSpec, Rules, Seen, Source, Verdict, Wanted,
};

use crate::settings::Settings;

const PLAIN: &str = "text/plain";

/// A rule of the settings that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleProblem {
    /// The id of the setting.
    pub list: &'static str,
    /// The position in the list, or `None` for the setting as a whole.
    pub at: Option<usize>,
    pub sentence: String,
    /// Recording has to pause until it is corrected or removed.
    pub pauses: bool,
}

pub struct Compiled {
    pub rules: Rules,
    pub problems: Vec<RuleProblem>,
    spec: RuleSpec,
    cleaner: Cleaner,
    clean_rules: Vec<Rule>,
    /// The setting and row of each of `clean_rules`.
    clean_places: Vec<(&'static str, Option<usize>)>,
}

/// What happens to a copy.
#[derive(Clone, PartialEq, Eq)]
pub enum Outcome {
    /// A rule that keeps things out cannot be used.
    Paused,
    LeftOut {
        rule: String,
    },
    /// A pattern could not check the copy.
    Stopped {
        rule: String,
    },
    /// No format is left to save.
    Empty,
    Save {
        /// Only the formats that are kept, with the text as it was copied.
        capture: Capture,
        /// Only the start of the text was checked.
        partly: bool,
        group: Option<Vec<String>>,
        cleaned: Option<String>,
        /// The setting and row of a clean-up rule that was stopped.
        clean_stopped: Option<(&'static str, Option<usize>)>,
    },
}

/// One rule that does something to the tested copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub list: &'static str,
    pub at: Option<usize>,
    pub sentence: String,
    /// Bytes of `RuleTest::text` to mark.
    pub matched: Option<Range<usize>>,
}

pub struct RuleTest {
    pub outcome: Outcome,
    pub verdict: &'static str,
    /// The plain text that was tested.
    pub text: Option<String>,
    /// In the order in which the rules run.
    pub steps: Vec<Step>,
    /// What could not be tried.
    pub notes: Vec<&'static str>,
}

/// A text typed for the rule test.
pub fn typed(text: &str) -> Capture {
    Capture {
        formats: vec![Format {
            name: PLAIN.into(),
            data: text.as_bytes().to_vec(),
        }],
        source_app: None,
        at: 0,
    }
}

/// Called at start and after every change of the settings.
pub fn compile(settings: &Settings) -> Compiled {
    // Every row is kept, also empty ones, so that positions are those of the settings.
    let spec = RuleSpec {
        skip_apps: settings.skip_apps.clone(),
        only_apps: settings.only_apps.clone(),
        skip_windows: settings.skip_windows.clone(),
        skip_pages: settings.skip_pages.clone(),
        skip_patterns: settings
            .skip_patterns
            .iter()
            .map(|r| PatternSpec {
                pattern: r.pattern.clone(),
                app: r.app.clone(),
            })
            .collect(),
        app_formats: settings
            .app_formats
            .iter()
            .map(|r| AppFormats {
                app: r.app.clone(),
                only: r.keep.clone(),
                without: r.skip.clone(),
            })
            .collect(),
        file_rules: settings
            .file_rules
            .iter()
            .map(|r| FileRule {
                app: r.app.clone(),
                pattern: r.pattern.clone(),
                group: r.group.clone(),
            })
            .collect(),
    };
    let (rules, found) = Rules::compile(&spec);
    let mut problems: Vec<RuleProblem> = found.iter().map(problem).collect();

    let first_of_clean = problems.len();
    let mut clean_rules = Vec::new();
    let mut clean_places = Vec::new();
    let switches = [
        (settings.clean_links, "clean-links", Action::StripTrackers),
        (
            settings.clean_empty_lines,
            "clean-empty-lines",
            Action::DropEmptyLines,
        ),
        (
            settings.clean_line_ends,
            "clean-line-ends",
            Action::TrimLineEnds,
        ),
    ];
    for (on, list, action) in switches {
        if on {
            clean_rules.push(Rule { action, app: None });
            clean_places.push((list, None));
        }
    }
    for (at, row) in settings.clean_replace.iter().enumerate() {
        let has_app = row.app.as_ref().is_some_and(|a| !a.trim().is_empty());
        // The cleaner passes over a row without a pattern without a word.
        if row.pattern.is_empty() && (has_app || !row.replace.is_empty()) {
            problems.push(clean_problem(
                "clean-replace",
                Some(at),
                &Reason::Unfinished,
            ));
        }
        clean_rules.push(Rule {
            action: Action::Replace {
                pattern: row.pattern.clone(),
                with: row.replace.clone(),
            },
            app: row.app.clone(),
        });
        clean_places.push(("clean-replace", Some(at)));
    }
    let (cleaner, unusable) = Cleaner::compile(&clean_rules);
    problems.extend(unusable.iter().map(|(index, reason)| {
        let (list, at) = clean_places[*index];
        clean_problem(list, at, reason)
    }));
    problems[first_of_clean..].sort_by_key(|p| p.at);

    Compiled {
        rules,
        problems,
        spec,
        cleaner,
        clean_rules,
        clean_places,
    }
}

fn list_id(list: RuleList) -> &'static str {
    match list {
        RuleList::SkipApps => "skip-apps",
        RuleList::OnlyApps => "only-apps",
        RuleList::SkipWindows => "skip-windows",
        RuleList::SkipPages => "skip-pages",
        RuleList::SkipPatterns => "skip-patterns",
        RuleList::AppFormats => "app-formats",
        RuleList::FileRules => "file-rules",
    }
}

fn problem(p: &Problem) -> RuleProblem {
    let whole_list = p.list == RuleList::OnlyApps && p.at.is_none();
    RuleProblem {
        list: list_id(p.list),
        at: p.at,
        sentence: if whole_list {
            "No entry of this list can be used, so nothing is saved. Correct one or empty the list."
                .into()
        } else {
            sentence(&p.reason)
        },
        pauses: p.is_privacy(),
    }
}

fn clean_problem(list: &'static str, at: Option<usize>, reason: &Reason) -> RuleProblem {
    RuleProblem {
        list,
        at,
        sentence: sentence(reason),
        pauses: false,
    }
}

fn sentence(reason: &Reason) -> String {
    let text = match reason {
        // The regex library's words for it come without the pattern.
        Reason::BadPattern(why) => {
            return format!("This pattern cannot be read ({why}). Correct it.");
        }
        Reason::NamesNoApp => "This names no app. Type the name of a program.",
        Reason::FitsNothing => "No text can fit this pattern, so it never matches. Change it.",
        Reason::FitsEverything => {
            "Every text fits this pattern, so nothing would be saved. Make it narrower."
        }
        Reason::NotAFullPath => "Give the whole path, or only the name of the program.",
        Reason::ShortPath => {
            "Short names such as PROGRA~1 never match. Give the long name of the folder."
        }
        Reason::HasArguments => "This never matches. Name only the program, with nothing after it.",
        Reason::NoPathsOnMac => {
            "macOS tells no paths, so this never matches. Give the name or identifier of the app."
        }
        Reason::NotAWebAddress => {
            "Only http and https addresses are known, so this never matches. Change or remove it."
        }
        Reason::UnknownFormat => {
            "There is no format with this name. Use text, html, rtf, image or files."
        }
        Reason::Unfinished => "A part of this rule is missing. Fill it in or remove the rule.",
    };
    text.into()
}

/// Drops the formats that the recording would not have read.
fn read(mut capture: Capture, wanted: &Wanted) -> Capture {
    let offered: Vec<&str> = capture.formats.iter().map(|f| &f.name[..]).collect();
    let read: Vec<String> = wanted.reads(&offered).into_iter().map(Into::into).collect();
    capture.formats.retain(|f| read.contains(&f.name));
    capture
}

fn plain(capture: &Capture) -> Option<&[u8]> {
    let format = capture.formats.iter().find(|f| f.name == PLAIN);
    format.map(|f| &f.data[..])
}

/// The app that clean-up rules go by.
fn app_of(source: &Source) -> App {
    if source.program.is_none() && source.path.is_none() {
        return source.front.clone();
    }
    App {
        program: source.program.clone(),
        path: source.path.clone(),
    }
}

impl Compiled {
    /// Decides what happens to a copy. The recording and the rule test both call this.
    /// The recording reads only what `Rules::before_reading` wants, then calls this.
    pub fn judge(&self, capture: Capture, source: &Source) -> Outcome {
        if self.problems.iter().any(|p| p.pauses) {
            return Outcome::Paused;
        }
        let wanted = self.rules.before_reading(source);
        if let Wanted::Nothing { rule } = wanted {
            return Outcome::LeftOut { rule };
        }
        let mut capture = read(capture, &wanted);
        let partly = match self.rules.allows(&capture, source) {
            Verdict::Yes => false,
            Verdict::Partly => true,
            Verdict::No { rule } => return Outcome::LeftOut { rule },
            Verdict::Stopped { rule } => return Outcome::Stopped { rule },
        };
        let group = self.rules.group_for(&capture, source);
        // Text that is not UTF-8 stays as it is, because cleaning would damage it.
        let text = plain(&capture)
            .filter(|_| wanted.keeps(PLAIN))
            .and_then(|data| std::str::from_utf8(data).ok());
        let (cleaned, clean_stopped) = match text.map(|t| self.cleaner.clean(t, &app_of(source))) {
            Some(Ok(cleaned)) => (cleaned, None),
            Some(Err(stopped)) => (None, Some(self.clean_places[stopped.rule])),
            None => (None, None),
        };
        capture.formats.retain(|f| wanted.keeps(&f.name));
        if capture.formats.is_empty() {
            return Outcome::Empty;
        }
        Outcome::Save {
            capture,
            partly,
            group,
            cleaned,
            clean_stopped,
        }
    }

    /// Each pattern gets the whole time limit again here, so call this off the
    /// window's thread.
    pub fn test(&self, capture: Capture, source: &Source) -> RuleTest {
        let text = plain(&capture).map(|data| String::from_utf8_lossy(data).into_owned());
        let outcome = self.judge(capture.clone(), source);
        let wanted = self.rules.before_reading(source);
        let goes_on = matches!(outcome, Outcome::Save { .. } | Outcome::Empty);
        // A copy that is left out before reading is explained by all of it.
        let capture = match wanted {
            Wanted::Nothing { .. } => capture,
            _ => read(capture, &wanted),
        };
        let mut steps = self.rule_steps(&capture, source, goes_on);
        if let Outcome::Save { .. } = outcome {
            steps.extend(self.clean_steps(&capture, &wanted, &app_of(source)));
        }
        RuleTest {
            verdict: verdict(&outcome),
            notes: self.notes(source),
            outcome,
            text,
            steps,
        }
    }

    // Each row is compiled alone, so that a match is known by its place.
    fn rule_steps(&self, capture: &Capture, source: &Source, goes_on: bool) -> Vec<Step> {
        let spec = &self.spec;
        let mut rows = Vec::new();
        macro_rules! each {
            ($($field:ident: $list:literal),+) => {$(
                for (at, row) in spec.$field.iter().enumerate() {
                    let one = RuleSpec { $field: vec![row.clone()], ..Default::default() };
                    rows.push(($list, Some(at), one));
                }
            )+};
        }
        each!(skip_apps: "skip-apps");
        if !spec.only_apps.is_empty() {
            let one = RuleSpec {
                only_apps: spec.only_apps.clone(),
                ..Default::default()
            };
            rows.push(("only-apps", None, one));
        }
        each!(skip_windows: "skip-windows", skip_pages: "skip-pages");
        each!(skip_patterns: "skip-patterns", app_formats: "app-formats", file_rules: "file-rules");

        let mut steps = Vec::new();
        let (mut chosen, mut filed) = (false, false);
        for (list, at, one) in rows {
            let (rules, _) = Rules::compile(&one);
            for found in rules.explain(capture, source) {
                let unused = match found.effect {
                    RuleEffect::LeaveOut => false,
                    RuleEffect::ChooseFormats => !goes_on || std::mem::replace(&mut chosen, true),
                    RuleEffect::File => !goes_on || filed,
                };
                if unused {
                    continue;
                }
                let files = !matches!(found.part, RulePart::Stopped | RulePart::Unreadable);
                filed |= found.effect == RuleEffect::File && files;
                let mut sentence = match found.effect {
                    RuleEffect::LeaveOut => left_out_because(&found.part).to_string(),
                    RuleEffect::ChooseFormats => {
                        "This rule chooses which formats are kept.".to_string()
                    }
                    RuleEffect::File if files => {
                        let group = one.file_rules[0].group.iter().map(|g| g.trim());
                        let group: Vec<&str> = group.filter(|g| !g.is_empty()).collect();
                        let group = group.join(" / ");
                        format!("This rule puts the copy into the group {group}.")
                    }
                    RuleEffect::File => "This rule could not check the text, so it files nothing. \
                         Make its pattern simpler."
                        .to_string(),
                };
                if found.guessed {
                    sentence.push_str(" The app or title was guessed.");
                }
                let matched = match found.part {
                    RulePart::Text(range) => range,
                    _ => None,
                };
                steps.push(Step {
                    list,
                    at,
                    sentence,
                    matched,
                });
            }
        }
        steps
    }

    // What one rule changes is the difference between cleaning with it and without it.
    fn clean_steps(&self, capture: &Capture, wanted: &Wanted, app: &App) -> Vec<Step> {
        let mut steps = Vec::new();
        let text = plain(capture)
            .filter(|_| wanted.keeps(PLAIN))
            .and_then(|data| std::str::from_utf8(data).ok());
        let Some(text) = text else {
            return steps;
        };
        let mut before = text.to_string();
        for (index, &(list, at)) in self.clean_places.iter().enumerate() {
            let (cleaner, _) = Cleaner::compile(&self.clean_rules[..=index]);
            let (sentence, stop) = match cleaner.clean(text, app) {
                Ok(after) => {
                    let after = after.unwrap_or_else(|| text.to_string());
                    if after == before {
                        continue;
                    }
                    before = after;
                    ("This clean-up rule changes the text.", false)
                }
                Err(_) => (
                    "This clean-up rule takes too long or makes the text too long, \
                     so the text is not cleaned. Make it simpler.",
                    true,
                ),
            };
            steps.push(Step {
                list,
                at,
                sentence: sentence.into(),
                matched: None,
            });
            if stop {
                break;
            }
        }
        steps
    }

    fn notes(&self, source: &Source) -> Vec<&'static str> {
        let mut notes = Vec::new();
        let off = self.rules.not_working(source);
        if off.contains(&RuleList::SkipWindows) {
            notes.push("Window rules do nothing until you allow Hoardling to read window titles.");
        } else if self.rules.needs_title() && source.window_title == Seen::Missing {
            notes.push("The window title is not known, so window rules were not tried.");
        }
        if off.contains(&RuleList::SkipPages) {
            notes.push("Web page rules do nothing until you allow Hoardling to read addresses.");
        } else if self.rules.needs_address() && source.page_address == Seen::Missing {
            notes.push("The web address is not known, so web page rules were not tried.");
        }
        notes
    }
}

fn left_out_because(part: &RulePart) -> &'static str {
    match part {
        RulePart::Program | RulePart::Path => "The app is in this list, so the copy is left out.",
        RulePart::Front => "The app in front is in this list, so the copy is left out.",
        RulePart::OtherApp => "The app is not in this list, so the copy is left out.",
        RulePart::Title => "The window title matches, so the copy is left out.",
        RulePart::Address => "The web address matches, so the copy is left out.",
        RulePart::Text(Some(_)) => "The text matches, so the copy is left out.",
        RulePart::Text(None) => {
            "The text matches, so the copy is left out. The place cannot be shown."
        }
        RulePart::Unreadable => {
            "This could not be found out about the copy, so the rule counts and leaves it out."
        }
        RulePart::Stopped => {
            "This pattern takes too long, so the copy is left out. Make it simpler."
        }
    }
}

fn verdict(outcome: &Outcome) -> &'static str {
    match outcome {
        Outcome::Paused => {
            "Recording is paused, because a rule cannot be used. Correct or remove that rule."
        }
        Outcome::LeftOut { .. } => "This copy would not be saved, because a rule leaves it out.",
        Outcome::Stopped { .. } => {
            "This copy would not be saved, because a pattern could not check it. Simplify it."
        }
        Outcome::Empty => {
            "This copy would not be saved, because no format is left. Change the formats kept."
        }
        Outcome::Save { partly: true, .. } => {
            "This copy would be saved. Only its first 256 KiB were checked, so look at the rest."
        }
        Outcome::Save { .. } => "This copy would be saved.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings;

    fn from(program: &str) -> Source {
        Source {
            program: Some(program.into()),
            ..Default::default()
        }
    }

    fn pattern(pattern: &str) -> settings::PatternRule {
        settings::PatternRule {
            pattern: pattern.into(),
            app: None,
        }
    }

    #[test]
    fn rule_test_marks_the_match() {
        let compiled = compile(&Settings {
            skip_patterns: vec![pattern("x{3}"), pattern(r"pin \d+")],
            ..Default::default()
        });
        let found = compiled.test(typed("Grüße, pin 4711"), &from("notes.exe"));
        assert!(matches!(found.outcome, Outcome::LeftOut { .. }));
        let [step] = &found.steps[..] else {
            panic!("{:?}", found.steps)
        };
        assert_eq!((step.list, step.at), ("skip-patterns", Some(1)));
        let range = step.matched.clone().unwrap();
        assert_eq!(&found.text.unwrap()[range], "pin 4711");
    }

    #[test]
    fn rule_that_can_never_match_is_pointed_out() {
        let compiled = compile(&Settings {
            skip_apps: vec!["keepass".into(), "secretapp.exe --hidden".into()],
            skip_pages: vec!["ftp://secretsite".into()],
            skip_patterns: vec![pattern("secretword(")],
            app_formats: vec![settings::AppFormats {
                app: "word".into(),
                keep: vec!["secretformat".into()],
                skip: vec![],
            }],
            clean_replace: vec![
                settings::CleanReplace {
                    pattern: "secretname(".into(),
                    ..Default::default()
                },
                settings::CleanReplace {
                    replace: "secretother".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        let places: Vec<_> = compiled
            .problems
            .iter()
            .map(|p| (p.list, p.at, p.pauses))
            .collect();
        assert_eq!(
            places,
            [
                ("skip-apps", Some(1), true),
                ("skip-pages", Some(0), true),
                ("skip-patterns", Some(0), true),
                ("app-formats", Some(0), false),
                ("clean-replace", Some(0), false),
                ("clean-replace", Some(1), false),
            ]
        );
        for problem in &compiled.problems {
            assert!(!problem.sentence.contains("secret"), "{}", problem.sentence);
        }
        // The others still work, but nothing is recorded until this is mended.
        let kept = compiled.rules.before_reading(&from("keepass.exe"));
        assert!(matches!(kept, Wanted::Nothing { .. }));
        let outcome = compiled.judge(typed("x"), &from("notes.exe"));
        assert!(outcome == Outcome::Paused);
    }

    #[test]
    fn every_clean_rule_starts_off() {
        let compiled = compile(&Settings::default());
        assert!(compiled.clean_rules.is_empty() && compiled.problems.is_empty());
        let messy = "https://a.example/?utm_source=x  \n\n";
        match compiled.judge(typed(messy), &from("notes.exe")) {
            Outcome::Save { cleaned, group, .. } => assert_eq!((cleaned, group), (None, None)),
            _ => panic!("not saved"),
        }
    }

    #[test]
    fn rule_test_and_recording_cannot_disagree() {
        let compiled = compile(&Settings {
            skip_patterns: vec![pattern("hunter2")],
            app_formats: vec![settings::AppFormats {
                app: "word".into(),
                keep: vec![],
                skip: vec!["rtf".into()],
            }],
            file_rules: vec![
                settings::FileRule {
                    app: Some("excel".into()),
                    pattern: None,
                    group: vec!["Sheets".into()],
                },
                settings::FileRule {
                    app: None,
                    pattern: Some("invoice".into()),
                    group: vec!["Work".into(), "Bills".into()],
                },
            ],
            clean_line_ends: true,
            clean_replace: vec![settings::CleanReplace {
                pattern: "invoice".into(),
                replace: "bill".into(),
                app: None,
            }],
            ..Default::default()
        });
        let mut copy = typed("invoice 7  \n");
        copy.formats.push(Format {
            name: "text/rtf".into(),
            data: b"{\\rtf1 invoice 7}".to_vec(),
        });
        let word = from("word.exe");

        // As the recording does it: it reads only what is wanted.
        let wanted = compiled.rules.before_reading(&word);
        let read = wanted.reads(&[PLAIN, "text/rtf"]);
        let mut as_recorded = copy.clone();
        as_recorded.formats.retain(|f| read.contains(&&f.name[..]));
        let recorded = compiled.judge(as_recorded, &word);

        let found = compiled.test(copy, &word);
        assert!(found.outcome == recorded);
        let Outcome::Save {
            capture,
            group,
            cleaned,
            ..
        } = recorded
        else {
            panic!("not saved")
        };
        assert_eq!(capture.formats.len(), 1);
        assert_eq!(group.unwrap(), ["Work", "Bills"]);
        assert_eq!(cleaned.unwrap(), "bill 7\n");
        let places: Vec<_> = found.steps.iter().map(|s| (s.list, s.at)).collect();
        assert_eq!(
            places,
            [
                ("app-formats", Some(0)),
                ("file-rules", Some(1)),
                ("clean-line-ends", None),
                ("clean-replace", Some(0)),
            ]
        );
    }
}
