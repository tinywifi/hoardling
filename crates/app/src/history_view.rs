//! The history commands without their window: what a command asks of the store, what it asks the
//! person first, what the footer says afterwards, and which clip is chosen then.

use std::collections::HashSet;

use hoardling_core::{ClipId, Error, Row as Clip, Store, UNDO_MS};

/// The sentences, under the keys they get in the `[say]` table of the language files after
/// `history.`: key, English, German.
pub const TEXTS: &[(&str, &str, &str)] = &[
    (
        "no-clip",
        "No clip is chosen. Choose a clip first.",
        "Es ist kein Clip ausgewählt. Wählen Sie zuerst einen Clip aus.",
    ),
    (
        "undo-off",
        "Undo is off, so deleted clips cannot be brought back.",
        "Rückgängig ist ausgeschaltet, deshalb lassen sich gelöschte Clips nicht zurückholen.",
    ),
    (
        "none-waiting",
        "There are no deleted clips waiting to be removed.",
        "Es warten keine gelöschten Clips darauf, entfernt zu werden.",
    ),
    (
        "nothing-to-clear",
        "There is nothing to clear. Every clip is kept, pinned, in a group or has a hotkey.",
        "Es gibt nichts zu leeren. Jeder Clip wird behalten, ist angeheftet, liegt in einer Gruppe oder hat ein Tastenkürzel.",
    ),
    (
        "delete-ask.one",
        "Delete {count} clip?",
        "{count} Clip löschen?",
    ),
    (
        "delete-ask.other",
        "Delete {count} clips?",
        "{count} Clips löschen?",
    ),
    (
        "delete-stays",
        "All other clips stay.",
        "Alle anderen Clips bleiben.",
    ),
    (
        "clear-ask.one",
        "Clear the history and delete {count} clip?",
        "Den Verlauf leeren und {count} Clip löschen?",
    ),
    (
        "clear-ask.other",
        "Clear the history and delete {count} clips?",
        "Den Verlauf leeren und {count} Clips löschen?",
    ),
    (
        "clear-stays",
        "Clips that are kept, pinned, in a group or have a hotkey stay.",
        "Clips, die behalten werden, angeheftet sind, in einer Gruppe liegen oder ein Tastenkürzel haben, bleiben.",
    ),
    (
        "no-undo",
        "This cannot be undone.",
        "Das lässt sich nicht rückgängig machen.",
    ),
    (
        "forget-ask.one",
        "Remove {count} deleted clip from the history file for good? It cannot be brought back.",
        "{count} gelöschten Clip endgültig aus der Verlaufsdatei entfernen? Er lässt sich nicht zurückholen.",
    ),
    (
        "forget-ask.other",
        "Remove {count} deleted clips from the history file for good? They cannot be brought back.",
        "{count} gelöschte Clips endgültig aus der Verlaufsdatei entfernen? Sie lassen sich nicht zurückholen.",
    ),
    (
        "forget-stays",
        "The clips in the list stay. Backups and exports made earlier still hold the deleted ones.",
        "Die Clips in der Liste bleiben. Früher erstellte Sicherungen und Exporte enthalten die gelöschten weiterhin.",
    ),
    (
        "deleted-back.one",
        "{count} clip deleted, {key} brings it back.",
        "{count} Clip gelöscht, {key} holt ihn zurück.",
    ),
    (
        "deleted-back.other",
        "{count} clips deleted, {key} brings them back.",
        "{count} Clips gelöscht, {key} holt sie zurück.",
    ),
    (
        "deleted-command.one",
        "{count} clip deleted, “Undo delete” brings it back.",
        "{count} Clip gelöscht, „Löschen rückgängig machen“ holt ihn zurück.",
    ),
    (
        "deleted-command.other",
        "{count} clips deleted, “Undo delete” brings them back.",
        "{count} Clips gelöscht, „Löschen rückgängig machen“ holt sie zurück.",
    ),
    (
        "deleted.one",
        "{count} clip deleted.",
        "{count} Clip gelöscht.",
    ),
    (
        "deleted.other",
        "{count} clips deleted.",
        "{count} Clips gelöscht.",
    ),
    (
        "brought-back.one",
        "{count} clip brought back.",
        "{count} Clip zurückgeholt.",
    ),
    (
        "brought-back.other",
        "{count} clips brought back.",
        "{count} Clips zurückgeholt.",
    ),
    (
        "group-back",
        "The deleted group is back.",
        "Die gelöschte Gruppe ist wieder da.",
    ),
    (
        "nothing-to-undo",
        "There is nothing to bring back.",
        "Es gibt nichts zurückzuholen.",
    ),
    (
        "forgotten.one",
        "{count} deleted clip removed for good.",
        "{count} gelöschter Clip endgültig entfernt.",
    ),
    (
        "forgotten.other",
        "{count} deleted clips removed for good.",
        "{count} gelöschte Clips endgültig entfernt.",
    ),
];

