use crate::help;
use crate::keymap::{GlobalHotkey, Warning, global_hotkey};
use crate::settings::Settings;
use hoardling_core::ClipId;
use hoardling_sys::{Error, HotkeyProblem};

/// Shown beside the key recorder.
pub const BOTH_SIDES: &str = if cfg!(target_os = "macos") {
    "A hotkey works with the left and the right Control, Option, Shift and Command key alike."
} else {
    "A hotkey works with the left and the right Ctrl, Alt, Shift and Windows key alike, except AltGr."
};

/// What a hotkey does. Copy buffers are commands, as in `buffer-copy:2`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Window,
    Command(String),
    Clip(ClipId),
    Group(i64),
}

/// The part of the system that holds hotkeys.
pub trait System {
    fn set_hotkey(&self, id: u32, keys: &str) -> Result<(), Error>;
    fn clear_hotkey(&self, id: u32) -> Result<(), Error>;
}

#[cfg(any(windows, target_os = "macos"))]
impl System for hoardling_sys::shell::Shell {
    fn set_hotkey(&self, id: u32, keys: &str) -> Result<(), Error> {
        self.set_hotkey(id, keys)
    }

    fn clear_hotkey(&self, id: u32) -> Result<(), Error> {
        self.clear_hotkey(id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub target: Target,
    pub sentence: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub sentence: String,
    /// What has the key already, when that is why.
    pub holder: Option<Target>,
}

struct Entry {
    target: Target,
    id: u32,
    keys: String,
    /// Why the system does not hold the key.
    problem: Option<String>,
}

/// Every global hotkey of Hoardling. Use it on the thread that owns the shell.
#[derive(Default)]
pub struct Hotkeys {
    names: Names,
    entries: Vec<Entry>,
    last_id: u32,
    /// An app is in front that gets the keys itself.
    off: bool,
    /// What the last `fill` could not use.
    rejected: Vec<Problem>,
    /// Keys that the system still holds for us although neither side can release them now.
    stuck: Vec<String>,
}

type Printed = dyn Fn(&str) -> Option<char>;

#[derive(Default)]
struct Names(Option<Box<Printed>>);

impl Names {
    fn of(&self, keys: &str) -> String {
        name(keys, |key| self.0.as_ref().and_then(|printed| printed(key)))
    }
}

// The ids below this are left to hotkeys that are not in the table.
const FIRST_ID: u32 = 100;
const WINDOW_ID: u32 = 1;

impl Hotkeys {
    /// `printed` is asked as in [`name`], so that sentences call a key what is printed on it.
    pub fn new(printed: impl Fn(&str) -> Option<char> + 'static) -> Hotkeys {
        Hotkeys {
            names: Names(Some(Box::new(printed))),
            ..Hotkeys::default()
        }
    }

    /// Makes the table match `wanted`, which comes from [`wanted`]. An earlier entry wins a key.
    /// Call it again after any change, and after waking to try the refused keys once more.
    pub fn fill(&mut self, system: &dyn System, wanted: &[(Target, String)]) -> Vec<Problem> {
        let mut plan: Vec<(Target, String)> = Vec::new();
        let mut problems = Vec::new();
        for (target, text) in wanted {
            let refused = if plan.iter().any(|(planned, _)| planned == target) {
                format!(
                    "There are two hotkeys for {}. Only the first one works, so remove one.",
                    describe(target)
                )
            } else {
                match global_hotkey(text) {
                    Err(why) => format!("{why}."),
                    Ok(hotkey) => match plan.iter().find(|(_, keys)| *keys == hotkey.chord) {
                        Some((holder, _)) => used(&self.names.of(&hotkey.chord), holder),
                        None => {
                            plan.push((target.clone(), hotkey.chord));
                            continue;
                        }
                    },
                }
            };
            problems.push(Problem {
                target: target.clone(),
                sentence: refused,
            });
        }

        // A target with a rejected text keeps the key it has.
        let gone: Vec<Target> = self
            .entries
            .iter()
            .filter(|entry| !plan.iter().any(|(target, _)| *target == entry.target))
            .filter(|entry| !problems.iter().any(|p| p.target == entry.target))
            .map(|entry| entry.target.clone())
            .collect();
        for target in gone {
            problems.extend(self.remove(system, &target));
        }
        self.rejected = problems.clone();
        // Keys that move from one entry to another have to be free first.
        for entry in &mut self.entries {
            let moves = plan
                .iter()
                .any(|(target, keys)| *target != entry.target && *keys == entry.keys);
            if moves {
                if !self.off {
                    problems.extend(release(system, &self.names, &mut self.stuck, entry));
                }
                entry.keys.clear();
            }
        }

        for (target, keys) in plan {
            let entry = self.entry(&target);
            if entry.is_some_and(|e| e.keys == keys && e.problem.is_none()) {
                continue;
            }
            let has_old = entry.is_some_and(|e| !e.keys.is_empty() && e.problem.is_none());
            if let Err(sentence) = self.change(system, &target, &keys) {
                if !has_old {
                    let id = self.id(&target);
                    // The shell would bring the replaced keys back with `register_again`.
                    if self.entry(&target).is_some_and(|e| e.keys != keys) {
                        let _ = system.clear_hotkey(id);
                    }
                    self.store(id, target.clone(), keys, Some(sentence.clone()));
                }
                problems.push(Problem { target, sentence });
            }
        }
        // One that gave its key away and got no other.
        self.entries.retain(|entry| !entry.keys.is_empty());
        problems
    }

    /// Sets one hotkey that a person chose. After a refusal the old one goes on working.
    pub fn set(
        &mut self,
        system: &dyn System,
        target: Target,
        text: &str,
    ) -> Result<GlobalHotkey, Refusal> {
        let refusal = |sentence| Refusal {
            sentence,
            holder: None,
        };
        let hotkey = global_hotkey(text).map_err(|why| refusal(format!("{why}.")))?;
        let holder = self
            .entries
            .iter()
            .find(|entry| entry.keys == hotkey.chord && entry.target != target);
        if let Some(holder) = holder {
            return Err(Refusal {
                sentence: used(&self.names.of(&hotkey.chord), &holder.target),
                holder: Some(holder.target.clone()),
            });
        }
        self.change(system, &target, &hotkey.chord)
            .map_err(refusal)?;
        self.rejected.retain(|p| p.target != target);
        Ok(hotkey)
    }

    pub fn remove(&mut self, system: &dyn System, target: &Target) -> Option<Problem> {
        self.rejected.retain(|p| p.target != *target);
        let at = self.entries.iter().position(|e| e.target == *target)?;
        let entry = self.entries.remove(at);
        // Also one with a problem: the shell may still keep it to try again.
        if self.off {
            return None;
        }
        release(system, &self.names, &mut self.stuck, &entry)
    }

    /// `on_list` says whether the app now in front is one of `hotkeys-off-in`. Returns the hotkeys
    /// that could not be released or taken back.
    pub fn app_in_front(&mut self, system: &dyn System, on_list: bool) -> Vec<Problem> {
        if on_list == self.off {
            return Vec::new();
        }
        self.off = on_list;
        let mut problems = Vec::new();
        for entry in &mut self.entries {
            if on_list {
                problems.extend(release(system, &self.names, &mut self.stuck, entry));
            } else {
                let taken = take(
                    system,
                    &self.names,
                    &mut self.stuck,
                    entry.id,
                    None,
                    &entry.keys,
                );
                entry.problem = taken.err().map(|(sentence, _)| sentence);
                problems.extend(entry.problem());
            }
        }
        problems
    }

    /// For each hotkey that `Shell::register_again` did not get back.
    pub fn refused(&mut self, id: u32, error: &Error) -> Option<Problem> {
        let entry = self.entries.iter_mut().find(|e| e.id == id)?;
        entry.problem = Some(sentence(&self.names.of(&entry.keys), error));
        entry.problem()
    }

    /// What an `Event::Hotkey` stands for.
    pub fn target(&self, id: u32) -> Option<&Target> {
        let entry = self.entries.iter().find(|e| e.id == id);
        entry.map(|e| &e.target)
    }

    pub fn keys(&self, target: &Target) -> Option<&str> {
        self.entry(target).map(|e| e.keys.as_str())
    }

    /// The hotkeys that do not work, for the status.
    pub fn problems(&self) -> Vec<Problem> {
        let refused = self.entries.iter().filter_map(Entry::problem);
        refused.chain(self.rejected.iter().cloned()).collect()
    }

    fn entry(&self, target: &Target) -> Option<&Entry> {
        self.entries.iter().find(|e| e.target == *target)
    }

    fn id(&mut self, target: &Target) -> u32 {
        if let Some(entry) = self.entry(target) {
            entry.id
        } else if *target == Target::Window {
            WINDOW_ID
        } else {
            self.last_id = self.last_id.max(FIRST_ID - 1) + 1;
            self.last_id
        }
    }

    fn change(&mut self, system: &dyn System, target: &Target, keys: &str) -> Result<(), String> {
        let id = self.id(target);
        if !self.off {
            let old = self
                .entry(target)
                .filter(|e| e.problem.is_none() && !e.keys.is_empty());
            let old = old.map(|e| e.keys.clone());
            let taken = take(
                system,
                &self.names,
                &mut self.stuck,
                id,
                old.as_deref(),
                keys,
            );
            if let Err((sentence, lost)) = taken {
                if lost && let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) {
                    entry.problem = Some(sentence.clone());
                }
                return Err(sentence);
            }
        }
        self.store(id, target.clone(), keys.to_string(), None);
        Ok(())
    }

    fn store(&mut self, id: u32, target: Target, keys: String, problem: Option<String>) {
        let entry = Entry {
            target,
            id,
            keys,
            problem,
        };
        match self.entries.iter_mut().find(|e| e.id == id) {
            Some(old) => *old = entry,
            None => self.entries.push(entry),
        }
    }
}

impl Entry {
    fn problem(&self) -> Option<Problem> {
        self.problem.clone().map(|sentence| Problem {
            target: self.target.clone(),
            sentence,
        })
    }
}

/// The sentence for a refusal, and whether the old keys stopped working with it.
fn take(
    system: &dyn System,
    names: &Names,
    stuck: &mut Vec<String>,
    id: u32,
    old: Option<&str>,
    new: &str,
) -> Result<(), (String, bool)> {
    let result = system.set_hotkey(id, new).map_err(|error| {
        let taken = matches!(error, Error::Hotkey(_, HotkeyProblem::Taken));
        if taken && stuck.iter().any(|keys| keys == new) {
            return (still_held(&names.of(new)), old == Some(new));
        }
        // The shell gives the same keys up before it asks for them again.
        if old == Some(new) {
            return (sentence(&names.of(new), &error), true);
        }
        // After this error the new keys can be in place all the same, so go back for certain.
        if matches!(error, Error::Os(_)) {
            match old {
                Some(old) if system.set_hotkey(id, old).is_err() => {
                    // The system kept the old keys and no longer tells us about them.
                    stuck.push(old.to_string());
                    if system.clear_hotkey(id).is_err() {
                        stuck.push(new.to_string());
                    }
                    let lost = format!(
                        "The system could not set {}, and {} stopped working. Restart Hoardling and try again.",
                        names.of(new),
                        names.of(old)
                    );
                    return (lost, true);
                }
                Some(_) => {}
                None => {
                    if system.clear_hotkey(id).is_err() {
                        stuck.push(new.to_string());
                    }
                }
            }
        }
        (sentence(&names.of(new), &error), false)
    });
    if result.is_ok() {
        stuck.retain(|keys| keys != new);
    }
    result
}

fn still_held(keys: &str) -> String {
    format!("{keys} is still held by Hoardling. Restart Hoardling to use it.")
}

fn release(
    system: &dyn System,
    names: &Names,
    stuck: &mut Vec<String>,
    entry: &Entry,
) -> Option<Problem> {
    system.clear_hotkey(entry.id).err()?;
    stuck.push(entry.keys.clone());
    Some(Problem {
        target: entry.target.clone(),
        sentence: format!(
            "{} could not be released. Restart Hoardling to free the key.",
            names.of(&entry.keys)
        ),
    })
}

// The text of an `Error` can hold what the system said, so none of it is passed on.
fn sentence(keys: &str, error: &Error) -> String {
    match error {
        Error::Hotkey(_, HotkeyProblem::Taken) => {
            format!("{keys} is already used by another program. Choose another key.")
        }
        Error::Hotkey(_, HotkeyProblem::Reserved) => {
            format!("{keys} is reserved by the system. Choose another key.")
        }
        Error::Hotkey(_, HotkeyProblem::NotAKey) => {
            format!("{keys} cannot be used as a hotkey. Choose another key.")
        }
        Error::Busy | Error::Keys(_) | Error::Os(_) => {
            format!("The system could not set {keys}. Try again or choose another key.")
        }
    }
}

fn used(keys: &str, holder: &Target) -> String {
    format!(
        "{keys} is already used for {}. Choose another key, or remove that one first.",
        describe(holder)
    )
}

fn describe(target: &Target) -> String {
    match target {
        Target::Window => "opening the window".into(),
        Target::Clip(_) => "a clip".into(),
        Target::Group(_) => "a group".into(),
        Target::Command(id) => {
            let (command, which) = id.split_once(':').unwrap_or((id, ""));
            match help::entry(command) {
                Some(entry) if which.is_empty() => format!("the command \"{}\"", entry.label),
                Some(entry) => {
                    let label = entry.label.replace("1, 2 or 3", which);
                    format!("the command \"{label}\"")
                }
                None => "a command".into(),
            }
        }
    }
}

/// The hotkeys that should exist. `stored` holds those of clips and groups.
pub fn wanted(
    settings: &Settings,
    stored: impl IntoIterator<Item = (Target, String)>,
) -> Vec<(Target, String)> {
    let window = (Target::Window, settings.hotkey.clone());
    let commands = settings.command_hotkeys.iter();
    let commands = commands.map(|h| (Target::Command(h.command.clone()), h.keys.clone()));
    std::iter::once(window)
        .chain(commands)
        .chain(stored)
        .collect()
}

/// Whether the app in front has to be watched at all.
pub fn watches(settings: &Settings) -> bool {
    !settings.hotkeys_off_in.is_empty()
}

/// A key press in the recorder.
#[derive(Debug, Clone, Copy, Default)]
pub struct Press<'a> {
    /// The physical key by its W3C name, such as `KeyV`, `Digit1` or `Numpad5`.
    pub code: &'a str,
    /// The virtual key code. Only Windows has one.
    pub virtual_key: Option<u16>,
    /// What the key writes on this layout without any modifier, for a dead key the sign it
    /// carries, or nothing.
    pub typed: &'a str,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// The Windows key, or Command on macOS.
    pub meta: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    /// What the settings hold.
    pub chord: String,
    /// What a person reads.
    pub name: String,
    pub warning: Option<Warning>,
}

