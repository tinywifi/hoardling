use crate::help;
use crate::settings::Stored;
use std::collections::{BTreeMap, BTreeSet};
use toml_edit::{InlineTable, Value};

const PREVIEW: &str = if cfg!(target_os = "macos") {
    "Cmd+P"
} else {
    "Ctrl+P"
};
const KEEP: &str = if cfg!(target_os = "macos") {
    "Cmd+K"
} else {
    "Ctrl+K"
};

const DEFAULTS: [(&str, &str); 12] = [
    ("paste", "Enter"),
    ("paste-plain", "Shift+Enter"),
    ("delete", "Delete"),
    ("clear", "Escape"),
    ("up", "Up"),
    ("down", "Down"),
    ("page-up", "PageUp"),
    ("page-down", "PageDown"),
    ("first", "Home"),
    ("last", "End"),
    ("preview", PREVIEW),
    ("keep", KEEP),
];

/// The keys of the window, by command id. What follows a colon in an id says which one, as in
/// `buffer-copy:2`.
#[derive(Debug, Clone, PartialEq)]
pub struct Keymap {
    // A command that lost its default key stays here with an empty chord.
    bindings: BTreeMap<String, String>,
}

impl Default for Keymap {
    fn default() -> Self {
        let bindings = DEFAULTS.map(|(id, chord)| (id.to_string(), chord.to_string()));
        Keymap {
            bindings: bindings.into(),
        }
    }
}

impl Keymap {
    pub fn command(&self, chord: &str) -> Option<&str> {
        self.commands_on(&normalize(chord)?).first().copied()
    }

    /// Empty when the command has no key.
    pub fn chord(&self, id: &str) -> &str {
        self.bindings.get(id).map_or("", String::as_str)
    }

    /// Any id is taken, also one that only a newer version knows. `None` takes the key away.
    pub fn bind(&mut self, id: &str, chord: Option<&str>) -> Result<(), String> {
        let chord = match chord {
            Some(text) => {
                normalize(text).ok_or_else(|| format!("{text} is not a valid key chord"))?
            }
            None => String::new(),
        };
        if chord.is_empty() && rank(id) == DEFAULTS.len() {
            self.bindings.remove(id);
        } else {
            self.bindings.insert(id.to_string(), chord);
        }
        Ok(())
    }

    /// Keys with more than one command. The first command named is the one that runs.
    pub fn conflicts(&self) -> Vec<(String, Vec<String>)> {
        let chords: BTreeSet<&String> = self.bindings.values().filter(|c| !c.is_empty()).collect();
        let mut found = Vec::new();
        for chord in chords {
            let ids = self.commands_on(chord);
            if ids.len() > 1 {
                let ids = ids.into_iter().map(str::to_string).collect();
                found.push((chord.clone(), ids));
            }
        }
        found
    }

    /// Ids with a key that are no command in this version.
    pub fn unknown(&self) -> Vec<&str> {
        let ids = self.bindings.keys().map(String::as_str);
        ids.filter(|id| help::entry(split(id).0).is_none())
            .collect()
    }

    pub(crate) fn warnings(&self) -> Vec<String> {
        let conflicts = self.conflicts().into_iter();
        let mut found: Vec<String> = conflicts
            .map(|(chord, ids)| format!("{chord} is bound to {}", ids.join(" and ")))
            .collect();
        for id in self.unknown() {
            found.push(format!(
                "{} is bound to {id}, which is not a command",
                self.chord(id)
            ));
        }
        found
    }

    fn commands_on(&self, chord: &str) -> Vec<&str> {
        let on_chord = self.bindings.iter().filter(|(_, c)| *c == chord);
        let mut ids: Vec<&str> = on_chord.map(|(id, _)| id.as_str()).collect();
        ids.sort_by_key(|id| rank(id));
        ids
    }
}

// On a shared key the command that comes first in `DEFAULTS` wins, so that Enter still pastes when
// "delete" was put on it by mistake.
fn rank(id: &str) -> usize {
    let found = DEFAULTS.iter().position(|(known, _)| *known == id);
    found.unwrap_or(DEFAULTS.len())
}

fn split(id: &str) -> (&str, &str) {
    id.split_at(id.find(':').unwrap_or(id.len()))
}

// The file has `paste_plain` for `paste-plain`, like its other keys. What follows a colon may be a
// name that someone chose, so it stays as it is.
impl Stored for Keymap {
    fn value(&self) -> Value {
        let pairs = self.bindings.iter().map(|(id, chord)| {
            let (command, which) = split(id);
            (command.replace('-', "_") + which, chord.as_str())
        });
        Value::InlineTable(pairs.collect::<InlineTable>())
    }

    fn read(&mut self, name: &str, value: &Value, problems: &mut Vec<String>) {
        let Some(table) = value.as_inline_table() else {
            problems.push(format!("{name} must be a table"));
            return;
        };
        *self = Keymap::default();
        for (key, chord) in table {
            let (command, which) = split(key);
            if command.contains('-') {
                let right = command.replace('-', "_") + which;
                problems.push(format!("{name}.{key} must be written as {right}"));
                continue;
            }
            let id = command.replace('_', "-") + which;
            let bound = chord.as_str().is_some_and(|text| {
                let chord = (!text.is_empty()).then_some(text);
                self.bind(&id, chord).is_ok()
            });
            if !bound {
                problems.push(format!("{name}.{key} is not a valid key chord"));
            }
        }
    }
}

