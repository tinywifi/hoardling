use toml::{Table, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    Paste,
    PastePlain,
    Delete,
    Clear,
    Up,
    Down,
    PageUp,
    PageDown,
    First,
    Last,
    Preview,
    Keep,
}

impl Action {
    pub const ALL: [Action; 12] = [
        Action::Paste,
        Action::PastePlain,
        Action::Delete,
        Action::Clear,
        Action::Up,
        Action::Down,
        Action::PageUp,
        Action::PageDown,
        Action::First,
        Action::Last,
        Action::Preview,
        Action::Keep,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Action::Paste => "paste",
            Action::PastePlain => "paste_plain",
            Action::Delete => "delete",
            Action::Clear => "clear",
            Action::Up => "up",
            Action::Down => "down",
            Action::PageUp => "page_up",
            Action::PageDown => "page_down",
            Action::First => "first",
            Action::Last => "last",
            Action::Preview => "preview",
            Action::Keep => "keep",
        }
    }

    fn default_chord(self) -> &'static str {
        match self {
            Action::Paste => "Enter",
            Action::PastePlain => "Shift+Enter",
            Action::Delete => "Delete",
            Action::Clear => "Escape",
            Action::Up => "Up",
            Action::Down => "Down",
            Action::PageUp => "PageUp",
            Action::PageDown => "PageDown",
            Action::First => "Home",
            Action::Last => "End",
            Action::Preview => "Space",
            Action::Keep if cfg!(target_os = "macos") => "Cmd+K",
            Action::Keep => "Ctrl+K",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Keymap {
    bindings: Vec<(Action, String)>,
    unknown: Table,
}

impl Default for Keymap {
    fn default() -> Self {
        let bindings = Action::ALL
            .iter()
            .map(|&a| (a, a.default_chord().to_string()))
            .collect();
        Keymap {
            bindings,
            unknown: Table::new(),
        }
    }
}

impl Keymap {
    pub fn action(&self, chord: &str) -> Option<Action> {
        let chord = normalize(chord)?;
        self.bindings
            .iter()
            .find(|(_, c)| *c == chord)
            .map(|(a, _)| *a)
    }

    pub fn chord(&self, action: Action) -> &str {
        self.bindings
            .iter()
            .find(|(a, _)| *a == action)
            .map_or("", |(_, c)| c.as_str())
    }

    pub fn set(&mut self, action: Action, chord: &str) -> bool {
        let Some(chord) = normalize(chord) else {
            return false;
        };
        if let Some(slot) = self.bindings.iter_mut().find(|(a, _)| *a == action) {
            slot.1 = chord;
        }
        true
    }

    pub fn conflicts(&self) -> Vec<(String, Vec<Action>)> {
        let mut found: Vec<(String, Vec<Action>)> = Vec::new();
        for (action, chord) in &self.bindings {
            match found.iter_mut().find(|(c, _)| c == chord) {
                Some((_, actions)) => actions.push(*action),
                None => found.push((chord.clone(), vec![*action])),
            }
        }
        found.retain(|(_, actions)| actions.len() > 1);
        found
    }

    pub fn from_table(table: &Table, problems: &mut Vec<String>) -> Keymap {
        let mut map = Keymap::default();
        for (key, value) in table {
            let action = Action::ALL.iter().find(|a| a.name() == key);
            let Some(&action) = action else {
                map.unknown.insert(key.clone(), value.clone());
                continue;
            };
            let ok = value.as_str().is_some_and(|text| map.set(action, text));
            if !ok {
                problems.push(format!("keys.{key} is not a valid key chord"));
            }
        }
        map
    }

    pub fn to_table(&self) -> Table {
        let mut table = self.unknown.clone();
        for (action, chord) in &self.bindings {
            table.insert(action.name().to_string(), Value::String(chord.clone()));
        }
        table
    }
}

// Canonical form: modifiers in the order Ctrl, Alt, Shift, Cmd, then the key.
pub(crate) fn normalize(chord: &str) -> Option<String> {
    let mut mods = [false; 4];
    let mut key: Option<String> = None;
    for part in chord.split('+') {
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
        assert!(map.set(Action::Delete, "shift+CTRL+v"));
        assert_eq!(map.action("Ctrl+Shift+V"), Some(Action::Delete));
        assert_eq!(map.chord(Action::Delete), "Ctrl+Shift+V");
    }

    #[test]
    fn defaults_have_no_conflicts() {
        assert!(Keymap::default().conflicts().is_empty());
    }

    #[test]
    fn conflicts_are_listed() {
        let mut map = Keymap::default();
        map.set(Action::Delete, "enter");
        let found = map.conflicts();
        assert_eq!(
            found,
            vec![("Enter".to_string(), vec![Action::Paste, Action::Delete])]
        );
    }

    #[test]
    fn bad_chords_are_refused() {
        let mut map = Keymap::default();
        for bad in ["", "Ctrl+", "A+B", "Ctrl+Shift"] {
            assert!(!map.set(Action::Paste, bad), "{bad}");
        }
        assert_eq!(map.chord(Action::Paste), "Enter");
    }

    #[test]
    fn unknown_chord_has_no_action() {
        assert_eq!(Keymap::default().action("Ctrl+Q"), None);
    }
}
