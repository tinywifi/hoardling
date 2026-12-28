//! The same recorder, for keys sent to another app.

use super::{Help, KeyList, KeyRow, Lang, View, help, keys_name};
use crate::instance::elevated;
use crate::settings::AppKeystrokes;
use hoardling_core::AppList;
use hoardling_sys::keystroke::Keystroke;
use std::rc::Rc;

pub(super) fn title(lang: &Lang) -> &str {
    lang.label(help::entry("app-keystrokes").unwrap())
}

pub(super) fn rows(view: &View) -> Vec<KeyRow> {
    let lang = view.lang();
    let say = |key: &str| lang.say(key, &[]).into();
    let entries = view.settings().app_keystrokes;
    let mut rows = vec![KeyRow {
        id: "add".into(),
        help: Help {
            label: say("settings.add-app"),
            description: say("keys.key.add-app-text"),
            ..Default::default()
        },
        ..Default::default()
    }];
    if entries.is_empty() {
        rows[0].note = say("keys.app.empty");
    }
    for (at, entry) in entries.iter().enumerate() {
        let app = &entry.app;
        rows.push(KeyRow {
            id: format!("app/{at}/{app}").into(),
            help: Help {
                label: app.into(),
                description: say("keys.key.rename-text"),
                ..Default::default()
            },
            ..Default::default()
        });
        for (action, keys) in [("copy", &entry.copy), ("paste", &entry.paste)] {
            let id = format!("{action}/{at}/{app}");
            let broken = keys.iter().any(|k| Keystroke::parse(k).is_err());
            let shown: Vec<_> = keys.iter().map(|k| keys_name(&id, k, &lang)).collect();
            rows.push(KeyRow {
                area: app.into(),
                id: id.into(),
                help: Help {
                    label: say(&format!("keys.app.{action}")),
                    description: say(&format!("keys.app.{action}-text")),
                    ..Default::default()
                },
                key: shown.join(" → ").into(),
                broken,
                note: if broken {
                    say("keys.app.unsupported")
                } else {
                    Default::default()
                },
                ..Default::default()
            });
        }
    }
    rows
}

// The name, too, must still be there if the list has changed under the pointer.
fn row<'a>(entries: &[AppKeystrokes], id: &'a str) -> Option<(&'a str, usize)> {
    let (action, rest) = id.split_once('/')?;
    let (index, name) = rest.split_once('/')?;
    let index: usize = index.parse().ok()?;
    (entries.get(index)?.app == name).then_some((action, index))
}

pub(super) fn name(view: &Rc<View>, list: &KeyList<'_>, id: &str, text: &str) -> bool {
    if elevated() {
        return false;
    }
    let mut settings = view.settings();
    let entries = &mut settings.app_keystrokes;
    let index = if id == "add" {
        entries.len()
    } else if let Some(("app", index)) = row(entries, id) {
        index
    } else {
        return false;
    };
    let app = text.trim().to_string();
    let lang = view.lang();
    let (_, problems) = AppList::new(std::slice::from_ref(&app));
    let plain = |name: &str| name.trim().trim_matches('"').trim().to_lowercase();
    let wanted = plain(&app);
    let problem = if app.is_empty() {
        Some(lang.say("rules.names-no-app", &[]))
    } else if let Some((_, reason)) = problems.first() {
        Some(crate::rules_view::sentence(reason, &lang))
    } else if entries
        .iter()
        .enumerate()
        .any(|(i, e)| i != index && plain(&e.app) == wanted)
    {
        Some(lang.say("keys.app.duplicate", &[]))
    } else {
        None
    };
    if let Some(problem) = problem {
        list.set_message(problem.into());
        return false;
    }
    if id == "add" {
        entries.push(AppKeystrokes {
            app,
            ..Default::default()
        });
    } else {
        entries[index].app = app;
    }
    list.set_editing("".into());
    view.change_settings(settings);
    // The first key of the app, just below its name.
    list.set_current((index * 3 + 2) as i32);
    true
}

pub(super) fn change(view: &Rc<View>, id: &str, chord: Option<String>) {
    if elevated() {
        return;
    }
    let mut settings = view.settings();
    let entries = &mut settings.app_keystrokes;
    let Some((action, index)) = row(entries, id) else {
        return;
    };
    match action {
        "app" if chord.is_none() => {
            entries.remove(index);
        }
        "copy" => entries[index].copy = chord.into_iter().collect(),
        "paste" => entries[index].paste = chord.into_iter().collect(),
        _ => return,
    }
    view.change_settings(settings);
}
