//! The words of the interface. English for commands and settings stays in `help.rs`, every
//! other English sentence is in `lang/en.toml`, and a translation is one file beside it.

use std::collections::HashMap;

use toml_edit::{DocumentMut, TableLike};

use crate::help::{Area, Entry};

const ENGLISH: &str = include_str!("../lang/en.toml");

/// Every translation. Only the one in use is read into memory.
const LANGUAGES: &[(&str, &str)] = &[("de", include_str!("../lang/de.toml"))];

type Table = HashMap<String, String>;

pub struct Lang {
    code: &'static str,
    english: Table,
    chosen: Table,
}

impl Lang {
    /// `setting` is the `language` setting, `system` the user's languages, the best one first.
    /// To change the language, make a new value and draw again.
    pub fn new(setting: &str, system: &[String]) -> Lang {
        let found = if setting == "system" {
            system.iter().find_map(|wanted| find(wanted))
        } else {
            find(setting)
        };
        let code = found.unwrap_or("en");
        // The tests keep the shipped files valid.
        let chosen = LANGUAGES
            .iter()
            .find(|(other, _)| *other == code)
            .and_then(|(_, file)| parse(file).ok());
        Lang {
            code,
            english: parse(ENGLISH).unwrap_or_default(),
            chosen: chosen.unwrap_or_default(),
        }
    }

    /// The codes `new` accepts, English first.
    pub fn codes() -> impl Iterator<Item = &'static str> {
        std::iter::once("en").chain(LANGUAGES.iter().map(|(code, _)| *code))
    }

    pub fn code(&self) -> &'static str {
        self.code
    }

    pub fn label<'a>(&'a self, entry: &Entry) -> &'a str {
        // The labels of the command line are what one types.
        if entry.area == Area::CommandLine {
            return entry.label;
        }
        self.translated(&format!("help.{}.label", entry.id))
            .unwrap_or(entry.label)
    }

    pub fn text<'a>(&'a self, entry: &Entry) -> &'a str {
        self.translated(&format!("help.{}.text", entry.id))
            .unwrap_or(entry.text)
    }

    pub fn area(&self, area: Area) -> &str {
        self.translated(&area_key(area)).unwrap_or(area.label())
    }

    /// The sentence `key` of `en.toml` with each `{name}` replaced by its value. A key that
    /// nothing has comes back as itself, so that the mistake shows.
    pub fn say(&self, key: &str, values: &[(&str, &str)]) -> String {
        let key_in_file = format!("say.{key}");
        let template = self
            .translated(&key_in_file)
            .or_else(|| self.english.get(&key_in_file).map(String::as_str));
        fill(template.unwrap_or(key), values)
    }

    /// Like `say`, in the plural form that goes with `count`, which also fills `{count}`.
    pub fn count(&self, key: &str, count: u64, values: &[(&str, &str)]) -> String {
        let key_for = |code: &str| {
            let form = plural(code).map_or("other", |(_, form)| form(count));
            format!("say.{key}.{form}")
        };
        let template = self
            .translated(&key_for(self.code))
            .or_else(|| self.english.get(&key_for("en")).map(String::as_str));
        let number = count.to_string();
        let mut values = values.to_vec();
        values.push(("count", &number));
        fill(template.unwrap_or(key), &values)
    }

    fn translated(&self, key: &str) -> Option<&str> {
        let text = self.chosen.get(key)?;
        (!text.is_empty()).then_some(text)
    }
}

/// The shipped code for `wanted`, which may name a region, as in `de-AT` or `de_AT`.
fn find(wanted: &str) -> Option<&'static str> {
    let language = wanted.split(['-', '_']).next()?;
    let same = |other: &str| Lang::codes().find(|code| code.eq_ignore_ascii_case(other));
    same(wanted).or_else(|| same(language))
}

/// Replaces in one pass, so that a name with braces in it is not filled in again.
fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut filled = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        filled.push_str(&rest[..open]);
        rest = &rest[open + 1..];
        let found = values.iter().find_map(|(name, value)| {
            let after = rest.strip_prefix(name)?.strip_prefix('}')?;
            Some((value, after))
        });
        match found {
            Some((value, after)) => {
                filled.push_str(value);
                rest = after;
            }
            None => filled.push('{'),
        }
    }
    filled + rest
}

fn parse(file: &str) -> Result<Table, toml_edit::TomlError> {
    let mut table = Table::new();
    flatten("", file.parse::<DocumentMut>()?.as_table(), &mut table);
    Ok(table)
}