/// `None` while only modifiers are down, so the recorder goes on waiting.
pub fn record(press: Press) -> Option<Result<Recorded, String>> {
    let side = press.code.strip_suffix("Left");
    let side = side.or_else(|| press.code.strip_suffix("Right"));
    if side.is_some_and(|m| ["Control", "Shift", "Alt", "Meta", "Super"].contains(&m)) {
        return None;
    }
    Some(chord_of(press))
}

fn chord_of(press: Press) -> Result<Recorded, String> {
    if press.code.starts_with("Media") || press.code.starts_with("AudioVolume") {
        return Err("Media and volume keys cannot be used as a hotkey. Press another key.".into());
    }
    // global-hotkey registers this as the main Enter key, which would then fire too.
    if press.code == "NumpadEnter" && press.virtual_key.is_some() {
        return Err("Windows cannot tell Number pad Enter from Enter. Press another key.".into());
    }
    let key = key_name(press.code, press.virtual_key)
        .ok_or("This key cannot be used as a hotkey. Press another key.")?;
    let held = [
        (press.ctrl, "Ctrl+"),
        (press.alt, "Alt+"),
        (press.shift, "Shift+"),
        (press.meta, "Cmd+"),
    ];
    let mut chord: String = held.iter().filter(|(on, _)| *on).map(|(_, m)| *m).collect();
    chord.push_str(&key);
    let hotkey = global_hotkey(&chord).map_err(|why| format!("{why}."))?;
    let mut typed = press.typed.chars();
    let typed = match (typed.next(), typed.next()) {
        (Some(c), None) => Some(c),
        _ => None,
    };
    let name = name(&hotkey.chord, |_| typed);
    Ok(Recorded {
        chord: hotkey.chord,
        name,
        warning: hotkey.warning,
    })
}

