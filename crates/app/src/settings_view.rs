//! The settings screen without its window: what it lists, and what a change does.

use crate::help::{self, Area, Control, Cost};
use crate::settings::{Every, Settings};
use hoardling_core::transform::Transform;
use toml_edit::{Array, InlineTable, Value};

// No Debug on what holds values: rules can hold window titles and addresses.

/// What the app is doing, as far as it holds a setting back.
#[derive(Debug, Clone, Copy, Default)]
pub struct State {
    /// Hoardling runs as administrator.
    pub elevated: bool,
    pub macos: bool,
}

#[derive(Clone, PartialEq)]
pub struct Section {
    pub area: Area,
    pub items: Vec<Item>,
}

#[derive(Clone, PartialEq)]
pub struct Item {
    pub id: &'static str,
    pub label: &'static str,
    pub text: &'static str,
    pub cost: Option<&'static str>,
    pub widget: Widget,
    /// Why the setting has no effect, or cannot be changed, right now.
    pub held: Option<&'static str>,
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
        names: &'static [&'static str],
        chosen: usize,
    },
    Text(String),
    List(Vec<String>),
    /// A table with a fixed set of names.
    Parts(Vec<(String, Part)>),
    Key(String),
    /// The id of the screen that changes this setting.
    Screen(&'static str),
}

#[derive(Clone, PartialEq)]
pub enum Part {
    Text(String),
    /// 0 means no limit.
    Number(u32),
    Choice {
        names: &'static [&'static str],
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
pub fn sections(settings: &Settings, state: State) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    for entry in help::ALL.iter().filter(|e| e.control != Control::None) {
        let found = Item {
            id: entry.id,
            label: entry.label,
            text: entry.text,
            cost: match entry.cost {
                Cost::None => None,
                Cost::NotMeasured => Some("not measured yet"),
                Cost::Measured(text) => Some(text),
            },
            widget: widget(settings, entry),
            held: held(settings, state, entry.id),
        };
        match sections.iter_mut().find(|s| s.area == entry.area) {
            Some(section) => section.items.push(found),
            None => sections.push(Section {
                area: entry.area,
                items: vec![found],
            }),
        }
    }
    sections
}

fn screen(id: &str) -> Option<&'static str> {
    match id {
        "skip-patterns" | "app-formats" | "file-rules" | "clean-replace" | "text-chain" => {
            Some("rules")
        }
        "keys" | "command-hotkeys" | "app-keystrokes" => Some("keys"),
        "programs" => Some("scripts"),
        // What goes to a machine is kept with that machine, not in the settings.
        "peer-send" | "peer-receive" | "sync-every-copy" => Some("machines"),
        _ => None,
    }
}

fn widget(settings: &Settings, entry: &help::Entry) -> Widget {
    if let Some(screen) = screen(entry.id) {
        return Widget::Screen(screen);
    }
    let value = settings.get(entry.id);
    let text = || {
        let text = value.as_ref().and_then(Value::as_str);
        text.unwrap_or_default().to_string()
    };
    let number = || value.as_ref().and_then(as_number).unwrap_or(0);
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
            names,
            chosen: position(names, &text()),
        },
        Control::Key => Widget::Key(text()),
        Control::List => match &value {
            Some(Value::InlineTable(table)) => Widget::Parts(parts(table)),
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

fn parts(table: &InlineTable) -> Vec<(String, Part)> {
    let part = |(name, value): (&str, &Value)| {
        let part = match value.as_str() {
            // The only part with a fixed set of values.
            Some(text) if name == "every" => Part::Choice {
                names: Every::NAMES,
                chosen: position(Every::NAMES, text),
            },
            Some(text) => Part::Text(text.to_string()),
            None => Part::Number(as_number(value).unwrap_or(0)),
        };
        (name.to_string(), part)
    };
    table.iter().map(part).collect()
}

fn as_number(value: &Value) -> Option<u32> {
    value.as_integer().and_then(|n| u32::try_from(n).ok())
}

fn position(names: &[&str], name: &str) -> usize {
    names.iter().position(|n| *n == name).unwrap_or(0)
}

fn held(settings: &Settings, state: State, id: &str) -> Option<&'static str> {
    match id {
        "private-copies" => Some("This is always on."),
        "win-v" | "elevated-mode" if state.macos => Some("Windows only."),
        "command-line" if state.elevated => Some(
            "Hoardling is running as administrator, so it takes only show, hide and quit from the command line.",
        ),
        "outside-programs" | "programs" | "outside-editor" if state.elevated => {
            Some("Hoardling is running as administrator, so it does not start other programs.")
        }
        "outside-programs" if !settings.scripts => Some("Does nothing while \"Scripts\" is off."),
        "programs" if !settings.outside_programs => {
            Some("Does nothing while \"Let scripts start programs\" is off.")
        }
        _ => None,
    }
}