/// A sentence for a person: what `Lang::say` or `Lang::count` takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Say {
    pub key: &'static str,
    /// Set for a sentence with plural forms.
    pub count: Option<u64>,
    pub values: Vec<(&'static str, String)>,
}

impl Say {
    fn new(key: &'static str) -> Say {
        Say {
            key,
            count: None,
            values: Vec::new(),
        }
    }

    fn counted(key: &'static str, count: u64) -> Say {
        Say {
            count: Some(count),
            ..Say::new(key)
        }
    }

    pub fn english(&self) -> String {
        self.text(|(_, english, _)| english)
    }

    pub fn german(&self) -> String {
        self.text(|(_, _, german)| german)
    }

    fn text(&self, of: fn((&'static str, &'static str, &'static str)) -> &'static str) -> String {
        let key = match self.count {
            Some(1) => format!("{}.one", self.key),
            Some(_) => format!("{}.other", self.key),
            None => self.key.to_string(),
        };
        let found = TEXTS.iter().find(|row| row.0 == key);
        let mut text = found.map_or(self.key, |row| of(*row)).to_string();
        if let Some(count) = self.count {
            text = text.replace("{count}", &count.to_string());
        }
        for (name, value) in &self.values {
            text = text.replace(&format!("{{{name}}}"), value);
        }
        text
    }
}

/// A stored chord as the keys are called on the person's system.
pub fn key_name(chord: &str, mac: bool, german: bool) -> String {
    let mut rest = chord;
    let mut keys = String::new();
    for (name, symbol, english, german_name) in [
        ("Ctrl+", "⌃", "Ctrl+", "Strg+"),
        ("Alt+", "⌥", "Alt+", "Alt+"),
        ("Shift+", "⇧", "Shift+", "Umschalt+"),
        ("Cmd+", "⌘", "Win+", "Win+"),
    ] {
        if let Some(after) = rest.strip_prefix(name) {
            rest = after;
            keys.push_str(match (mac, german) {
                (true, _) => symbol,
                (false, true) => german_name,
                (false, false) => english,
            });
        }
    }
    keys.push_str(match rest {
        "Delete" if german && !mac => "Entf",
        other => other,
    });
    keys
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Delete,
    UndoDelete,
    ForgetDeleted,
    ClearHistory,
}

/// What the commands need to know besides the chosen clips.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    /// Deleted clips can be brought back.
    pub undo: bool,
    /// How many clips clearing the history would delete. Only read when `undo` is off.
    pub clearable: u64,
    /// How many deleted clips are still in the history file.
    pub waiting: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Do(Change),
    /// Show the sentences with "No" chosen. Only "Yes" applies the change.
    Ask {
        question: Vec<Say>,
        change: Change,
    },
}

/// What a command finally asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Delete {
        ids: Vec<ClipId>,
        undo: bool,
    },
    Clear {
        undo: bool,
    },
    Undo,
    /// `count` is only for the footer: all deleted clips go.
    Forget {
        count: u64,
    },
}

impl Change {
    /// The only place that writes to the store. Returns how many clips it was; `None` after
    /// `Undo` means there was nothing to bring back.
    pub fn apply(&self, store: &mut Store) -> Result<Option<u64>, Error> {
        Ok(match self {
            Change::Delete { ids, undo: true } => Some(store.delete(ids)? as u64),
            Change::Delete { ids, undo: false } => Some(store.delete_now(ids)? as u64),
            Change::Clear { undo } => {
                let cleared = store.clear_history()?;
                if !undo {
                    store.end_undo()?;
                }
                Some(cleared as u64)
            }
            Change::Undo => store.undo_delete()?.map(|n| n as u64),
            Change::Forget { .. } => {
                store.end_undo()?;
                None
            }
        })
    }