// The punctuation keys: W3C name, the name in the settings and the Windows virtual key.
const PUNCTUATION: [(&str, &str, u16); 11] = [
    ("Semicolon", ";", 0xba),
    ("Equal", "=", 0xbb),
    ("Comma", ",", 0xbc),
    ("Minus", "-", 0xbd),
    ("Period", ".", 0xbe),
    ("Slash", "/", 0xbf),
    ("Backquote", "`", 0xc0),
    ("BracketLeft", "[", 0xdb),
    ("Backslash", "\\", 0xdc),
    ("BracketRight", "]", 0xdd),
    ("Quote", "'", 0xde),
];

// The name the settings use, which is what gets registered. Windows registers by virtual key,
// which moves with the layout for the keys that write. macOS registers by the place of the key.
fn key_name(code: &str, virtual_key: Option<u16>) -> Option<String> {
    let punctuation = PUNCTUATION.iter().find(|(known, ..)| *known == code);
    let letter_or_digit = code
        .strip_prefix("Key")
        .or_else(|| code.strip_prefix("Digit"));
    let writes = punctuation.is_some() || letter_or_digit.is_some() || code == "IntlBackslash";
    if let Some(vk) = virtual_key
        && writes
    {
        return match u8::try_from(vk) {
            Ok(c @ (b'0'..=b'9' | b'A'..=b'Z')) => Some(char::from(c).to_string()),
            _ => PUNCTUATION
                .iter()
                .find(|(.., known)| *known == vk)
                .map(|(_, name, _)| name.to_string()),
        };
    }
    if let Some((_, name, _)) = punctuation {
        return Some(name.to_string());
    }
    let name = if let Some(plain) = letter_or_digit {
        plain.to_string()
    } else if let Some(pad) = code.strip_prefix("Numpad") {
        format!("Num{}", pad.to_lowercase())
    } else if let Some(arrow) = code.strip_prefix("Arrow") {
        arrow.to_string()
    } else if ["", "Unidentified", "IntlBackslash"].contains(&code) {
        return None;
    } else {
        code.to_string()
    };
    Some(name)
}