// Canonical form: modifiers in the order Ctrl, Alt, Shift, Cmd, then the key.
pub(crate) fn normalize(chord: &str) -> Option<String> {
    let mut mods = [false; 4];
    let mut key: Option<String> = None;
    let chord = chord.trim();
    let (mod_text, plus) = match chord.strip_suffix("++") {
        Some("") => return None,
        Some(rest) => (rest, true),
        None if chord == "+" => ("", true),
        None => (chord, false),
    };
    if plus {
        key = Some("+".to_string());
    }
    let parts = if plus && mod_text.is_empty() {
        Vec::new()
    } else {
        mod_text.split('+').collect()
    };
    for part in parts {
        let part = part.trim();
        let lower = part.to_lowercase();
        let slot = match lower.as_str() {
            "ctrl" | "control" => Some(0),
            "alt" | "option" | "opt" => Some(1),
            "shift" => Some(2),
            "cmd" | "command" | "meta" | "super" | "win" => Some(3),
            _ => None,
        };
        match slot {
            Some(i) => mods[i] = true,
            None if key.is_none() => key = Some(normalize_key(part, &lower)?),
            None => return None,
        }
    }
    let mut out = String::new();
    for (on, name) in mods.iter().zip(["Ctrl", "Alt", "Shift", "Cmd"]) {
        if *on {
            out.push_str(name);
            out.push('+');
        }
    }
    out.push_str(&key?);
    Some(out)
}

fn normalize_key(raw: &str, lower: &str) -> Option<String> {
    let named = match lower {
        "" => return None,
        "esc" | "escape" => "Escape",
        "return" | "enter" => "Enter",
        "del" | "delete" => "Delete",
        "pgup" | "pageup" => "PageUp",
        "pgdn" | "pagedown" => "PageDown",
        "spacebar" | "space" => "Space",
        _ => "",
    };
    if !named.is_empty() {
        return Some(named.to_string());
    }
    let mut chars = raw.chars();
    let first = chars.next()?;
    if chars.next().is_none() {
        return Some(first.to_uppercase().collect());
    }
    let mut out: String = first.to_uppercase().collect();
    out.push_str(&raw[first.len_utf8()..].to_lowercase());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_ignore_order_and_case() {
        let mut map = Keymap::default();
        map.bind("delete", Some("shift+CTRL+v")).unwrap();
        assert_eq!(map.command("Ctrl+Shift+V"), Some("delete"));
        assert_eq!(map.chord("delete"), "Ctrl+Shift+V");
    }

    #[test]
    fn defaults_have_no_conflicts() {
        let map = Keymap::default();
        assert!(map.conflicts().is_empty());
        assert!(map.warnings().is_empty());
    }

    #[test]
    fn conflicts_are_listed_with_the_winner_first() {
        let mut map = Keymap::default();
        map.bind("delete", Some("enter")).unwrap();
        map.bind("copy-only", Some("Enter")).unwrap();
        let ids = ["paste", "delete", "copy-only"].map(String::from).to_vec();
        assert_eq!(map.conflicts(), [("Enter".to_string(), ids)]);
        assert_eq!(map.command("Enter"), Some("paste"));
    }

    #[test]
    fn bad_chords_are_refused() {
        let mut map = Keymap::default();
        for bad in ["", "Ctrl+", "A+B", "Ctrl+Shift"] {
            assert!(map.bind("paste", Some(bad)).is_err(), "{bad}");
        }
        assert_eq!(map.chord("paste"), "Enter");
    }

    #[test]
    fn plus_key_can_be_bound() {
        let mut map = Keymap::default();
        map.bind("up", Some("ctrl++")).unwrap();
        assert_eq!(map.chord("up"), "Ctrl++");
        map.bind("down", Some("+")).unwrap();
        assert_eq!(map.command("+"), Some("down"));
        assert!(map.bind("down", Some("Ctrl+++")).is_err());
        assert!(map.bind("down", Some("++")).is_err());
    }

    #[test]
    fn default_key_table_is_complete() {
        let (keep, preview) = if cfg!(target_os = "macos") {
            ("Cmd+K", "Cmd+P")
        } else {
            ("Ctrl+K", "Ctrl+P")
        };
        let expect = [
            ("paste", "Enter"),
            ("paste-plain", "Shift+Enter"),
            ("delete", "Delete"),
            ("clear", "Escape"),
            ("up", "Up"),
            ("down", "Down"),
            ("page-up", "PageUp"),
            ("page-down", "PageDown"),
            ("first", "Home"),
            ("last", "End"),
            ("preview", preview),
            ("keep", keep),
        ];
        let map = Keymap::default();
        for (id, chord) in expect {
            assert_eq!(map.chord(id), chord);
            assert_eq!(map.command(chord), Some(id));
        }
        assert_eq!(map.command("Space"), None);
    }

    #[test]
    fn unknown_chord_has_no_command() {
        let map = Keymap::default();
        assert_eq!(map.command("Ctrl+Q"), None);
        assert_eq!(map.command(""), None);
        assert_eq!(map.chord("text-upper"), "");
    }

    #[test]
    fn any_command_can_be_bound_and_unbound() {
        let mut map = Keymap::default();
        map.bind("text-upper", Some("Ctrl+U")).unwrap();
        map.bind("buffer-copy:2", Some("Ctrl+2")).unwrap();
        map.bind("paste", None).unwrap();
        assert_eq!(map.command("Ctrl+U"), Some("text-upper"));
        assert_eq!(map.command("Ctrl+2"), Some("buffer-copy:2"));
        assert_eq!(map.command("Enter"), None);
        assert!(map.unknown().is_empty() && map.conflicts().is_empty());
        map.bind("text-upper", None).unwrap();
        map.bind("clear", None).unwrap();
        assert_eq!(map.command("Ctrl+U"), None);
        assert!(map.conflicts().is_empty(), "two without a key are fine");
    }
}