    /// The command whose key takes the change back, for the `key` of `footer`.
    pub fn taken_back_by(&self) -> Option<&'static str> {
        match self {
            Change::Delete { undo: true, .. } | Change::Clear { undo: true } => Some("undo-delete"),
            _ => None,
        }
    }

    // The clips the change names, which may leave their place in the list.
    fn ids(&self) -> &[ClipId] {
        match self {
            Change::Delete { ids, .. } => ids,
            _ => &[],
        }
    }
}

/// `chosen` are the marked clips, or else the highlighted one, in the order of the list.
pub fn start(command: Command, chosen: &[Clip], state: &State) -> Result<Step, Say> {
    match command {
        Command::Delete => {
            if chosen.is_empty() {
                return Err(Say::new("no-clip"));
            }
            let ids = chosen.iter().map(|c| c.id).collect();
            let change = Change::Delete {
                ids,
                undo: state.undo,
            };
            Ok(if state.undo {
                Step::Do(change)
            } else {
                let question = vec![
                    Say::counted("delete-ask", chosen.len() as u64),
                    Say::new("delete-stays"),
                    Say::new("no-undo"),
                ];
                Step::Ask { question, change }
            })
        }
        Command::UndoDelete if !state.undo => Err(Say::new("undo-off")),
        Command::UndoDelete => Ok(Step::Do(Change::Undo)),
        Command::ForgetDeleted if state.waiting == 0 => Err(Say::new("none-waiting")),
        Command::ForgetDeleted => Ok(Step::Ask {
            question: vec![
                Say::counted("forget-ask", state.waiting),
                Say::new("forget-stays"),
            ],
            change: Change::Forget {
                count: state.waiting,
            },
        }),
        // `clearable` is not read while undo is on.
        Command::ClearHistory if state.undo => Ok(Step::Do(Change::Clear { undo: true })),
        Command::ClearHistory if state.clearable == 0 => Err(Say::new("nothing-to-clear")),
        Command::ClearHistory => Ok(Step::Ask {
            question: vec![
                Say::counted("clear-ask", state.clearable),
                Say::new("clear-stays"),
                Say::new("no-undo"),
            ],
            change: Change::Clear { undo: false },
        }),
    }
}

/// The footer after `change`, made at `done_at`; `done` is what `apply` returned. `key` is the
/// shown name of the key for `Change::taken_back_by`, empty if it has none. Call it again when
/// the footer is redrawn, so that the way back goes away with the undo time.
pub fn footer(
    change: &Change,
    done: Option<u64>,
    key: &str,
    done_at: i64,
    now: i64,
) -> Option<Say> {
    let n = done.unwrap_or(0);
    let counted = |name| Some(Say::counted(name, n));
    match change {
        Change::Delete { .. } | Change::Clear { .. } if n == 0 => None,
        Change::Delete { undo, .. } | Change::Clear { undo } => {
            // The store takes a step this far in either direction, for a clock set back.
            if !undo || now.abs_diff(done_at) > UNDO_MS.unsigned_abs() {
                counted("deleted")
            } else if key.is_empty() {
                counted("deleted-command")
            } else {
                let mut say = Say::counted("deleted-back", n);
                say.values.push(("key", key.to_string()));
                Some(say)
            }
        }
        Change::Undo => match done {
            None => Some(Say::new("nothing-to-undo")),
            Some(0) => Some(Say::new("group-back")),
            Some(_) => counted("brought-back"),
        },
        Change::Forget { count } => Some(Say::counted("forgotten", *count)),
    }
}