/// What a person reads for keys as the settings hold them. `printed` is asked for the sign on a
/// letter or punctuation key, by the name it is stored by, such as `Y` or `;`.
pub fn name(chord: &str, printed: impl Fn(&str) -> Option<char>) -> String {
    let mac = cfg!(target_os = "macos");
    let parts = chord.split('+').map(|part| match part {
        "Ctrl" if mac => "Control".to_string(),
        "Alt" if mac => "Option".to_string(),
        "Cmd" if mac => "Command".to_string(),
        "Cmd" => "Win".to_string(),
        "Numadd" => "Number pad +".to_string(),
        "Numdecimal" => "Number pad .".to_string(),
        "Numdivide" => "Number pad /".to_string(),
        "Numenter" => "Number pad Enter".to_string(),
        "Nummultiply" => "Number pad *".to_string(),
        "Numsubtract" => "Number pad -".to_string(),
        "Pageup" | "PageUp" => "Page Up".to_string(),
        "Pagedown" | "PageDown" => "Page Down".to_string(),
        "Printscreen" => "Print Screen".to_string(),
        "Scrolllock" => "Scroll Lock".to_string(),
        other => match other.strip_prefix("Num") {
            Some(digit) => format!("Number pad {digit}"),
            None => other.to_string(),
        },
    });
    let mut name = parts.collect::<Vec<_>>().join("+");
    let key = chord.rsplit('+').next().unwrap_or("");
    // A digit key is known by its digit, also where it writes a sign without Shift.
    if key.len() == 1
        && !key.starts_with(|k: char| k.is_ascii_digit())
        && let Some(c) = printed(key)
        && !c.is_control()
        && !c.is_whitespace()
    {
        let mut upper = c.to_uppercase();
        let shown = match (upper.next(), upper.next()) {
            (Some(upper), None) => upper,
            _ => c,
        };
        name.pop();
        name.push(shown);
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::CommandHotkey;
    use std::cell::{Cell, RefCell};
    use std::collections::{BTreeMap, BTreeSet};

    // Keeps its books the way shell.rs does, on top of what the system holds.
    #[derive(Default)]
    struct Fake {
        /// Keys by id, and whether the shell believes it holds them.
        kept: RefCell<BTreeMap<u32, (String, bool)>>,
        /// What the system holds, which is what reaches us when pressed.
        system: RefCell<BTreeSet<String>>,
        /// Keys that somebody else has.
        others: RefCell<BTreeMap<String, HotkeyProblem>>,
        /// The next release by the system fails.
        stuck: Cell<bool>,
    }

    impl Fake {
        fn holds(&self) -> Vec<String> {
            self.system.borrow().iter().cloned().collect()
        }

        fn id_of(&self, keys: &str) -> u32 {
            let kept = self.kept.borrow();
            *kept.iter().find(|(_, (k, _))| k == keys).unwrap().0
        }

        fn refuse(&self, keys: &str, why: HotkeyProblem) {
            self.others.borrow_mut().insert(keys.into(), why);
        }

        fn register(&self, keys: &str) -> Result<(), Error> {
            if let Some(why) = self.others.borrow().get(keys) {
                return Err(Error::Hotkey(keys.into(), *why));
            }
            if !self.system.borrow_mut().insert(keys.into()) {
                return Err(Error::Hotkey(keys.into(), HotkeyProblem::Taken));
            }
            Ok(())
        }

        fn release(&self, (keys, held): (String, bool)) -> Result<(), Error> {
            if !held {
                return Ok(());
            }
            if self.stuck.replace(false) {
                return Err(Error::Os("secret system text".into()));
            }
            self.system.borrow_mut().remove(&keys);
            Ok(())
        }

        fn renew(&self, id: u32, keys: &str) -> Result<(), Error> {
            self.system.borrow_mut().remove(keys);
            let result = self.register(keys);
            let key = (keys.to_string(), result.is_ok());
            self.kept.borrow_mut().insert(id, key);
            result
        }

        fn register_again(&self) -> Vec<(u32, Error)> {
            let kept = self.kept.borrow().clone();
            let again = kept.into_iter();
            again
                .filter_map(|(id, (keys, _))| Some((id, self.renew(id, &keys).err()?)))
                .collect()
        }
    }

    impl System for Fake {
        fn set_hotkey(&self, id: u32, keys: &str) -> Result<(), Error> {
            let kept = self.kept.borrow();
            let owner = kept.iter().find(|(_, (k, _))| k == keys).map(|(id, _)| *id);
            drop(kept);
            match owner {
                Some(owner) if owner == id => return self.renew(id, keys),
                Some(_) => return Err(Error::Hotkey(keys.into(), HotkeyProblem::Taken)),
                None => {}
            }
            self.register(keys)?;
            let old = self.kept.borrow_mut().insert(id, (keys.into(), true));
            old.map_or(Ok(()), |old| self.release(old))
        }

        fn clear_hotkey(&self, id: u32) -> Result<(), Error> {
            let old = self.kept.borrow_mut().remove(&id);
            old.map_or(Ok(()), |old| self.release(old))
        }
    }

    fn command(id: &str) -> Target {
        Target::Command(id.into())
    }

    fn list(items: &[(Target, &str)]) -> Vec<(Target, String)> {
        let items = items.iter();
        items.map(|(t, k)| (t.clone(), k.to_string())).collect()
    }

    #[test]
    fn the_table_is_filled_from_the_settings_and_what_is_stored() {
        let settings = Settings {
            command_hotkeys: vec![CommandHotkey {
                command: "buffer-copy:2".into(),
                keys: "Ctrl+2".into(),
            }],
            ..Settings::default()
        };
        let stored = list(&[
            (Target::Clip(ClipId(4)), "Ctrl+F1"),
            (Target::Group(4), "Ctrl+F2"),
        ]);
        let (system, mut table) = (Fake::default(), Hotkeys::default());
        assert_eq!(table.fill(&system, &wanted(&settings, stored)), []);
        assert_eq!(
            system.holds(),
            ["Alt+Shift+V", "Ctrl+2", "Ctrl+F1", "Ctrl+F2"]
        );
        for (id, (keys, _)) in system.kept.borrow().iter() {
            let target = table.target(*id).unwrap();
            assert_eq!(table.keys(target), Some(keys.as_str()));
        }
        assert_eq!(table.target(9999), None);
    }

    #[test]
    fn taken_hotkey_names_the_reason() {
        let (system, mut table) = (Fake::default(), Hotkeys::default());
        for (why, words) in [
            (HotkeyProblem::Taken, "another program"),
            (HotkeyProblem::Reserved, "reserved by the system"),
            (HotkeyProblem::NotAKey, "cannot be used"),
        ] {
            system.refuse("Ctrl+F5", why);
            let refusal = table.set(&system, Target::Window, "Ctrl+F5").unwrap_err();
            assert!(refusal.sentence.contains(words), "{}", refusal.sentence);
            assert_eq!(refusal.holder, None);
        }
        let not_a_key = table.set(&system, Target::Window, "Shift+A").unwrap_err();
        assert!(not_a_key.sentence.ends_with('.'));
    }

    #[test]
    fn new_hotkey_works_without_a_restart() {
        let (system, mut table) = (Fake::default(), Hotkeys::default());
        table.set(&system, command("pause"), "Ctrl+F5").unwrap();
        let id = system.id_of("Ctrl+F5");
        let set = table.set(&system, command("pause"), "ctrl+f6").unwrap();
        assert_eq!(set.chord, "Ctrl+F6");
        assert_eq!(system.holds(), ["Ctrl+F6"]);
        assert_eq!(table.target(id), Some(&command("pause")), "the id stays");
        assert_eq!(table.remove(&system, &command("pause")), None);
        assert!(system.holds().is_empty());
        assert_eq!(table.target(id), None);
    }

    #[test]
    fn failed_change_keeps_the_old_hotkey() {
        let (system, mut table) = (Fake::default(), Hotkeys::default());
        table.set(&system, Target::Window, "Ctrl+F5").unwrap();
        system.refuse("Ctrl+F6", HotkeyProblem::Taken);
        table.set(&system, Target::Window, "Ctrl+F6").unwrap_err();
        assert_eq!(system.holds(), ["Ctrl+F5"]);
        assert_eq!(table.keys(&Target::Window), Some("Ctrl+F5"));

        let found = table.fill(&system, &list(&[(Target::Window, "Ctrl+F6")]));
        assert_eq!(found.len(), 1);
        assert_eq!(system.holds(), ["Ctrl+F5"]);
    }

    #[test]
    fn a_key_the_system_will_not_let_go_of_is_said_to_be_lost() {
        let (system, mut table) = (Fake::default(), Hotkeys::default());
        table.set(&system, Target::Window, "Ctrl+F5").unwrap();
        // The new keys are taken, the old ones stay with the system and cannot be asked for again.
        system.stuck.set(true);
        let refusal = table.set(&system, Target::Window, "Ctrl+F7").unwrap_err();
        assert!(!refusal.sentence.contains("secret"));
        assert!(refusal.sentence.contains("Restart"), "{}", refusal.sentence);
        assert_eq!(system.holds(), ["Ctrl+F5"], "the new keys are let go of");
        assert_eq!(table.keys(&Target::Window), Some("Ctrl+F5"));
        let lost = table.problems();
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].sentence, refusal.sentence);
        // Asking again is refused, and the reason is still that we have it ourselves.
        let all = list(&[(Target::Window, "Ctrl+F5")]);
        for _ in 0..2 {
            let found = table.fill(&system, &all);
            assert!(found[0].sentence.contains("Restart"), "{found:?}");
        }
    }

    #[test]
    fn a_key_that_could_not_be_released_asks_for_a_restart() {
        let (system, mut table) = (Fake::default(), Hotkeys::default());
        table.set(&system, Target::Window, "Ctrl+F5").unwrap();
        system.stuck.set(true);
        assert_eq!(table.app_in_front(&system, true).len(), 1);
        let back = table.app_in_front(&system, false);
        assert!(back[0].sentence.contains("Restart"), "{back:?}");
        // Once the system gives it, it is like any other key again.
        system.system.borrow_mut().clear();
        let all = list(&[(Target::Window, "Ctrl+F5")]);
        assert_eq!(table.fill(&system, &all), []);
        system.system.borrow_mut().clear();
        system.refuse("Ctrl+F5", HotkeyProblem::Taken);
        let taken = table.set(&system, Target::Window, "Ctrl+F5").unwrap_err();
        assert!(!taken.sentence.contains("Restart"), "{}", taken.sentence);
    }

    #[test]
    fn a_stuck_key_does_not_cost_another_target_its_working_one() {
        let (system, mut table) = (Fake::default(), Hotkeys::default());
        table.set(&system, Target::Window, "Ctrl+F5").unwrap();
        table.set(&system, command("pause"), "Ctrl+F6").unwrap();
        system.stuck.set(true);
        table.remove(&system, &Target::Window).unwrap();

        table.set(&system, command("pause"), "Ctrl+F5").unwrap_err();
        assert_eq!(table.problems(), []);
        let all = list(&[(command("pause"), "Ctrl+F5")]);
        for _ in 0..2 {
            assert_eq!(table.fill(&system, &all).len(), 1);
            assert!(system.kept.borrow().values().any(|(k, _)| k == "Ctrl+F6"));
        }
    }

    #[test]
    fn the_same_keys_refused_on_renewal_are_shown_and_tried_again() {
        let (system, mut table) = (Fake::default(), Hotkeys::default());
        table.set(&system, Target::Window, "Ctrl+F5").unwrap();
        system.system.borrow_mut().clear();
        system.refuse("Ctrl+F5", HotkeyProblem::Taken);
        table.set(&system, Target::Window, "Ctrl+F5").unwrap_err();
        assert_eq!(table.problems().len(), 1);
        assert_eq!(system.register_again().len(), 1, "the shell keeps it");
        system.others.borrow_mut().clear();
        let all = list(&[(Target::Window, "Ctrl+F5")]);
        assert_eq!(table.fill(&system, &all), []);
        assert_eq!(table.problems(), []);
        assert_eq!(system.holds(), ["Ctrl+F5"]);
    }

    #[test]
    fn a_replaced_key_that_was_waiting_does_not_come_back() {
        let (system, mut table) = (Fake::default(), Hotkeys::default());
        table.set(&system, Target::Window, "Ctrl+F5").unwrap();
        let id = system.id_of("Ctrl+F5");
        system.system.borrow_mut().clear();
        system.refuse("Ctrl+F5", HotkeyProblem::Taken);
        for (_, error) in system.register_again() {
            table.refused(id, &error);
        }
        system.refuse("Ctrl+F6", HotkeyProblem::Taken);
        table.fill(&system, &list(&[(Target::Window, "Ctrl+F6")]));
        system.others.borrow_mut().remove("Ctrl+F5");
        system.register_again();
        assert!(system.holds().is_empty(), "{:?}", system.holds());
    }

    #[test]
    fn a_hotkey_removed_while_off_stays_gone() {
        let (system, mut table) = (Fake::default(), Hotkeys::default());
        table.set(&system, command("pause"), "Ctrl+F5").unwrap();
        table.app_in_front(&system, true);
        assert_eq!(table.remove(&system, &command("pause")), None);
        table.app_in_front(&system, false);
        assert!(system.holds().is_empty());
        assert!(system.kept.borrow().is_empty());
    }

    #[test]
    fn same_key_twice_is_refused() {
        let (system, mut table) = (Fake::default(), Hotkeys::default());
        let holders = [
            (Target::Window, "opening the window"),
            (Target::Clip(ClipId(1)), "a clip"),
            (Target::Group(1), "a group"),
            (command("buffer-paste:3"), "Paste from buffer 3\""),
            (command("pause"), "the command"),
            (command("from-a-newer-version"), "a command"),
        ];
        for (n, (target, words)) in holders.into_iter().enumerate() {
            let keys = format!("Ctrl+F{}", n + 1);
            table.set(&system, target.clone(), &keys).unwrap();
            let other = Target::Clip(ClipId(99));
            let refusal = table.set(&system, other, &keys).unwrap_err();
            assert!(refusal.sentence.contains(words), "{}", refusal.sentence);
            assert!(refusal.sentence.contains("Choose another key"));
            assert_eq!(refusal.holder, Some(target.clone()));
            table.set(&system, target, &keys).unwrap();
        }
        let mut table = Hotkeys::default();
        let system = Fake::default();
        let found = table.fill(
            &system,
            &list(&[
                (Target::Window, "Ctrl+F1"),
                (command("pause"), "ctrl+f1"),
                (command("settings"), "Ctrl+F2"),
                (command("settings"), "Ctrl+F3"),
            ]),
        );
        let named: Vec<&Target> = found.iter().map(|p| &p.target).collect();
        assert_eq!(named, [&command("pause"), &command("settings")]);
        assert_eq!(system.holds(), ["Ctrl+F1", "Ctrl+F2"]);
    }

    #[test]
    fn filling_again_can_swap_and_drop_keys() {
        let (system, mut table) = (Fake::default(), Hotkeys::default());
        let a = Target::Clip(ClipId(1));
        let b = Target::Clip(ClipId(2));
        table.fill(
            &system,
            &list(&[(a.clone(), "Ctrl+F1"), (b.clone(), "Ctrl+F2")]),
        );
        let swapped = list(&[(a.clone(), "Ctrl+F2"), (b.clone(), "Ctrl+F1")]);
        assert_eq!(table.fill(&system, &swapped), []);
        assert_eq!(table.keys(&a), Some("Ctrl+F2"));
        assert_eq!(table.keys(&b), Some("Ctrl+F1"));
        table.fill(&system, &list(&[(b, "Ctrl+F1")]));
        assert_eq!(system.holds(), ["Ctrl+F1"]);
    }

    #[test]
    fn a_hotkey_refused_at_the_start_is_shown_and_tried_again() {
        let (system, mut table) = (Fake::default(), Hotkeys::default());
        system.refuse("Ctrl+F1", HotkeyProblem::Taken);
        let all = list(&[(Target::Window, "Ctrl+F1")]);
        let found = table.fill(&system, &all);
        assert_eq!(table.problems(), found);
        assert_eq!(found.len(), 1);
        // The key stays spoken for.
        let other = table.set(&system, command("pause"), "Ctrl+F1").unwrap_err();
        assert_eq!(other.holder, Some(Target::Window));
        system.others.borrow_mut().clear();
        assert_eq!(table.fill(&system, &all), []);
        assert_eq!(table.problems(), []);

        let id = system.id_of("Ctrl+F1");
        let error = Error::Hotkey("Ctrl+F1".into(), HotkeyProblem::Taken);
        let lost = table.refused(id, &error).unwrap();
        assert_eq!(table.problems(), [lost]);
        assert_eq!(table.fill(&system, &all), []);
        assert_eq!(table.problems(), []);
        // The shell keeps a key it did not get back, so it has to be let go of too.
        table.refused(id, &error);
        table.remove(&system, &Target::Window);
        assert!(system.holds().is_empty());
    }

    #[test]
    fn a_rejected_entry_stays_in_the_status() {
        let (system, mut table) = (Fake::default(), Hotkeys::default());
        let all = list(&[(Target::Window, "Ctrl+F1"), (command("pause"), "Ctrl+F1")]);
        let found = table.fill(&system, &all);
        assert_eq!(table.problems(), found);
        table.set(&system, command("settings"), "Ctrl+F2").unwrap();
        assert_eq!(table.problems(), found);
        table.set(&system, command("pause"), "Ctrl+F3").unwrap();
        assert_eq!(table.problems(), []);

        table.fill(&system, &all);
        table.remove(&system, &command("pause"));
        assert_eq!(table.problems(), []);

        table.fill(&system, &all);
        assert_eq!(table.fill(&system, &all[..1]), []);
        assert_eq!(table.problems(), []);
    }

    #[test]
    fn a_rejected_text_keeps_the_working_key() {
        let (system, mut table) = (Fake::default(), Hotkeys::default());
        let pause = command("pause");
        table.fill(&system, &list(&[(pause.clone(), "Ctrl+F1")]));
        for rejected in [
            list(&[(pause.clone(), "Shift+A")]),
            list(&[(Target::Window, "Ctrl+F2"), (pause.clone(), "Ctrl+F2")]),
        ] {
            let found = table.fill(&system, &rejected);
            assert_eq!(table.problems(), found);
            assert_eq!(table.keys(&pause), Some("Ctrl+F1"));
            assert!(system.holds().contains(&"Ctrl+F1".to_string()));
        }
        // Unless an earlier entry now has that key.
        let taken = list(&[(Target::Window, "Ctrl+F1"), (pause.clone(), "Shift+A")]);
        table.fill(&system, &taken);
        assert_eq!(table.keys(&pause), None);
        assert_eq!(system.holds(), ["Ctrl+F1"]);
    }

    #[test]
    fn hotkeys_stop_and_return_with_the_app_in_front() {
        let mut settings = Settings::default();
        assert!(!watches(&settings));
        settings.hotkeys_off_in = vec!["mstsc.exe".into()];
        assert!(watches(&settings));

        let (system, mut table) = (Fake::default(), Hotkeys::default());
        let all = list(&[(Target::Window, "Ctrl+F1"), (command("pause"), "Ctrl+F2")]);
        table.fill(&system, &all);
        assert_eq!(table.app_in_front(&system, false), []);
        assert_eq!(table.app_in_front(&system, true), []);
        assert!(system.holds().is_empty());
        // Changes made meanwhile wait.
        table.set(&system, command("pause"), "Ctrl+F3").unwrap();
        table.fill(
            &system,
            &list(&[(Target::Window, "Ctrl+F1"), (command("pause"), "Ctrl+F4")]),
        );
        assert!(system.holds().is_empty());
        system.refuse("Ctrl+F1", HotkeyProblem::Taken);
        let found = table.app_in_front(&system, false);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].target, Target::Window);
        assert_eq!(system.holds(), ["Ctrl+F4"]);
    }

    fn press(code: &str) -> Press<'_> {
        Press {
            code,
            ctrl: true,
            ..Press::default()
        }
    }

    fn recorded(press: Press) -> Recorded {
        record(press).unwrap().unwrap()
    }

    #[test]
    fn other_layout_keeps_the_key() {
        // German: the key where US has Y is labelled Z, and Windows calls it Z.
        let windows = recorded(Press {
            virtual_key: Some(0x5a),
            typed: "z",
            ..press("KeyY")
        });
        assert_eq!(windows.chord, "Ctrl+Z");
        // macOS goes by the place of the key and shows what is on it.
        let mac = recorded(Press {
            typed: "z",
            ..press("KeyY")
        });
        assert_eq!(mac.chord, "Ctrl+Y");
        assert!(mac.name.ends_with("+Z"), "{}", mac.name);
        let umlaut = recorded(Press {
            virtual_key: Some(0xc0),
            typed: "ö",
            ..press("Semicolon")
        });
        assert_eq!(umlaut.chord, "Ctrl+`");
        assert!(umlaut.name.ends_with("+Ö"), "{}", umlaut.name);
        // French: the digit keys write signs without Shift.
        let digit = recorded(Press {
            virtual_key: Some(0x31),
            typed: "&",
            ..press("Digit1")
        });
        assert_eq!(digit.chord, "Ctrl+1");
        assert!(digit.name.ends_with("+1"), "{}", digit.name);
        let odd = Press {
            virtual_key: Some(0xe2),
            ..press("IntlBackslash")
        };
        assert!(record(odd).unwrap().is_err());
    }

    #[test]
    fn f13_and_altgr_are_named() {
        for n in 13..=24 {
            let found = recorded(Press {
                ctrl: false,
                ..press(&format!("F{n}"))
            });
            assert_eq!(
                (found.chord, found.name),
                (format!("F{n}"), format!("F{n}"))
            );
        }
        let pad = recorded(press("Numpad5"));
        assert_eq!(pad.chord, "Ctrl+Num5");
        assert!(pad.name.ends_with("+Number pad 5"), "{}", pad.name);
        assert!(recorded(press("NumpadAdd")).name.ends_with("Number pad +"));
        assert!(recorded(press("PageDown")).name.ends_with("Page Down"));
        let altgr = recorded(Press {
            alt: true,
            typed: "q",
            ..press("KeyQ")
        });
        let warned = altgr.warning == Some(Warning::AltGr);
        assert_eq!(warned, !cfg!(target_os = "macos"));
        assert!(BOTH_SIDES.contains("left") && BOTH_SIDES.contains("right"));
        assert_eq!(BOTH_SIDES.contains("AltGr"), !cfg!(target_os = "macos"));
    }

    #[test]
    fn a_stored_key_reads_as_it_is_printed() {
        // German on macOS: the key in the US place of Y says Z.
        let german = |key: &str| (key == "Y").then_some('z');
        assert!(name("Ctrl+Y", german).ends_with("+Z"));
        assert!(name("Ctrl+Y", |_| None).ends_with("+Y"));
        assert!(name("Ctrl+1", |_| Some('&')).ends_with("+1"));
        assert!(name("Ctrl+F5", |_| Some('x')).ends_with("+F5"));

        let (system, mut table) = (Fake::default(), Hotkeys::new(german));
        table.set(&system, Target::Window, "Ctrl+Y").unwrap();
        let used = table.set(&system, command("pause"), "Ctrl+Y").unwrap_err();
        assert!(used.sentence.contains("+Z "), "{}", used.sentence);
        system.refuse("Ctrl+Shift+Y", HotkeyProblem::Taken);
        let taken = table
            .set(&system, Target::Window, "Ctrl+Shift+Y")
            .unwrap_err();
        assert!(taken.sentence.contains("+Z "), "{}", taken.sentence);
    }

    #[test]
    fn a_dead_key_shows_its_sign() {
        let dead = recorded(Press {
            typed: "´",
            ..press("Equal")
        });
        assert!(dead.name.ends_with("+´"), "{}", dead.name);
    }

    #[test]
    fn windows_cannot_tell_the_two_enter_keys_apart() {
        let pad = Press {
            virtual_key: Some(0x0d),
            ..press("NumpadEnter")
        };
        assert!(record(pad).unwrap().is_err());
        // Without a virtual key it is a Mac, unless this test runs on Windows.
        let other = record(press("NumpadEnter")).unwrap();
        assert_eq!(other.is_err(), cfg!(windows));
    }

    #[test]
    fn keys_that_cannot_be_used_are_said_so() {
        for code in [
            "KeyA",
            "MediaPlayPause",
            "AudioVolumeUp",
            "NumLock",
            "ContextMenu",
            "Unidentified",
        ] {
            let mut press = press(code);
            press.ctrl = code != "KeyA";
            let sentence = record(press).unwrap().unwrap_err();
            assert!(sentence.ends_with('.'), "{code}: {sentence}");
        }
        for code in [
            "ControlLeft",
            "ShiftRight",
            "AltRight",
            "MetaLeft",
            "SuperLeft",
        ] {
            assert_eq!(record(press(code)), None, "{code}");
        }
    }

    #[test]
    fn the_system_reads_every_recorded_key() {
        let mut codes: Vec<String> = [
            "Backquote",
            "Backslash",
            "BracketLeft",
            "BracketRight",
            "Comma",
            "Equal",
            "Minus",
            "Period",
            "Quote",
            "Semicolon",
            "Slash",
            "Backspace",
            "Delete",
            "ArrowDown",
            "ArrowLeft",
            "ArrowRight",
            "ArrowUp",
            "End",
            "Enter",
            "Escape",
            "Home",
            "Insert",
            "PageDown",
            "PageUp",
            "Pause",
            "PrintScreen",
            "ScrollLock",
            "Space",
            "Tab",
            "NumpadAdd",
            "NumpadDecimal",
            "NumpadDivide",
            "NumpadEnter",
            "NumpadMultiply",
            "NumpadSubtract",
        ]
        .map(String::from)
        .into();
        codes.extend(('A'..='Z').map(|c| format!("Key{c}")));
        codes.extend((0..10).flat_map(|n| [format!("Digit{n}"), format!("Numpad{n}")]));
        codes.extend((1..=24).map(|n| format!("F{n}")));
        if cfg!(windows) {
            codes.retain(|code| code != "NumpadEnter");
        }
        for code in codes {
            let found = recorded(Press {
                shift: true,
                meta: true,
                ..press(&code)
            });
            let read: Result<global_hotkey::hotkey::HotKey, _> = found.chord.parse();
            assert!(read.is_ok(), "{code} gave {}", found.chord);
        }
    }
}
