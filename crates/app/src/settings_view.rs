//! The settings screen without its window: what it lists, and what a change does.

use crate::help::{self, Area, Control, Cost};
use crate::keymap::{Refused, Warning, global_hotkey};
use crate::lang::{self, Lang};
use crate::settings::{self, Settings};
use hoardling_core::transform::Transform;
use toml_edit::{Array, InlineTable, Value};

// No Debug on what holds values: rules can hold window titles and addresses.

/// What the app is doing, as far as it holds a setting back.
#[derive(Debug, Clone, Copy, Default)]
pub struct State {
    /// Hoardling runs as administrator.
    pub elevated: bool,
    /// What `volume::lends_rights()` says. An administrator on a Windows that never asks is always
    /// elevated and lends nothing, so what is only held back for this works there.
    pub lends_rights: bool,
    pub macos: bool,
}

#[derive(Clone, PartialEq)]
pub struct Section {
    pub area: Area,
    /// The heading, in the chosen language.
    pub label: String,
    pub items: Vec<Item>,
}

/// A setting with every word a person reads about it, in the chosen language.
#[derive(Clone, PartialEq)]
pub struct Item {
    pub entry: &'static help::Entry,
    pub label: String,
    pub text: String,
    /// What stands beside the description about cost.
    pub cost: Option<String>,
    pub widget: Widget,
    /// Why the setting has no effect, or cannot be changed, right now.
    pub held: Option<String>,
}

/// One of the values of a choice: `name` goes to `change`, `label` is shown.
#[derive(Clone, PartialEq)]
pub struct Named {
    pub name: &'static str,
    pub label: String,
}

/// One named value of a table.
#[derive(Clone, PartialEq)]
pub struct Field {
    pub name: String,
    pub label: String,
    pub part: Part,
}

#[derive(Clone, PartialEq)]
pub enum Widget {
    Switch(bool),
    Number {
        value: u32,
        min: u32,
        max: u32,
        /// 0 is allowed and means no limit.
        zero_means_none: bool,
    },
    Choice {
        choices: Vec<Named>,
        chosen: usize,
    },
    Text(String),
    List(Vec<String>),
    /// A table with a fixed set of names.
    Parts(Vec<Field>),
    Key(String),
    /// The id of the screen that changes this setting.
    Screen(&'static str),
}

#[derive(Clone, PartialEq)]
pub enum Part {
    Text(String),
    Number {
        value: u32,
        min: u32,
        max: u32,
        zero_means_none: bool,
    },
    Choice {
        choices: Vec<Named>,
        chosen: usize,
    },
}

/// What the person put into a control.
#[derive(Clone)]
pub enum New {
    Switch(bool),
    Number(i64),
    /// Also the name of a choice, and a key.
    Text(String),
    List(Vec<String>),
    Part(String, Box<New>),
}

/// Everything the screen lists, by area in the order of `help::ALL`. Commands have no control.
pub fn sections(settings: &Settings, state: State, lang: &Lang) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    for entry in help::ALL.iter().filter(|e| e.control != Control::None) {
        let found = Item {
            entry,
            label: lang.label(entry).to_string(),
            text: lang.text(entry).to_string(),
            cost: match entry.cost {
                Cost::None => None,
                Cost::NotMeasured => Some(lang.say("note.not-measured", &[])),
                Cost::Measured(text) => Some(text.to_string()),
            },
            widget: widget(settings, entry, lang),
            held: held(settings, state, entry.id).map(|key| lang.say(key, &[])),
        };
        match sections.iter_mut().find(|s| s.area == entry.area) {
            Some(section) => section.items.push(found),
            None => sections.push(Section {
                area: entry.area,
                label: lang.area(entry.area).to_string(),
                items: vec![found],
            }),
        }
    }
    sections
}

fn screen(id: &str) -> Option<&'static str> {
    match id {
        "skip-patterns" | "app-formats" | "file-rules" | "clean-replace" => Some("rules"),
        "text-chain" => Some("chains"),
        // One path of group names, which a list would invite to read as several groups.
        "active-group" => Some("groups"),
        "keys" | "command-hotkeys" | "app-keystrokes" => Some("keys"),
        "programs" => Some("scripts"),
        // What goes to a machine is kept with that machine, not in the settings.
        "peer-send" | "peer-receive" | "sync-every-copy" => Some("machines"),
        _ => None,
    }
}