/// The entry whose description and cost stand on the right.
pub fn item<'a>(sections: &'a [Section], id: &str) -> Option<&'a Item> {
    let mut items = sections.iter().flat_map(|s| &s.items);
    items.find(|i| i.id == id)
}

/// The entries that hold every typed word in their label, description or area.
pub fn search(sections: &[Section], typed: &str) -> Vec<Section> {
    let words: Vec<String> = typed.split_whitespace().map(fold).collect();
    let found = sections.iter().filter_map(|section| {
        let mut section = section.clone();
        let area = section.area.label();
        section.items.retain(|item| {
            let about = fold(&format!("{} {} {area}", item.label, item.text));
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
        .any(|c| c.is_alphabetic() && plain(&c.to_string()).is_empty());
    if lost {
        text.to_lowercase()
    } else {
        plain(text).to_lowercase()
    }
}

/// The settings with one value changed, or a sentence that says why not.
pub fn change(settings: &Settings, id: &str, new: New) -> Result<Settings, String> {
    let unknown = || format!("there is no setting called {id}");
    let entry = help::entry(id)
        .filter(|e| e.control != Control::None)
        .ok_or_else(unknown)?;
    let label = entry.label;
    if screen(id).is_some() {
        return Err(format!("{label} is changed on its own screen."));
    }
    let value = match new {
        New::Part(name, new) => {
            let Some(Value::InlineTable(mut table)) = settings.get(id) else {
                return Err(format!("{label} has no parts."));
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
        New::List(list) => Some(Value::Array(list.into_iter().collect::<Array>())),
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

    fn all(settings: &Settings) -> Vec<Section> {
        sections(settings, State::default())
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
            let entry = help::entry(found.id).unwrap();
            let fits = matches!(
                (&found.widget, entry.control),
                (Widget::Screen(_), _)
                    | (Widget::Switch(_), Control::Switch)
                    | (Widget::Number { .. }, Control::Number { .. })
                    | (Widget::Choice { .. }, Control::Choice(_))
                    | (Widget::Text(_), Control::Text)
                    | (Widget::List(_) | Widget::Parts(_), Control::List)
                    | (Widget::Key(_), Control::Key)
            );
            assert!(fits, "{}", found.id);
        }
        for section in &list {
            for found in &section.items {
                assert_eq!(help::entry(found.id).unwrap().area, section.area);
            }
        }
        let areas: Vec<_> = list.iter().map(|s| s.area.label()).collect();
        let mut unique = areas.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(areas.len(), unique.len());
    }

    #[test]
    fn what_has_its_own_screen_names_it() {
        let list = all(&Settings::default());
        for (id, screen) in [
            ("skip-patterns", "rules"),
            ("app-formats", "rules"),
            ("file-rules", "rules"),
            ("clean-replace", "rules"),
            ("text-chain", "rules"),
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
            let refused = change(&Settings::default(), id, New::Switch(true)).unwrap_err();
            assert!(refused.contains(found.label), "{refused}");
        }
    }

    #[test]
    fn focus_shows_the_description() {
        let list = all(&Settings::default());
        let shown = item(&list, "paste-delay").unwrap();
        let entry = help::entry("paste-delay").unwrap();
        assert_eq!((shown.label, shown.text), (entry.label, entry.text));
        assert!(item(&list, "paste").is_none(), "a command has no control");
    }

    #[test]
    fn cost_without_a_number_says_so() {
        let list = all(&Settings::default());
        for found in items(&list) {
            let want = match help::entry(found.id).unwrap().cost {
                Cost::None => None,
                Cost::NotMeasured => Some("not measured yet"),
                Cost::Measured(text) => Some(text),
            };
            assert_eq!(found.cost, want, "{}", found.id);
        }
        assert_eq!(item(&list, "ocr").unwrap().cost, Some("not measured yet"));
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
            Widget::Choice { names, chosen } => text(names[(chosen + 1) % names.len()]),
            Widget::Text(old) => text(&format!("{old}x")),
            Widget::List(old) => {
                let mut list = old.clone();
                list.push("x".to_string());
                New::List(list)
            }
            Widget::Parts(parts) => {
                let (name, part) = parts.last()?;
                let new = match part {
                    Part::Text(old) => text(&format!("{old}x")),
                    Part::Number(old) => New::Number(i64::from(old + 1)),
                    Part::Choice { names, chosen } => text(names[(chosen + 1) % names.len()]),
                };
                New::Part(name.clone(), Box::new(new))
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
            if found.id == "private-copies" {
                continue;
            }
            let Some(new) = another(&found.widget) else {
                continue;
            };
            let mut file = Settings::load(dir.path());
            file.settings = change(&file.settings, found.id, new).unwrap();
            let want = item(&all(&file.settings), found.id).unwrap().widget.clone();
            assert!(want != found.widget, "{} did not change", found.id);
            file.save(dir.path()).unwrap();
            let back = all(&Settings::load(dir.path()).settings);
            assert!(
                item(&back, found.id).unwrap().widget == want,
                "{}",
                found.id
            );
            changed += 1;
        }
        assert!(changed > 40, "{changed}");
    }

    #[test]
    fn each_part_of_a_table_can_be_changed() {
        let list = all(&Settings::default());
        for id in ["outside-editor", "kind-limits", "scheduled-backup"] {
            let Widget::Parts(parts) = &item(&list, id).unwrap().widget else {
                panic!("{id}");
            };
            for (at, (name, _)) in parts.iter().enumerate() {
                let one = Widget::Parts(parts[..=at].to_vec());
                let new = another(&one).unwrap();
                let settings = change(&Settings::default(), id, new).unwrap();
                let after = all(&settings);
                let Widget::Parts(now) = &item(&after, id).unwrap().widget else {
                    panic!("{id}");
                };
                assert!(now[at] != parts[at], "{id}.{name}");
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
                "Back up regularly: keep must be a whole number from 1 to 100.",
            ),
            (
                "hotkey",
                text("Space"),
                "Hotkey for the window: Space is needed in other apps; hold Ctrl, Alt, Cmd or Win with it, or use an F key.",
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
            assert_eq!(change(&settings, id, new).unwrap_err(), want, "{id}");
        }
    }

    #[test]
    fn search_looks_at_label_description_and_area() {
        let list = all(&Settings::default());
        let ids = |typed: &str| -> Vec<&'static str> {
            let found = search(&list, typed);
            assert!(found.iter().all(|s| !s.items.is_empty()), "{typed}");
            items(&found).map(|i| i.id).collect()
        };
        assert_eq!(ids("").len(), items(&list).count());
        assert_eq!(ids("  ROW   height "), ["row-height"]);
        assert_eq!(ids("caret pointer"), ["open-at"]);
        assert!(ids("privacy").contains(&"hide-text"));
        assert_eq!(ids("dárk"), ids("dark"));
        assert!(ids("dark").contains(&"theme"));
        for nothing in ["qqqq", "жжж", "שלום", "row qqqq"] {
            assert!(ids(nothing).is_empty(), "{nothing}");
        }
    }

    #[test]
    fn a_held_back_setting_says_why() {
        let held =
            |settings: &Settings, state, id| item(&sections(settings, state), id).unwrap().held;
        let plain = Settings::default();
        let on = Settings {
            scripts: true,
            outside_programs: true,
            ..Settings::default()
        };
        let normal = State::default();
        let admin = State {
            elevated: true,
            ..normal
        };
        let mac = State {
            macos: true,
            ..normal
        };
        assert_eq!(
            held(&plain, normal, "private-copies"),
            Some("This is always on.")
        );
        for id in [
            "command-line",
            "outside-programs",
            "programs",
            "outside-editor",
        ] {
            assert_eq!(held(&on, normal, id), None, "{id}");
            assert!(
                held(&on, admin, id).unwrap().contains("administrator"),
                "{id}"
            );
        }
        assert!(
            held(&plain, normal, "outside-programs")
                .unwrap()
                .contains("\"Scripts\"")
        );
        assert!(
            held(&plain, normal, "programs")
                .unwrap()
                .contains("\"Let scripts start programs\"")
        );
        for id in ["win-v", "elevated-mode"] {
            assert_eq!(held(&plain, normal, id), None);
            assert_eq!(held(&plain, mac, id), Some("Windows only."));
        }
        assert_eq!(held(&plain, admin, "ocr"), None);
    }
}