/// The clip to highlight after `change`. `before` and `now` are the list as shown before and
/// after it, `cursor` is the highlighted clip.
pub fn after(
    change: &Change,
    before: &[Clip],
    now: &[Clip],
    cursor: Option<ClipId>,
) -> Option<ClipId> {
    let changed: HashSet<ClipId> = change.ids().iter().copied().collect();
    let shown: HashSet<ClipId> = now.iter().map(|c| c.id).collect();
    let at = |list: &[Clip], id| list.iter().position(|c| c.id == id);
    let Some(cursor) = cursor else {
        return now.first().map(|c| c.id);
    };
    // A clip the change did not name keeps the highlight wherever it is now.
    if shown.contains(&cursor)
        && (!changed.contains(&cursor) || at(before, cursor) == at(now, cursor))
    {
        return Some(cursor);
    }
    let was = at(before, cursor).unwrap_or(0);
    let stayed = |c: &&Clip| shown.contains(&c.id) && !changed.contains(&c.id);
    before
        .iter()
        .skip(was + 1)
        .find(stayed)
        .or_else(|| before.iter().take(was).rev().find(stayed))
        .or_else(|| now.get(was.min(now.len().saturating_sub(1))))
        .map(|c| c.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hoardling_core::{Capture, Format, Kind, Pin};

    fn state() -> State {
        State {
            undo: true,
            clearable: 3,
            waiting: 2,
        }
    }

    fn clip(id: i64) -> Clip {
        Clip {
            id: ClipId(id),
            seq: id,
            kind: Kind::Text,
            preview: String::new(),
            source_app: None,
            used_at: 0,
            size: 1,
            keep: false,
            group: None,
            pin: None,
            title: None,
            hotkey: None,
        }
    }

    fn list(ids: &[i64]) -> Vec<Clip> {
        ids.iter().map(|&id| clip(id)).collect()
    }

    fn stored(texts: &[&str]) -> (Store, Vec<ClipId>) {
        let mut store = Store::in_memory().unwrap();
        let ids = texts
            .iter()
            .map(|text| {
                let format = Format {
                    name: "text/plain".into(),
                    data: (*text).into(),
                };
                let capture = Capture {
                    formats: vec![format],
                    source_app: None,
                    at: 1,
                    origin: Default::default(),
                };
                store.add(&capture).unwrap();
                store.recent(1, None).unwrap()[0].id
            })
            .collect();
        (store, ids)
    }

    fn left(store: &Store) -> usize {
        store.recent(100, None).unwrap().len()
    }

    fn done(command: Command, chosen: &[Clip], state: &State) -> Change {
        match start(command, chosen, state) {
            Ok(Step::Do(change)) => change,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn delete_asks_only_when_it_cannot_be_undone() {
        let marked = list(&[2, 1]);
        let ids = vec![ClipId(2), ClipId(1)];
        let change = done(Command::Delete, &marked, &state());
        assert_eq!(
            change,
            Change::Delete {
                ids: ids.clone(),
                undo: true
            }
        );

        let off = State {
            undo: false,
            ..state()
        };
        let Ok(Step::Ask { question, change }) = start(Command::Delete, &marked, &off) else {
            panic!("no question");
        };
        assert_eq!(change, Change::Delete { ids, undo: false });
        assert_eq!(question[0].english(), "Delete 2 clips?");
        assert_eq!(question[2].english(), "This cannot be undone.");

        let nothing = start(Command::Delete, &[], &state()).unwrap_err();
        assert_eq!(nothing.key, "no-clip");
    }

    #[test]
    fn delete_without_undo_leaves_nothing_to_bring_back() {
        let (mut store, ids) = stored(&["a", "b"]);
        let change = Change::Delete {
            ids: vec![ids[0]],
            undo: false,
        };
        assert_eq!(change.apply(&mut store).unwrap(), Some(1));
        assert_eq!(Change::Undo.apply(&mut store).unwrap(), None);
        assert_eq!(left(&store), 1);
    }

    #[test]
    fn clear_keeps_what_never_expires() {
        let (mut store, ids) = stored(&["kept", "pinned", "grouped", "plain"]);
        store.set_keep(ids[0], true).unwrap();
        store.set_pin(&[ids[1]], Some(Pin::Top)).unwrap();
        let group = store.add_group(None, "g").unwrap();
        store.set_group(&[ids[2]], Some(group)).unwrap();
        let change = done(Command::ClearHistory, &[], &state());
        assert_eq!(change.apply(&mut store).unwrap(), Some(1));
        assert_eq!(left(&store), 3);
    }

    #[test]
    fn undo_brings_all_back_in_one_step() {
        let (mut store, ids) = stored(&["a", "b", "c"]);
        let change = Change::Delete { ids, undo: true };
        assert_eq!(change.apply(&mut store).unwrap(), Some(3));
        let undo = done(Command::UndoDelete, &[], &state());
        assert_eq!(undo.apply(&mut store).unwrap(), Some(3));
        assert_eq!(left(&store), 3);
    }

    #[test]
    fn clearing_and_forgetting_ask_with_their_counts() {
        let off = State {
            undo: false,
            ..state()
        };
        let Ok(Step::Ask { question, change }) = start(Command::ClearHistory, &[], &off) else {
            panic!("no question");
        };
        assert_eq!(change, Change::Clear { undo: false });
        assert_eq!(
            question[0].english(),
            "Clear the history and delete 3 clips?"
        );
        assert_eq!(question[1].key, "clear-stays");

        let Ok(Step::Ask { question, change }) = start(Command::ForgetDeleted, &[], &state())
        else {
            panic!("no question");
        };
        assert_eq!(change, Change::Forget { count: 2 });
        assert!(question[0].english().starts_with("Remove 2 deleted clips"));
        assert_eq!(question[1].key, "forget-stays");

        let none = State {
            waiting: 0,
            clearable: 0,
            ..state()
        };
        let refused = |command| start(command, &[], &none).unwrap_err().key;
        assert_eq!(refused(Command::ForgetDeleted), "none-waiting");
        // Without undo the count is asked for, so it is known.
        let none = State {
            undo: false,
            ..none
        };
        let cleared = start(Command::ClearHistory, &[], &none);
        assert_eq!(cleared.unwrap_err().key, "nothing-to-clear");
        let off = start(
            Command::UndoDelete,
            &[],
            &State {
                undo: false,
                ..state()
            },
        );
        assert_eq!(off.unwrap_err().key, "undo-off");
    }

    #[test]
    fn forgetting_ends_the_undo() {
        let (mut store, ids) = stored(&["a"]);
        store.delete(&ids).unwrap();
        Change::Forget { count: 1 }.apply(&mut store).unwrap();
        assert_eq!(store.undo_delete().unwrap(), None);
    }

    #[test]
    fn footer_names_the_key_only_while_it_works() {
        let change = Change::Delete {
            ids: Vec::new(),
            undo: true,
        };
        let said = |change: &Change, key, now| footer(change, Some(12), key, 0, now).unwrap();
        assert_eq!(
            said(&change, "Ctrl+Z", 0).english(),
            "12 clips deleted, Ctrl+Z brings them back."
        );
        assert_eq!(
            said(&change, "Strg+Z", UNDO_MS).german(),
            "12 Clips gelöscht, Strg+Z holt sie zurück."
        );
        assert_eq!(said(&change, "", 0).key, "deleted-command");
        assert_eq!(
            said(&change, "Ctrl+Z", UNDO_MS + 1).english(),
            "12 clips deleted."
        );
        let off = Change::Delete {
            ids: Vec::new(),
            undo: false,
        };
        assert_eq!(said(&off, "Ctrl+Z", 0).key, "deleted");
        assert_eq!(
            said(&Change::Clear { undo: true }, "Ctrl+Z", 0).key,
            "deleted-back"
        );
        assert_eq!(change.taken_back_by(), Some("undo-delete"));

        let back = |done| footer(&Change::Undo, done, "", 0, 0).unwrap().key;
        assert_eq!(back(None), "nothing-to-undo");
        assert_eq!(back(Some(0)), "group-back");
        assert_eq!(back(Some(2)), "brought-back");
    }

    #[test]
    fn keys_are_called_as_on_the_system() {
        assert_eq!(key_name("Ctrl+Z", false, false), "Ctrl+Z");
        assert_eq!(
            key_name("Ctrl+Shift+Delete", false, true),
            "Strg+Umschalt+Entf"
        );
        assert_eq!(key_name("Shift+Cmd+Z", true, true), "⇧⌘Z");
        assert_eq!(key_name("Cmd++", true, false), "⌘+");
        assert_eq!(key_name("", false, true), "");
    }

    #[test]
    fn delete_highlights_the_clip_below_and_never_jumps_up() {
        let before = list(&[5, 4, 3, 2, 1]);
        let delete = |ids: &[i64], now: &[i64], cursor| {
            let change = Change::Delete {
                ids: ids.iter().map(|&i| ClipId(i)).collect(),
                undo: true,
            };
            after(&change, &before, &list(now), Some(ClipId(cursor))).map(|id| id.0)
        };
        assert_eq!(delete(&[3], &[5, 4, 2, 1], 3), Some(2));
        assert_eq!(delete(&[1], &[5, 4, 3, 2], 1), Some(2));
        assert_eq!(delete(&[4, 3], &[5, 2, 1], 4), Some(2));
        // Marked clips away from the highlight.
        assert_eq!(delete(&[5, 1], &[4, 3, 2], 3), Some(3));
        assert_eq!(delete(&[5, 4, 3, 2, 1], &[], 3), None);
        // All loaded clips went and older ones came: stay at the same place.
        assert_eq!(delete(&[5, 4, 3, 2, 1], &[9, 8, 7], 3), Some(7));
    }
}