fn widget(settings: &Settings, entry: &help::Entry, lang: &Lang) -> Widget {
    if let Some(screen) = screen(entry.id) {
        return Widget::Screen(screen);
    }
    let value = settings.get(entry.id);
    let text = || {
        let text = value.as_ref().and_then(Value::as_str);
        text.unwrap_or_default().to_string()
    };
    let number = || value.as_ref().and_then(settings::number).unwrap_or(0);
    // Free text in the file, and a choice on screen.
    if entry.id == "language" {
        return language(&text(), lang);
    }
    match entry.control {
        Control::Switch => Widget::Switch(value.as_ref().and_then(Value::as_bool) == Some(true)),
        Control::Number {
            min,
            max,
            zero_means_none,
        } => Widget::Number {
            value: number(),
            min,
            max,
            zero_means_none,
        },
        Control::Choice(names) => Widget::Choice {
            choices: named(entry.id, names, lang),
            chosen: position(names, &text()),
        },
        Control::Key => Widget::Key(text()),
        Control::List => match &value {
            Some(Value::InlineTable(table)) => Widget::Parts(parts(table, lang)),
            _ => {
                let list = value.as_ref().and_then(Value::as_array);
                let texts = list.into_iter().flatten().filter_map(Value::as_str);
                Widget::List(texts.map(str::to_string).collect())
            }
        },
        // `None` was left out above.
        Control::Text | Control::None => Widget::Text(text()),
    }
}

// A code that no file has shows what is in force. The settings keep it until the person picks.
fn language(written: &str, lang: &Lang) -> Widget {
    let system = Named {
        name: "system",
        label: lang.say("choice.language.system", &[]),
    };
    let shipped = Lang::languages().map(|(name, own)| Named {
        name,
        label: own.to_string(),
    });
    let choices: Vec<Named> = std::iter::once(system).chain(shipped).collect();
    let in_force = match written {
        "system" => written,
        _ => lang::find(written).unwrap_or("en"),
    };
    let chosen = choices.iter().position(|c| c.name == in_force);
    Widget::Choice {
        chosen: chosen.unwrap_or(0),
        choices,
    }
}

/// `of` is the setting, or the part of a table, whose values these are.
fn named(of: &str, names: &'static [&'static str], lang: &Lang) -> Vec<Named> {
    let named = |&name: &&'static str| Named {
        name,
        label: lang.say(&format!("choice.{of}.{name}"), &[]),
    };
    names.iter().map(named).collect()
}

fn parts(table: &InlineTable, lang: &Lang) -> Vec<Field> {
    let part = |(name, value): (&str, &Value)| {
        let part = match (value.as_str(), settings::part_choices(name)) {
            (Some(text), Some(names)) => Part::Choice {
                choices: named(name, names, lang),
                chosen: position(names, text),
            },
            (Some(text), None) => Part::Text(text.to_string()),
            (None, _) => {
                let (min, max, zero_means_none) = part_range(name);
                Part::Number {
                    value: settings::number(value).unwrap_or(0).min(help::NO_LIMIT),
                    min,
                    max,
                    zero_means_none,
                }
            }
        };
        Field {
            name: name.to_string(),
            label: lang.say(&format!("part.{name}"), &[]),
            part,
        }
    };
    table.iter().map(part).collect()
}

/// The bounds of a number in a table, and whether 0 means no limit.
fn part_range(name: &str) -> (u32, u32, bool) {
    // The number of backups has its own range; every other number is an age.
    if name == "keep" {
        (1, settings::MOST_BACKUPS, false)
    } else {
        (1, help::NO_LIMIT, true)
    }
}

/// What a chosen key takes from other apps, to show before it is set.
pub fn hotkey_warning(warning: Warning, lang: &Lang) -> String {
    let key = match warning {
        Warning::Copies => "note.hotkey-copies",
        Warning::AltGr => "note.hotkey-altgr",
        Warning::Shortcut => "note.hotkey-shortcut",
    };
    lang.say(key, &[])
}

// No full stop, like the English of `Refused`.
fn hotkey_refusal(why: &Refused, lang: &Lang) -> String {
    let mut shown = "";
    let key = match why {
        Refused::NotACombination => "note.hotkey-no-combination",
        Refused::NotAHotkeyKey => "note.hotkey-wrong-key",
        Refused::NumberPadEnter => "note.hotkey-number-pad",
        Refused::Needed { shown: name } => {
            shown = name;
            if cfg!(target_os = "macos") {
                "note.hotkey-needed-mac"
            } else {
                "note.hotkey-needed"
            }
        }
    };
    lang.say(key, &[("key", shown)])
}

// Checked here, because `settings.rs` can only say it in English.
fn check_range(control: Control, new: &New, label: &str, lang: &Lang) -> Result<(), String> {
    let (n, (min, max, zero_means_none), backups) = match (control, new) {
        (
            Control::Number {
                min,
                max,
                zero_means_none,
            },
            New::Number(n),
        ) => (*n, (min, max, zero_means_none), false),
        (_, New::Part(name, new)) => match **new {
            New::Number(n) => (n, part_range(name), name == "keep"),
            _ => return Ok(()),
        },
        _ => return Ok(()),
    };
    if (i64::from(min)..=i64::from(max)).contains(&n) || (zero_means_none && n == 0) {
        return Ok(());
    }
    let key = if backups {
        "note.backups-range"
    } else if zero_means_none {
        "note.out-of-range-or-none"
    } else {
        "note.out-of-range"
    };
    let (min, max) = (min.to_string(), max.to_string());
    let values = [("setting", label), ("min", &min), ("max", &max)];
    Err(lang.say(key, &values))
}