/// Turns `[help.paste] text = "..."` into the key `help.paste.text`. A value that is not text
/// counts as empty, which the tests report as missing.
fn flatten(prefix: &str, from: &dyn TableLike, into: &mut Table) {
    for (name, item) in from.iter() {
        let key = format!("{prefix}{name}");
        match item.as_table_like() {
            Some(table) => flatten(&format!("{key}."), table, into),
            None => {
                into.insert(key, item.as_str().unwrap_or_default().to_string());
            }
        }
    }
}

fn area_key(area: Area) -> String {
    format!("area.{}", format!("{area:?}").to_lowercase())
}

type Rule = (&'static [&'static str], fn(u64) -> &'static str);

fn plural(code: &str) -> Option<Rule> {
    // The rules for whole numbers from the Unicode CLDR.
    Some(match code {
        "en" | "de" => (&["one", "other"], |n| if n == 1 { "one" } else { "other" }),
        "pl" => (&["one", "few", "many"], |n| match (n, n % 10, n % 100) {
            (1, ..) => "one",
            (_, 2..=4, hundred) if !(12..=14).contains(&hundred) => "few",
            _ => "many",
        }),
        "ar" => (
            &["zero", "one", "two", "few", "many", "other"],
            |n| match (n, n % 100) {
                (0, _) => "zero",
                (1, _) => "one",
                (2, _) => "two",
                (_, 3..=10) => "few",
                (_, 11..=99) => "many",
                _ => "other",
            },
        ),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::help::{self, ALL};

    fn made(code: &'static str, chosen: &str, english: &str) -> Lang {
        Lang {
            code,
            english: parse(english).unwrap(),
            chosen: parse(chosen).unwrap(),
        }
    }

    fn placeholders(text: &str) -> BTreeSet<&str> {
        let after_brace = text.split('{').skip(1);
        after_brace
            .filter_map(|rest| rest.split_once('}'))
            .map(|(name, _)| name)
            .collect()
    }

    /// What a translation should hold: key, English text, and whether it may leave out
    /// `{count}` because the form stands for one fixed number.
    fn wanted(code: &str, english: &Table) -> Vec<(String, String, bool)> {
        let mut wanted = Vec::new();
        for entry in ALL {
            if entry.area != Area::CommandLine {
                let key = format!("help.{}.label", entry.id);
                wanted.push((key, entry.label.to_string(), false));
            }
            let key = format!("help.{}.text", entry.id);
            wanted.push((key, entry.text.to_string(), false));
            let key = area_key(entry.area);
            if !wanted.iter().any(|(other, ..)| *other == key) {
                wanted.push((key, entry.area.label().to_string(), false));
            }
        }
        let (forms, _) = plural(code).expect("plural rule missing in lang.rs");
        for (key, text) in english {
            if let Some(stem) = key.strip_suffix(".other") {
                for form in forms {
                    let exact = ["zero", "one", "two"].contains(form);
                    wanted.push((format!("{stem}.{form}"), text.clone(), exact));
                }
            } else if !key.ends_with(".one") {
                wanted.push((key.clone(), text.clone(), false));
            }
        }
        wanted
    }

    /// Missing lines, ready to paste and translate, and lines that are wrong.
    fn check(code: &str, file: &str, english: &Table) -> (Vec<String>, Vec<String>) {
        let mut given = match parse(file) {
            Ok(table) => table,
            Err(error) => return (Vec::new(), vec![format!("not valid TOML: {error}")]),
        };
        let (mut missing, mut wrong) = (Vec::new(), Vec::new());
        for (key, source, may_drop_count) in wanted(code, english) {
            let Some(text) = given.remove(&key).filter(|text| !text.is_empty()) else {
                missing.push(format!("{key} = {source:?}"));
                continue;
            };
            let (want, have) = (placeholders(&source), placeholders(&text));
            let lost = want
                .difference(&have)
                .any(|name| !(may_drop_count && *name == "count"));
            if lost || !have.is_subset(&want) {
                wrong.push(format!("placeholders differ: {key} (English: {source:?})"));
            }
        }
        wrong.extend(given.keys().map(|key| format!("unknown: {key}")));
        missing.sort();
        wrong.sort();
        (missing, wrong)
    }

    /// Missing texts only fail with `HOARDLING_LANG_COMPLETE=1`, so that a new English text
    /// does not break the build of whoever adds it.
    #[test]
    fn language_files_have_no_problems() {
        let english = parse(ENGLISH).unwrap();
        for key in english.keys() {
            if let Some(stem) = key.strip_suffix(".other") {
                assert!(english.contains_key(&format!("{stem}.one")), "{stem}");
            }
        }
        let complete = std::env::var_os("HOARDLING_LANG_COMPLETE").is_some();
        for (code, file) in LANGUAGES {
            let (missing, wrong) = check(code, file, &english);
            for line in &missing {
                println!("{code} missing: {line}");
            }
            println!("{code}: {} missing", missing.len());
            assert!(wrong.is_empty(), "{code}: {wrong:#?}");
            assert!(!complete || missing.is_empty(), "{code} is incomplete");
        }
    }

    #[test]
    fn check_finds_missing_unknown_and_lost_placeholder() {
        let english = parse("[say]\nhello = \"Hello {name}\"\nbye = \"Bye\"").unwrap();
        let file = "[say]\nhello = \"Hallo {nmae}\"\nextra = \"x\"";
        let (missing, wrong) = check("de", file, &english);
        assert!(missing.contains(&"say.bye = \"Bye\"".to_string()));
        assert!(!missing.iter().any(|line| line.starts_with("say.hello")));
        assert_eq!(wrong.len(), 2, "{wrong:?}");
        assert!(wrong[0].starts_with("placeholders differ: say.hello"));
        assert_eq!(wrong[1], "unknown: say.extra");
    }

    #[test]
    fn missing_key_falls_back_to_english() {
        let lang = made(
            "de",
            "[say]\na = \"A auf Deutsch\"\nb = \"\"\n[say.clips]\nother = \"{count} Clips\"",
            "[say]\na = \"A\"\nb = \"B\"\nc = \"C\"\n[say.clips]\none = \"{count} clip\"\nother = \"{count} clips\"",
        );
        assert_eq!(lang.say("a", &[]), "A auf Deutsch");
        assert_eq!(lang.say("b", &[]), "B");
        assert_eq!(lang.say("c", &[]), "C");
        assert_eq!(lang.say("nowhere", &[]), "nowhere");
        assert_eq!(lang.count("clips", 1, &[]), "1 clip");
        assert_eq!(lang.count("clips", 2, &[]), "2 Clips");
        let paste = help::entry("paste").unwrap();
        assert_eq!(lang.label(paste), paste.label);
        assert_eq!(lang.text(paste), paste.text);
        assert_eq!(lang.area(Area::Clips), "Clips");
    }

    #[test]
    fn language_changes_without_a_restart() {
        let paste = help::entry("paste").unwrap();
        let mut lang = Lang::new("en", &[]);
        assert_eq!(lang.label(paste), "Paste");
        assert_eq!(lang.count("clips", 2, &[]), "2 clips");
        lang = Lang::new("de", &[]);
        assert_eq!(lang.label(paste), "Einfügen");
        assert_eq!(lang.count("clips", 1, &[]), "1 Clip");
        assert_eq!(lang.area(Area::Pasting), "Einfügen");
        lang = Lang::new("en", &[]);
        assert_eq!(lang.label(paste), "Paste");
    }

    #[test]
    fn setting_and_system_pick_the_language() {
        let system = |codes: &[&str]| codes.iter().map(|c| c.to_string()).collect::<Vec<_>>();
        let pick = |setting, codes: &[&str]| Lang::new(setting, &system(codes)).code();
        assert_eq!(pick("system", &["de-AT"]), "de");
        assert_eq!(pick("system", &["fr-FR", "de_DE"]), "de");
        assert_eq!(pick("system", &["en-GB", "de-DE"]), "en");
        assert_eq!(pick("system", &[]), "en");
        assert_eq!(pick("DE", &["en"]), "de");
        assert_eq!(pick("xx", &["de"]), "en");
    }

    #[test]
    fn values_are_filled_in_once() {
        let lang = made("en", "", "[say]\nmoved = \"{name} to {group}, {other}\"");
        let said = lang.say("moved", &[("name", "{group}"), ("group", "work")]);
        assert_eq!(said, "{group} to work, {other}");
    }

    #[test]
    fn plural_forms_follow_the_language() {
        let forms = |code, numbers: &[u64]| {
            let (_, form) = plural(code).unwrap();
            numbers.iter().map(|n| form(*n)).collect::<Vec<_>>()
        };
        assert_eq!(forms("en", &[0, 1, 2]), ["other", "one", "other"]);
        assert_eq!(
            forms("pl", &[1, 2, 5, 12, 21, 22, 112]),
            ["one", "few", "many", "many", "many", "few", "many"]
        );
        assert_eq!(
            forms("ar", &[0, 1, 2, 3, 11, 100, 103]),
            ["zero", "one", "two", "few", "many", "other", "few"]
        );
    }
}