fn position(names: &[&str], name: &str) -> usize {
    names.iter().position(|n| *n == name).unwrap_or(0)
}

// Keys of the language table. Each note names other settings by their labels.
fn held(settings: &Settings, state: State, id: &str) -> Option<&'static str> {
    let cleans = settings.clean_links
        || settings.clean_empty_lines
        || settings.clean_line_ends
        || !settings.clean_replace.is_empty();
    match id {
        "private-copies" => Some("note.always-on"),
        "win-v" | "elevated-mode" if state.macos => Some("note.windows-only"),
        "command-line" if state.elevated => Some("note.admin-command-line"),
        "outside-programs" | "programs" | "outside-editor" if state.elevated => {
            Some("note.admin-programs")
        }
        "scheduled-backup" if state.lends_rights => Some("note.admin-backup"),
        "scripts" if state.elevated => Some("note.admin-scripts"),
        "app-keystrokes" if state.elevated => Some("note.admin-keys"),
        "sync" | "peer-send" | "peer-receive" | "sync-every-copy" | "never-send-apps"
            if state.lends_rights =>
        {
            Some("note.admin-sync")
        }
        "outside-programs" | "programs" if !settings.scripts => Some("note.scripts-off"),
        "programs" if !settings.outside_programs => Some("note.programs-off"),
        "peer-send" | "peer-receive" | "sync-every-copy" | "never-send-apps" if !settings.sync => {
            Some("note.sync-off")
        }
        "clean-clipboard" if !cleans => Some("note.nothing-cleans"),
        _ => None,
    }
}

/// The entry whose description and cost stand on the right.
pub fn item<'a>(sections: &'a [Section], id: &str) -> Option<&'a Item> {
    let mut items = sections.iter().flat_map(|s| &s.items);
    items.find(|i| i.entry.id == id)
}

/// The entries that hold every typed word in their id, label, description or area.
pub fn search(sections: &[Section], typed: &str) -> Vec<Section> {
    let words: Vec<String> = typed.split_whitespace().map(fold).collect();
    let found = sections.iter().filter_map(|section| {
        let mut section = section.clone();
        let area = &section.label;
        section.items.retain(|item| {
            let about = fold(&format!(
                "{} {} {} {area}",
                item.entry.id, item.label, item.text
            ));
            words.iter().all(|word| about.contains(word.as_str()))
        });
        (!section.items.is_empty()).then_some(section)
    });
    found.collect()
}

fn fold(text: &str) -> String {
    let plain = |text: &str| Transform::Ascii.apply(text).unwrap_or_default();
    // It drops what has no plain form, and a word in Hebrew must not come out empty.
    let lost = text
        .chars()
        .any(|c| !c.is_ascii() && c.is_alphabetic() && plain(&c.to_string()).is_empty());
    if lost {
        text.to_lowercase()
    } else {
        plain(text).to_lowercase()
    }
}

/// The settings with one value changed, or a sentence that says why not.
pub fn change(settings: &Settings, id: &str, new: New, lang: &Lang) -> Result<Settings, String> {
    let unknown = || format!("there is no setting called {id}");
    let entry = help::entry(id)
        .filter(|e| e.control != Control::None)
        .ok_or_else(unknown)?;
    let label = lang.label(entry);
    let about_setting = |key| lang.say(key, &[("setting", label)]);
    if screen(id).is_some() {
        return Err(about_setting("note.own-screen"));
    }
    check_range(entry.control, &new, label, lang)?;
    if entry.control == Control::Key
        && let New::Text(text) = &new
        && let Err(why) = global_hotkey(text)
    {
        return Err(format!("{label}: {}.", hotkey_refusal(&why, lang)));
    }
    let value = match new {
        New::Part(name, new) => {
            let Some(Value::InlineTable(mut table)) = settings.get(id) else {
                return Err(about_setting("note.no-parts"));
            };
            table.insert(&name, plain_value(*new).ok_or_else(unknown)?);
            Value::InlineTable(table)
        }
        new => plain_value(new).ok_or_else(unknown)?,
    };
    let mut changed = settings.clone();
    changed
        .set(id, value)
        .map_err(|why| sentence(&why, &id.replace('-', "_"), label))?;
    Ok(changed)
}

// No part of a table is a table.
fn plain_value(new: New) -> Option<Value> {
    match new {
        New::Switch(on) => Some(Value::from(on)),
        New::Number(n) => Some(Value::from(n)),
        New::Text(text) => Some(Value::from(text)),
        // A blank row would count as an entry: in "Only these apps" it stops all recording.
        New::List(list) => {
            let filled = list.into_iter().filter(|line| !line.trim().is_empty());
            Some(Value::Array(filled.collect::<Array>()))
        }
        New::Part(..) => None,
    }
}

// The settings file names a value by its key, and the screen by its label.
fn sentence(why: &str, key: &str, label: &str) -> String {
    let said = match why.strip_prefix(key) {
        Some(rest) => match rest.strip_prefix('.') {
            Some(part) => format!("{label}: {part}"),
            None => format!("{label}{rest}"),
        },
        None => why.to_string(),
    };
    format!("{}.", said.trim_end_matches('.'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::CleanReplace;
    use crate::startup;

    // Naming every field: a new one does not compile until it stands here.
    macro_rules! ids {
        ($($field:ident),* $(,)?) => {{
            let Settings { $($field: _),* } = Settings::default();
            [$(stringify!($field).replace('_', "-")),*]
        }};
    }

    fn every_id() -> Vec<String> {
        ids!(
            hotkey,
            hotkey_again,
            open_at,
            open_on,
            stay_open,
            on_top,
            enter_does,
            click_does,
            double_click_does,
            row_height,
            preview_width,
            fixed_width,
            theme,
            theme_file,
            language,
            active_group,
            paste_separator,
            type_delay,
            plain_by_default,
            paste_moves_up,
            paste_delay,
            app_keystrokes,
            text_chain,
            timestamp_format,
            outside_editor,
            skip_apps,
            only_apps,
            skip_windows,
            skip_pages,
            skip_patterns,
            app_formats,
            record_origin,
            file_rules,
            clean_links,
            clean_empty_lines,
            clean_line_ends,
            clean_replace,
            clean_clipboard,
            max_clips,
            max_age_days,
            max_history_mb,
            kind_limits,
            max_clip_mb,
            clear_on_quit,
            kept_first,
            private_copies,
            hide_text,
            clear_clipboard_after,
            encrypted_database,
            keys,
            command_hotkeys,
            hotkeys_off_in,
            win_v,
            scripts,
            outside_programs,
            programs,
            scheduled_backup,
            sync,
            never_send_apps,
            autostart,
            tray_icon,
            ocr,
            notice_on_copy,
            sound_on_copy,
            command_line,
            update_check,
            elevated_mode,
        )
        .to_vec()
    }

    fn english() -> Lang {
        Lang::new("en", &[])
    }

    fn german() -> Lang {
        Lang::new("de", &[])
    }

    fn all(settings: &Settings) -> Vec<Section> {
        sections(settings, State::default(), &english())
    }

    fn changed_to(settings: &Settings, id: &str, new: New) -> Result<Settings, String> {
        change(settings, id, new, &english())
    }

    fn fields<'a>(list: &'a [Section], id: &str) -> &'a [Field] {
        match &item(list, id).unwrap().widget {
            Widget::Parts(fields) => fields,
            _ => panic!("{id} has no parts"),
        }
    }

    fn names(choices: &[Named]) -> Vec<&'static str> {
        choices.iter().map(|c| c.name).collect()
    }

    fn items(sections: &[Section]) -> impl Iterator<Item = &Item> {
        sections.iter().flat_map(|s| &s.items)
    }

    #[test]
    fn every_setting_has_a_control() {
        let list = all(&Settings::default());
        for id in every_id() {
            assert!(item(&list, &id).is_some(), "{id}");
        }
        let entries = help::ALL.iter().filter(|e| e.control != Control::None);
        assert_eq!(items(&list).count(), entries.count());
        for found in items(&list) {
            let entry = found.entry;
            let fits = matches!(
                (&found.widget, entry.control),
                (Widget::Screen(_), _)
                    | (Widget::Switch(_), Control::Switch)
                    | (Widget::Number { .. }, Control::Number { .. })
                    | (Widget::Choice { .. }, Control::Choice(_))
                    | (Widget::Text(_), Control::Text)
                    | (Widget::Choice { .. }, Control::Text)
                    | (Widget::List(_) | Widget::Parts(_), Control::List)
                    | (Widget::Key(_), Control::Key)
            );
            assert!(fits, "{}", entry.id);
        }
        for section in &list {
            for found in &section.items {
                assert_eq!(found.entry.area, section.area);
            }
        }
        let areas: Vec<_> = list.iter().map(|s| s.area.label()).collect();
        let mut unique = areas.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(areas.len(), unique.len());
    }

    #[test]
    fn blank_lines_in_a_list_are_dropped() {
        let typed = ["", " ", "word", "\t"].map(str::to_string).to_vec();
        for id in ["only-apps", "skip-apps"] {
            let after = changed_to(&Settings::default(), id, New::List(typed.clone())).unwrap();
            let shown = item(&all(&after), id).unwrap().widget.clone();
            assert!(shown == Widget::List(vec!["word".to_string()]), "{id}");
        }
        let blank = New::List(vec![String::new(), " ".to_string()]);
        let after = changed_to(&Settings::default(), "only-apps", blank).unwrap();
        assert!(after.only_apps.is_empty());
    }

    #[test]
    fn a_value_out_of_range_in_the_file_shows_what_is_in_force() {
        let dir = tempfile::tempdir().unwrap();
        let file = "row_height = 99\nmax_clips = -5\n\n[scheduled_backup]\nkeep = 0\n";
        std::fs::write(dir.path().join("settings.toml"), file).unwrap();
        let list = all(&Settings::load(dir.path()).settings);
        for (id, want) in [("row-height", 1), ("max-clips", 0)] {
            let shown = &item(&list, id).unwrap().widget;
            assert!(
                matches!(shown, Widget::Number { value, .. } if *value == want),
                "{id}"
            );
        }
        let parts = fields(&list, "scheduled-backup");
        let keep = &parts.iter().find(|f| f.name == "keep").unwrap().part;
        assert!(matches!(
            keep,
            Part::Number {
                value: 100,
                min: 1,
                max: 100,
                zero_means_none: false
            }
        ));
    }

    #[test]
    fn what_has_its_own_screen_names_it() {
        let list = all(&Settings::default());
        for (id, screen) in [
            ("skip-patterns", "rules"),
            ("app-formats", "rules"),
            ("file-rules", "rules"),
            ("clean-replace", "rules"),
            ("text-chain", "chains"),
            ("active-group", "groups"),
            ("keys", "keys"),
            ("command-hotkeys", "keys"),
            ("app-keystrokes", "keys"),
            ("programs", "scripts"),
            ("peer-send", "machines"),
            ("peer-receive", "machines"),
            ("sync-every-copy", "machines"),
        ] {
            let found = item(&list, id).unwrap();
            assert!(found.widget == Widget::Screen(screen), "{id}");
            let refused = changed_to(&Settings::default(), id, New::Switch(true)).unwrap_err();
            assert!(refused.contains(&found.label), "{refused}");
        }
    }

    #[test]
    fn focus_shows_the_description() {
        let list = all(&Settings::default());
        let shown = item(&list, "paste-delay").unwrap();
        let entry = help::entry("paste-delay").unwrap();
        assert!(shown.entry == entry);
        assert!(item(&list, "paste").is_none(), "a command has no control");
    }

    #[test]
    fn cost_without_a_number_says_so() {
        let list = all(&Settings::default());
        let cost = |list: &[Section], id| item(list, id).unwrap().cost.clone();
        assert_eq!(cost(&list, "ocr").as_deref(), Some("not measured yet"));
        assert_eq!(cost(&list, "paste-delay"), None);
        let list = sections(&Settings::default(), State::default(), &german());
        assert_eq!(cost(&list, "ocr").as_deref(), Some("noch nicht gemessen"));
    }

    fn another(widget: &Widget) -> Option<New> {
        let text = |t: &str| New::Text(t.to_string());
        Some(match widget {
            Widget::Switch(on) => New::Switch(!on),
            Widget::Number {
                value, min, max, ..
            } => New::Number(i64::from(if value == min {
                *max.min(&(min + 1))
            } else {
                *min
            })),
            Widget::Choice { choices, chosen } => text(choices[(chosen + 1) % choices.len()].name),
            Widget::Text(old) => text(&format!("{old}x")),
            Widget::List(old) => {
                let mut list = old.clone();
                list.push("x".to_string());
                New::List(list)
            }
            Widget::Parts(parts) => {
                let field = parts.last()?;
                let new = match &field.part {
                    Part::Text(old) => text(&format!("{old}x")),
                    Part::Number { value, .. } => New::Number(i64::from(value + 1)),
                    Part::Choice { choices, chosen } => {
                        text(choices[(chosen + 1) % choices.len()].name)
                    }
                };
                New::Part(field.name.clone(), Box::new(new))
            }
            Widget::Key(_) => text("Ctrl+Alt+H"),
            Widget::Screen(_) => return None,
        })
    }

    #[test]
    fn every_setting_survives_a_change_a_save_and_a_load() {
        let dir = tempfile::tempdir().unwrap();
        let before = all(&Settings::default());
        let mut changed = 0;
        for found in items(&before) {
            if found.entry.id == "private-copies" {
                continue;
            }
            let Some(new) = another(&found.widget) else {
                continue;
            };
            let id = found.entry.id;
            let mut file = Settings::load(dir.path());
            file.settings = changed_to(&file.settings, id, new).unwrap();
            let want = item(&all(&file.settings), id).unwrap().widget.clone();
            assert!(want != found.widget, "{id} did not change");
            file.save(dir.path()).unwrap();
            let back = all(&Settings::load(dir.path()).settings);
            assert!(item(&back, id).unwrap().widget == want, "{id}");
            changed += 1;
        }
        assert!(changed > 40, "{changed}");
    }

    #[test]
    fn each_part_of_a_table_can_be_changed() {
        let list = all(&Settings::default());
        for id in ["outside-editor", "kind-limits", "scheduled-backup"] {
            let parts = fields(&list, id);
            for (at, field) in parts.iter().enumerate() {
                let one = Widget::Parts(parts[..=at].to_vec());
                let new = another(&one).unwrap();
                let settings = changed_to(&Settings::default(), id, new).unwrap();
                let after = all(&settings);
                assert!(fields(&after, id)[at] != *field, "{id}.{}", field.name);
            }
        }
    }

    #[test]
    fn a_wrong_value_is_explained_with_the_label() {
        let settings = Settings::default();
        let text = |t: &str| New::Text(t.to_string());
        let part = |name: &str, new| New::Part(name.to_string(), Box::new(new));
        for (id, new, want) in [
            (
                "row-height",
                New::Number(11),
                "Row height must be a whole number from 1 to 10.",
            ),
            (
                "theme",
                text("purple"),
                "Light or dark must be one of system, light, dark.",
            ),
            (
                "scheduled-backup",
                part("keep", New::Number(101)),
                "Back up regularly: the number of backups to keep must be a whole number from 1 to 100.",
            ),
            (
                "private-copies",
                New::Switch(false),
                "Leave out private copies is always on.",
            ),
            (
                "kind-limits",
                part("imgae", New::Number(1)),
                "Limits by kind: imgae is not known.",
            ),
            (
                "paste",
                New::Switch(true),
                "there is no setting called paste",
            ),
            (
                "skip-apps",
                part("x", New::Number(1)),
                "Apps to leave out has no parts.",
            ),
        ] {
            assert_eq!(changed_to(&settings, id, new).unwrap_err(), want, "{id}");
        }
        let reason = crate::keymap::global_hotkey("Space").unwrap_err();
        assert_eq!(
            changed_to(&settings, "hotkey", text("Space")).unwrap_err(),
            format!("Hotkey for the window: {reason}.")
        );
    }

    #[test]
    fn search_looks_at_label_description_and_area() {
        let list = all(&Settings::default());
        let ids = |typed: &str| -> Vec<&'static str> {
            let found = search(&list, typed);
            assert!(found.iter().all(|s| !s.items.is_empty()), "{typed}");
            items(&found).map(|i| i.entry.id).collect()
        };
        assert_eq!(ids("").len(), items(&list).count());
        assert_eq!(ids("  ROW   height "), ["row-height"]);
        assert_eq!(ids("caret pointer"), ["open-at"]);
        assert!(ids("privacy").contains(&"hide-text"));
        assert_eq!(ids("dárk"), ids("dark"));
        assert!(ids("dark").contains(&"theme"));
        assert!(ids("theme").contains(&"theme"));
        for nothing in ["qqqq", "жжж", "שלום", "row qqqq"] {
            assert!(ids(nothing).is_empty(), "{nothing}");
        }
    }

    fn label(id: &str) -> &'static str {
        help::entry(id).unwrap().label
    }

    #[test]
    fn a_held_back_setting_says_why() {
        let held = |settings: &Settings, state, id| {
            let list = sections(settings, state, &english());
            item(&list, id).unwrap().held.clone()
        };
        let plain = Settings::default();
        let on = Settings {
            scripts: true,
            outside_programs: true,
            ..Settings::default()
        };
        let normal = State::default();
        let never_asks = State {
            elevated: true,
            ..normal
        };
        let admin = State {
            lends_rights: true,
            ..never_asks
        };
        let mac = State {
            macos: true,
            ..normal
        };
        assert_eq!(
            held(&plain, normal, "private-copies").as_deref(),
            Some("This is always on.")
        );
        assert_eq!(held(&on, normal, "command-line"), None);
        assert!(
            held(&on, admin, "command-line")
                .unwrap()
                .contains("administrator")
        );
        for id in ["outside-programs", "programs", "outside-editor"] {
            assert_eq!(held(&on, normal, id), None, "{id}");
            let note = held(&on, admin, id).unwrap();
            assert!(
                note.contains("scripts") && note.contains(label("edit-outside")),
                "{note}"
            );
        }
        for id in ["scheduled-backup", "scripts", "app-keystrokes"] {
            assert_eq!(held(&on, normal, id), None, "{id}");
            assert!(held(&on, admin, id).unwrap().contains("administrator"));
        }
        let sync = Settings {
            sync: true,
            ..Settings::default()
        };
        for id in ["sync", "peer-send", "peer-receive", "never-send-apps"] {
            assert_eq!(held(&sync, normal, id), None, "{id}");
            assert!(held(&sync, admin, id).unwrap().contains("administrator"));
            assert_eq!(held(&sync, never_asks, id), None, "{id}");
        }
        assert_eq!(held(&on, never_asks, "scheduled-backup"), None);
        assert!(held(&on, never_asks, "command-line").is_some());
        let scripts_only = Settings {
            scripts: true,
            ..Settings::default()
        };
        let programs_only = Settings {
            outside_programs: true,
            ..Settings::default()
        };
        for (settings, id, off) in [
            (&plain, "outside-programs", "scripts"),
            (&plain, "programs", "scripts"),
            (&programs_only, "programs", "scripts"),
            (&scripts_only, "programs", "outside-programs"),
            (&plain, "peer-send", "sync"),
            (&plain, "peer-receive", "sync"),
            (&plain, "sync-every-copy", "sync"),
            (&plain, "never-send-apps", "sync"),
        ] {
            let note = held(settings, normal, id).unwrap();
            assert!(note.contains(label(off)), "{id}: {note}");
        }
        let syncing = Settings {
            sync: true,
            ..Settings::default()
        };
        for id in [
            "peer-send",
            "peer-receive",
            "sync-every-copy",
            "never-send-apps",
        ] {
            assert_eq!(held(&syncing, normal, id), None, "{id}");
        }
        let note = held(&plain, normal, "clean-clipboard").unwrap();
        for off in [
            "clean-links",
            "clean-empty-lines",
            "clean-line-ends",
            "clean-replace",
        ] {
            assert!(note.contains(label(off)), "{note}");
        }
        for settings in [
            Settings {
                clean_links: true,
                ..Settings::default()
            },
            Settings {
                clean_empty_lines: true,
                ..Settings::default()
            },
            Settings {
                clean_line_ends: true,
                ..Settings::default()
            },
            Settings {
                clean_replace: vec![CleanReplace::default()],
                ..Settings::default()
            },
        ] {
            assert_eq!(held(&settings, normal, "clean-clipboard"), None);
        }
        for id in ["win-v", "elevated-mode"] {
            assert_eq!(held(&plain, normal, id), None);
            assert_eq!(held(&plain, mac, id).as_deref(), Some("Windows only."));
        }
        assert_eq!(held(&plain, admin, "ocr"), None);
    }

    #[test]
    fn everything_shown_is_in_the_chosen_language() {
        let lang = german();
        let list = sections(&Settings::default(), State::default(), &lang);
        for section in &list {
            assert_eq!(section.label, lang.area(section.area));
        }
        for found in items(&list) {
            assert_eq!(found.label, lang.label(found.entry));
            assert_eq!(found.text, lang.text(found.entry));
        }
        let open_at = &item(&list, "open-at").unwrap().widget;
        let Widget::Choice { choices, .. } = open_at else {
            panic!("no choice");
        };
        assert_eq!(names(choices), ["caret", "pointer", "centre", "last"]);
        assert_eq!(choices[0].label, "Neben der Einfügemarke");
        let backup = fields(&list, "scheduled-backup");
        let labels: Vec<_> = backup.iter().map(|f| f.label.as_str()).collect();
        assert_eq!(labels, ["Wie oft", "Ordner", "Anzahl Sicherungen"]);
        let Part::Choice { choices, .. } = &backup[0].part else {
            panic!("no choice");
        };
        assert_eq!(choices[1].label, "Täglich");
    }

    #[test]
    fn every_choice_part_and_note_has_a_text() {
        let mut keys = Vec::new();
        let mut choices = |id: &str, names: &[&str]| {
            let found = names.iter().map(|name| format!("choice.{id}.{name}"));
            keys.extend(found);
        };
        for entry in help::ALL {
            if let Control::Choice(names) = entry.control {
                choices(entry.id, names);
            }
        }
        choices("language", &["system"]);
        let list = all(&Settings::default());
        for found in items(&list) {
            if let Widget::Parts(parts) = &found.widget {
                for field in parts {
                    keys.push(format!("part.{}", field.name));
                    if let Some(names) = settings::part_choices(&field.name) {
                        keys.extend(names.iter().map(|n| format!("choice.{}.{n}", field.name)));
                    }
                }
            }
        }
        // German words that are the same as the English ones.
        let same = ["part.text"];
        // Every note is written out in full above the tests, so none can be left out here.
        let code = include_str!("settings_view.rs");
        let code = code.split("#[cfg(test)]").next().unwrap();
        let notes = code.split("\"note.").skip(1);
        keys.extend(notes.map(|rest| format!("note.{}", rest.split('"').next().unwrap())));
        assert!(keys.iter().filter(|k| k.starts_with("note.")).count() > 10);
        for key in &keys {
            assert!(english().say(key, &[]) != *key, "no English for say.{key}");
            let translated = german().say(key, &[]) != english().say(key, &[]);
            assert!(
                translated || same.contains(&key.as_str()),
                "no German for say.{key}"
            );
        }
    }

    #[test]
    fn a_note_names_settings_as_the_screen_does() {
        // The status screen says the same as two of the notes.
        let said = |key| english().say(key, &[]);
        assert_eq!(said("note.admin-backup"), startup::NO_SCHEDULED_BACKUP);
        assert_eq!(said("note.admin-scripts"), startup::NO_PASTE_SCRIPTS);
        for lang in [english(), german()] {
            for (key, ids) in [
                ("note.admin-programs", &["edit-outside"][..]),
                ("note.scripts-off", &["scripts"]),
                ("note.programs-off", &["outside-programs"]),
                ("note.sync-off", &["sync"]),
                (
                    "note.nothing-cleans",
                    &[
                        "clean-links",
                        "clean-empty-lines",
                        "clean-line-ends",
                        "clean-replace",
                    ],
                ),
            ] {
                let note = lang.say(key, &[]);
                for id in ids {
                    let label = lang.label(help::entry(id).unwrap());
                    assert!(note.contains(label), "{key}: {note}");
                }
            }
        }
    }

    #[test]
    fn the_language_is_picked_by_its_own_name() {
        for (written, chosen) in [("system", 0), ("en", 1), ("de", 2), ("de-AT", 2), ("xx", 1)] {
            let settings = Settings {
                language: written.to_string(),
                ..Settings::default()
            };
            let list = all(&settings);
            let Widget::Choice {
                choices,
                chosen: at,
            } = &item(&list, "language").unwrap().widget
            else {
                panic!("no choice");
            };
            assert_eq!(*at, chosen, "{written}");
            assert_eq!(names(choices), ["system", "en", "de"]);
            let labels: Vec<_> = choices.iter().map(|c| c.label.as_str()).collect();
            assert_eq!(labels, ["System language", "English", "Deutsch"]);
        }
    }

    #[test]
    fn an_unknown_language_stays_in_the_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("settings.toml"), "language = \"xx\"\n").unwrap();
        let mut file = Settings::load(dir.path());
        all(&file.settings);
        file.settings = changed_to(&file.settings, "stay-open", New::Switch(true)).unwrap();
        file.save(dir.path()).unwrap();
        assert_eq!(Settings::load(dir.path()).settings.language, "xx");
    }

    #[test]
    fn hotkey_sentences_are_said_in_the_chosen_language() {
        let shown = "A".to_string();
        for why in [
            Refused::NotACombination,
            Refused::NotAHotkeyKey,
            Refused::NumberPadEnter,
            Refused::Needed { shown },
        ] {
            assert_eq!(hotkey_refusal(&why, &english()), why.to_string());
            assert!(hotkey_refusal(&why, &german()) != why.to_string());
        }
        for warning in [Warning::Copies, Warning::AltGr, Warning::Shortcut] {
            assert_eq!(hotkey_warning(warning, &english()), warning.sentence());
            assert!(hotkey_warning(warning, &german()) != warning.sentence());
        }
        let space = New::Text("Space".to_string());
        let refused = change(&Settings::default(), "hotkey", space, &german()).unwrap_err();
        assert!(
            refused.starts_with("Tastenkürzel für das Fenster: "),
            "{refused}"
        );
        assert!(
            refused.contains("wird in anderen Apps gebraucht"),
            "{refused}"
        );
    }

    #[test]
    fn search_finds_translated_words_and_ids() {
        let list = sections(&Settings::default(), State::default(), &german());
        let ids = |typed: &str| -> Vec<&'static str> {
            let found = search(&list, typed);
            items(&found).map(|i| i.entry.id).collect()
        };
        assert_eq!(ids("zeilenhöhe"), ["row-height"]);
        assert_eq!(ids("zeilenhohe"), ["row-height"]);
        assert_eq!(ids("row-height"), ["row-height"]);
        assert!(ids("einfügemarke").contains(&"open-at"));
        assert!(ids("datenschutz").contains(&"hide-text"));
        assert!(ids("caret").is_empty());
    }

    #[test]
    fn a_wrong_value_is_explained_with_the_translated_label() {
        let settings = Settings::default();
        let refused = |id, new| change(&settings, id, new, &german()).unwrap_err();
        let part = |name: &str, n| New::Part(name.to_string(), Box::new(New::Number(n)));
        for (id, new, want) in [
            (
                "row-height",
                New::Number(11),
                "Zeilenhöhe: Bitte eine ganze Zahl von 1 bis 10 eingeben.",
            ),
            (
                "max-clips",
                New::Number(-1),
                "Anzahl der Clips: Bitte eine ganze Zahl von 1 bis 2147483647 eingeben, oder 0 für keine Grenze.",
            ),
            (
                "kind-limits",
                part("image", -1),
                "Grenzen nach Art: Bitte eine ganze Zahl von 1 bis 2147483647 eingeben, oder 0 für keine Grenze.",
            ),
            (
                "scheduled-backup",
                part("keep", 101),
                "Regelmäßig sichern: Die Anzahl der Sicherungen muss zwischen 1 und 100 liegen.",
            ),
        ] {
            assert_eq!(refused(id, new), want, "{id}");
        }
        assert!(change(&settings, "max-clips", New::Number(0), &german()).is_ok());
        assert_eq!(
            refused("keys", New::Switch(true)),
            "Tasten im Fenster: Das wird in einer eigenen Ansicht geändert."
        );
        let part = New::Part("x".to_string(), Box::new(New::Number(1)));
        assert_eq!(
            refused("skip-apps", part),
            "Ausgeschlossene Apps hat keine Teile."
        );
    }
}
