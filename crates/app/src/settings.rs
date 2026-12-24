use crate::help::{self, Control};
use crate::keymap::{Keymap, global_hotkey};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, InlineTable, Item, Table, TableLike, Value};

const FILE: &str = "settings.toml";
const MAX_BACKUPS: u32 = 99;
const MOST_BACKUPS: u32 = 100;

// What must not be recorded or shown. Recording waits when one of these could not be read whole.
const PRIVACY: [&str; 7] = [
    "skip_apps",
    "only_apps",
    "skip_windows",
    "skip_pages",
    "skip_patterns",
    "app_formats",
    "hide_text",
];

/// A value that can stand in the settings file.
pub(crate) trait Stored {
    fn value(&self) -> Value;
    /// Takes over what can be read, and adds a sentence for each part that cannot.
    /// `name` says where the value stands.
    fn read(&mut self, name: &str, value: &Value, problems: &mut Vec<String>);
}

fn take<T>(slot: &mut T, found: Option<T>, problems: &mut Vec<String>, problem: String) {
    match found {
        Some(value) => *slot = value,
        None => problems.push(problem),
    }
}

impl Stored for bool {
    fn value(&self) -> Value {
        Value::from(*self)
    }

    fn read(&mut self, name: &str, value: &Value, problems: &mut Vec<String>) {
        let problem = format!("{name} must be true or false");
        take(self, value.as_bool(), problems, problem);
    }
}

impl Stored for u32 {
    fn value(&self) -> Value {
        Value::from(i64::from(*self))
    }

    fn read(&mut self, name: &str, value: &Value, problems: &mut Vec<String>) {
        let problem = format!("{name} must be a whole number");
        take(self, number(value), problems, problem);
    }
}

// TOML has no null, so 0 stands for "no limit" and an empty text for "not set".
impl Stored for Option<u32> {
    fn value(&self) -> Value {
        self.unwrap_or(0).value()
    }

    fn read(&mut self, name: &str, value: &Value, problems: &mut Vec<String>) {
        let found = number(value).map(|n| (n > 0).then_some(n));
        let problem = format!("{name} must be a whole number, or 0 for no limit");
        take(self, found, problems, problem);
    }
}

impl Stored for String {
    fn value(&self) -> Value {
        Value::from(self.as_str())
    }

    fn read(&mut self, name: &str, value: &Value, problems: &mut Vec<String>) {
        let found = value.as_str().map(str::to_string);
        take(self, found, problems, format!("{name} must be text"));
    }
}

impl Stored for Option<String> {
    fn value(&self) -> Value {
        Value::from(self.as_deref().unwrap_or(""))
    }

    fn read(&mut self, name: &str, value: &Value, problems: &mut Vec<String>) {
        let found = value
            .as_str()
            .map(|text| (!text.is_empty()).then(|| text.to_string()));
        take(self, found, problems, format!("{name} must be text"));
    }
}

impl<T: Stored + Default> Stored for Vec<T> {
    fn value(&self) -> Value {
        Value::Array(self.iter().map(Stored::value).collect())
    }

    // One bad entry must not switch off the others: they may keep passwords out.
    fn read(&mut self, name: &str, value: &Value, problems: &mut Vec<String>) {
        let entries = match value.as_array() {
            Some(array) => array.iter().collect(),
            None => vec![value],
        };
        self.clear();
        for (i, entry) in entries.into_iter().enumerate() {
            let before = problems.len();
            let mut one = T::default();
            one.read(&format!("{name}[{}]", i + 1), entry, problems);
            if problems.len() == before {
                self.push(one);
            }
        }
    }
}

/// A struct whose fields are the keys of a table.
trait Parts {
    const KEYS: &'static [&'static str];
    /// Keys without which the table means nothing.
    const NEEDED: &'static [&'static str];
    fn part(&self, key: &str) -> Option<&dyn Stored>;
    fn part_mut(&mut self, key: &str) -> Option<&mut dyn Stored>;
}

fn table_of<T: Parts>(parts: &T) -> InlineTable {
    let values = T::KEYS.iter().filter_map(|&key| {
        let part = parts.part(key)?;
        Some((key, part.value()))
    });
    values.collect()
}

impl<T: Parts> Stored for T {
    fn value(&self) -> Value {
        Value::InlineTable(table_of(self))
    }

    fn read(&mut self, name: &str, value: &Value, problems: &mut Vec<String>) {
        let Some(table) = value.as_inline_table() else {
            problems.push(format!("{name} must be a table"));
            return;
        };
        for key in T::KEYS {
            if let (Some(value), Some(part)) = (table.get(key), self.part_mut(key)) {
                part.read(&format!("{name}.{key}"), value, problems);
            }
        }
        for (key, _) in table {
            if !T::KEYS.contains(&key) {
                problems.push(format!("{name}.{key} is not known"));
            }
        }
        for key in T::NEEDED {
            let empty = match self.part(key).map(Stored::value) {
                Some(Value::String(text)) => text.value().is_empty(),
                Some(Value::Array(list)) => list.is_empty(),
                _ => false,
            };
            if empty {
                problems.push(format!("{name} needs {key}"));
            }
        }
    }
}

macro_rules! choices {
    ($($name:ident { $($variant:ident = $text:literal),+ $(,)? })+) => {$(
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name {
            $($variant),+
        }

        impl $name {
            pub const NAMES: &'static [&'static str] = &[$($text),+];

            pub fn name(self) -> &'static str {
                match self {
                    $($name::$variant => $text),+
                }
            }
        }

        impl Stored for $name {
            fn value(&self) -> Value {
                Value::from(self.name())
            }

            fn read(&mut self, name: &str, value: &Value, problems: &mut Vec<String>) {
                let found = match value.as_str() {
                    $(Some($text) => Some($name::$variant),)+
                    _ => None,
                };
                let problem = format!("{name} must be one of {}", Self::NAMES.join(", "));
                take(self, found, problems, problem);
            }
        }
    )+};
}

// Where a choice is a command, its name is the id of that command.
choices! {
    Theme { System = "system", Light = "light", Dark = "dark" }
    HotkeyAgain { Close = "close", Next = "next" }
    OpenAt { Caret = "caret", Pointer = "pointer", Centre = "centre", Last = "last" }
    OpenOn { Newest = "newest", Last = "last" }
    EnterDoes {
        Paste = "paste",
        PastePlain = "paste-plain",
        PasteEnter = "paste-enter",
        CopyOnly = "copy-only",
    }
    ClickDoes { Select = "select", CopyOnly = "copy-only", Paste = "paste" }
    DoubleClickDoes { CopyOnly = "copy-only", Paste = "paste" }
    Every { Off = "off", Day = "day", Week = "week" }
}

macro_rules! parts {
    ($(
        $(#[$about:meta])*
        $name:ident needs [$($needed:ident),*] {
            $($(#[$note:meta])* $field:ident: $type:ty = $default:expr,)+
        }
    )+) => {$(
        $(#[$about])*
        #[derive(Debug, Clone, PartialEq)]
        pub struct $name {
            $($(#[$note])* pub $field: $type,)+
        }

        impl Default for $name {
            fn default() -> Self {
                $name { $($field: $default,)+ }
            }
        }

        impl Parts for $name {
            const KEYS: &'static [&'static str] = &[$(stringify!($field)),+];
            const NEEDED: &'static [&'static str] = &[$(stringify!($needed)),*];

            fn part(&self, key: &str) -> Option<&dyn Stored> {
                match key {
                    $(stringify!($field) => Some(&self.$field),)+
                    _ => None,
                }
            }

            fn part_mut(&mut self, key: &str) -> Option<&mut dyn Stored> {
                match key {
                    $(stringify!($field) => Some(&mut self.$field),)+
                    _ => None,
                }
            }
        }
    )+};
}

parts! {
    /// Text that is not recorded. Without an app it counts everywhere.
    PatternRule needs [pattern] {
        pattern: String = String::new(),
        app: Option<String> = None,
    }

    /// Which formats of a copy are read. An empty `keep` stands for all of them.
    AppFormats needs [app] {
        app: String = String::new(),
        keep: Vec<String> = Vec::new(),
        skip: Vec<String> = Vec::new(),
    }

    FileRule needs [group] {
        app: Option<String> = None,
        pattern: Option<String> = None,
        /// Names from the top level down.
        group: Vec<String> = Vec::new(),
    }

    CleanReplace needs [pattern] {
        pattern: String = String::new(),
        replace: String = String::new(),
        app: Option<String> = None,
    }

    /// Keystrokes to send one after another. An empty list stands for the usual keys.
    AppKeystrokes needs [app] {
        app: String = String::new(),
        copy: Vec<String> = Vec::new(),
        paste: Vec<String> = Vec::new(),
    }

    CommandHotkey needs [command, keys] {
        command: String = String::new(),
        keys: String = String::new(),
    }

    Program needs [name, path] {
        name: String = String::new(),
        path: String = String::new(),
        args: Vec<String> = Vec::new(),
    }

    /// The steps are ids of text tools, without `text-` in front.
    TextChain needs [name, steps] {
        name: String = String::new(),
        steps: Vec<String> = Vec::new(),
    }

    /// Paths of programs. `None` stands for the one the system would open.
    OutsideEditor needs [] {
        text: Option<String> = None,
        image: Option<String> = None,
    }

    /// Ages in days.
    KindLimits needs [] {
        image: Option<u32> = None,
        files: Option<u32> = None,
        other: Option<u32> = None,
    }

    ScheduledBackup needs [] {
        every: Every = Every::Off,
        folder: String = String::new(),
        /// How many of the newest backups stay, from 1 to 100.
        keep: u32 = 5,
    }

    /// The key in the file is the name of the field. The id is the same with hyphens.
    Settings needs [] {
        hotkey: String = "Alt+Shift+V".to_string(),
        hotkey_again: HotkeyAgain = HotkeyAgain::Close,
        open_at: OpenAt = OpenAt::Caret,
        open_on: OpenOn = OpenOn::Newest,
        stay_open: bool = false,
        on_top: bool = true,
        enter_does: EnterDoes = EnterDoes::Paste,
        click_does: ClickDoes = ClickDoes::Select,
        double_click_does: DoubleClickDoes = DoubleClickDoes::Paste,
        /// Lines per clip.
        row_height: u32 = 1,
        /// Percent of the window.
        preview_width: u32 = 60,
        fixed_width: bool = false,
        theme: Theme = Theme::System,
        /// `None` stands for the built-in colours.
        theme_file: Option<String> = None,
        /// A language code, or "system".
        language: String = "system".to_string(),

        /// Group names from the top level down. Empty while new clips go into no group.
        active_group: Vec<String> = Vec::new(),
        paste_separator: String = "\n".to_string(),
        /// Milliseconds.
        type_delay: u32 = 10,
        plain_by_default: bool = false,
        paste_moves_up: bool = true,
        /// Milliseconds, on top of the usual wait.
        paste_delay: u32 = 0,
        app_keystrokes: Vec<AppKeystrokes> = Vec::new(),
        text_chain: Vec<TextChain> = Vec::new(),
        /// The same letters as in a template.
        timestamp_format: String = "YYYY-MM-DD HH:mm".to_string(),
        outside_editor: OutsideEditor = OutsideEditor::default(),

        skip_apps: Vec<String> = Vec::new(),
        only_apps: Vec<String> = Vec::new(),
        skip_windows: Vec<String> = Vec::new(),
        skip_pages: Vec<String> = Vec::new(),
        skip_patterns: Vec<PatternRule> = Vec::new(),
        app_formats: Vec<AppFormats> = Vec::new(),
        record_origin: bool = false,
        file_rules: Vec<FileRule> = Vec::new(),
        clean_links: bool = false,
        clean_empty_lines: bool = false,
        clean_line_ends: bool = false,
        clean_replace: Vec<CleanReplace> = Vec::new(),
        clean_clipboard: bool = false,

        max_clips: Option<u32> = Some(1000),
        max_age_days: Option<u32> = None,
        max_history_mb: Option<u32> = None,
        kind_limits: KindLimits = KindLimits::default(),
        max_clip_mb: u32 = 64,
        clear_on_quit: bool = false,
        kept_first: bool = false,

        private_copies: AlwaysOn = AlwaysOn,
        hide_text: bool = false,
        /// Seconds.
        clear_clipboard_after: Option<u32> = None,
        encrypted_database: bool = false,

        keys: Keymap = Keymap::default(),
        command_hotkeys: Vec<CommandHotkey> = Vec::new(),
        hotkeys_off_in: Vec<String> = Vec::new(),
        win_v: bool = false,

        scripts: bool = false,
        outside_programs: bool = false,
        programs: Vec<Program> = Vec::new(),
        scheduled_backup: ScheduledBackup = ScheduledBackup::default(),

        sync: bool = false,
        never_send_apps: Vec<String> = Vec::new(),

        autostart: bool = false,
        tray_icon: bool = true,
        ocr: bool = false,
        notice_on_copy: bool = false,
        sound_on_copy: bool = false,
        command_line: bool = false,
        update_check: bool = false,
        elevated_mode: bool = false,
    }
}

/// Shown among the settings, so that people know about it, but not theirs to turn off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlwaysOn;

impl Stored for AlwaysOn {
    fn value(&self) -> Value {
        Value::from(true)
    }

    fn read(&mut self, name: &str, value: &Value, problems: &mut Vec<String>) {
        if value.as_bool() != Some(true) {
            problems.push(format!("{name} is always on"));
        }
    }
}

/// The settings while the app runs.
pub struct Loaded {
    pub settings: Settings,
    pub problem: Option<String>,
    /// Set when it is not known what must be left out. The app then records nothing until the
    /// person chooses to go on, and sets this to false.
    pub pause_recording: bool,
}

impl Loaded {
    fn new(settings: Settings, problems: Vec<String>, pause_recording: bool) -> Loaded {
        Loaded {
            settings,
            problem: (!problems.is_empty()).then(|| problems.join("; ")),
            pause_recording,
        }
    }
}

impl Settings {
    pub fn load(dir: &Path) -> Loaded {
        let doc = match fs::read_to_string(dir.join(FILE)) {
            Ok(text) => text
                .parse::<DocumentMut>()
                .map_err(|err| err.message().to_string()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(DocumentMut::new()),
            Err(err) => Err(err.to_string()),
        };
        match doc {
            Ok(doc) => Settings::from_table(doc.as_table()),
            Err(why) => {
                // Nobody knows which limits were set, and a wrong one removes clips for good.
                let settings = Settings {
                    max_clips: None,
                    max_clip_mb: help::NO_LIMIT,
                    ..Settings::default()
                };
                let problem = format!(
                    "recording is paused and no clip is removed, because {FILE} could not be read: {why}"
                );
                Loaded::new(settings, vec![problem], true)
            }
        }
    }

    fn from_table(table: &Table) -> Loaded {
        let mut settings = Settings::default();
        let mut problems = Vec::new();
        let mut unread = Vec::new();
        for key in Settings::KEYS {
            if let Some(Ok(value)) = table.get(key).cloned().map(Item::into_value) {
                let before = problems.len();
                settings.put(key, &value, &mut problems);
                if problems.len() > before && PRIVACY.contains(key) {
                    unread.push(*key);
                }
            }
        }
        problems.extend(settings.keys.warnings());
        if !unread.is_empty() {
            let names = unread.join(" and ");
            let why = format!("recording is paused, because {names} could not be read whole");
            problems.insert(0, why);
        }
        Loaded::new(settings, problems, !unread.is_empty())
    }

    /// What is sent to a paired machine and accepted from it is kept with that machine, so
    /// `peer-send`, `peer-receive` and `sync-every-copy` have no value here.
    pub fn get(&self, id: &str) -> Option<Value> {
        self.part(&id.replace('-', "_")).map(Stored::value)
    }

    /// Changes nothing when the value does not fit. For a hotkey, ask `global_hotkey` first if there
    /// is a warning to show.
    pub fn set(&mut self, id: &str, v: Value) -> Result<(), String> {
        let key = id.replace('-', "_");
        if self.part(&key).is_none() {
            return Err(format!("there is no setting called {id}"));
        }
        let mut changed = self.clone();
        let mut problems = Vec::new();
        changed.put(&key, &v, &mut problems);
        if !problems.is_empty() {
            return Err(problems.join("; "));
        }
        *self = changed;
        Ok(())
    }

    fn put(&mut self, key: &str, value: &Value, problems: &mut Vec<String>) {
        let mut value = value.clone();
        match help::entry(&key.replace('_', "-")).map(|e| e.control) {
            Some(Control::Number {
                min,
                max,
                zero_means_none,
            }) => {
                let fits = |n: u32| (min..=max).contains(&n) || (zero_means_none && n == 0);
                if !number(&value).is_some_and(fits) {
                    let none = if zero_means_none {
                        ", or 0 for no limit"
                    } else {
                        ""
                    };
                    problems.push(format!(
                        "{key} must be a whole number from {min} to {max}{none}"
                    ));
                    // `set` refuses it. From the file it counts as no limit: a typing error must
                    // never cost a clip.
                    value = match key {
                        "max_clip_mb" => max.value(),
                        _ if zero_means_none => 0.value(),
                        _ => return,
                    };
                }
            }
            Some(Control::Key) => match global_hotkey(value.as_str().unwrap_or("")) {
                Ok(hotkey) => value = Value::from(hotkey.chord),
                Err(why) => {
                    problems.push(format!("{key}: {why}"));
                    return;
                }
            },
            _ => {}
        }
        if key == "scheduled_backup"
            && let Some(keep) = value.as_inline_table_mut().and_then(|t| t.get_mut("keep"))
            && !number(keep).is_some_and(|n| (1..=MOST_BACKUPS).contains(&n))
        {
            problems.push(format!(
                "{key}.keep must be a whole number from 1 to {MOST_BACKUPS}"
            ));
            *keep = MOST_BACKUPS.value();
        }
        if let Some(part) = self.part_mut(key) {
            part.read(key, &value, problems);
        }
        if key == "command_hotkeys" {
            self.command_hotkeys
                .retain_mut(|hotkey| match global_hotkey(&hotkey.keys) {
                    Ok(found) => {
                        hotkey.keys = found.chord;
                        true
                    }
                    Err(why) => {
                        problems.push(format!("{key}: {why}"));
                        false
                    }
                });
        }
    }

    // Edits the file as it is now, so comments, order, unknown keys and
    // values we could not read stay as the user left them. A default is not
    // written, so that a better one in a later version reaches everybody.
    pub fn save(&self, dir: &Path) -> io::Result<()> {
        let path = dir.join(FILE);
        let (mut doc, broken) = match fs::read(&path) {
            Ok(bytes) => match parse(&bytes) {
                Some(doc) => (doc, false),
                None => {
                    back_up(&path, &bytes)?;
                    (DocumentMut::new(), true)
                }
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound => (DocumentMut::new(), false),
            Err(err) => return Err(err),
        };
        let before = doc.to_string();
        let on_disk = Settings::from_table(doc.as_table()).settings;
        write_changes(doc.as_table_mut(), &table_of(&on_disk), &table_of(self));
        let text = doc.to_string();
        if !broken && text == before {
            return Ok(());
        }
        fs::create_dir_all(dir)?;
        replace_file(dir, &path, text.as_bytes())
    }
}

fn write_changes(table: &mut dyn TableLike, old: &InlineTable, new: &InlineTable) {
    for (key, value) in new {
        let was = old.get(key);
        if was.is_some_and(|w| w.to_string() == value.to_string()) {
            continue;
        }
        let Value::InlineTable(parts) = value else {
            set_like(table, key, value.clone());
            continue;
        };
        if table.get(key).is_none_or(|item| !item.is_table_like()) {
            table.insert(key, Item::Table(Table::new()));
        }
        if let Some(inner) = table.get_mut(key).and_then(Item::as_table_like_mut) {
            let none = InlineTable::new();
            let was = was.and_then(Value::as_inline_table).unwrap_or(&none);
            write_changes(inner, was, parts);
        }
    }
    for (key, _) in old {
        if !new.contains_key(key) {
            table.remove(key);
        }
    }
}

fn parse(bytes: &[u8]) -> Option<DocumentMut> {
    std::str::from_utf8(bytes).ok()?.parse().ok()
}

fn set_like(table: &mut dyn TableLike, key: &str, mut value: Value) {
    // Replacing through get_mut keeps the key's own comments; insert would drop them.
    match table.get_mut(key) {
        Some(item) => {
            if let Some(old) = item.as_value() {
                *value.decor_mut() = old.decor().clone();
            }
            *item = Item::Value(value);
        }
        None => {
            table.insert(key, Item::Value(value));
        }
    }
}

fn number(value: &Value) -> Option<u32> {
    value.as_integer().and_then(|n| u32::try_from(n).ok())
}

// A file we cannot parse may be the user's only copy of their settings.
fn back_up(path: &Path, bytes: &[u8]) -> io::Result<()> {
    for n in 1..=MAX_BACKUPS {
        let suffix = if n == 1 {
            "bad".to_string()
        } else {
            format!("bad{n}")
        };
        let target = path.with_extension(format!("toml.{suffix}"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(mut file) => {
                file.write_all(bytes)?;
                return file.sync_all();
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::other(
        "no free name for a backup of the settings file",
    ))
}

fn replace_file(dir: &Path, path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = dir.join(format!("{FILE}.tmp"));
    let result = write_synced(&tmp, bytes).and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

pub fn data_dir() -> PathBuf {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    resolve_data_dir(
        std::env::var_os("HOARDLING_DATA"),
        exe_dir.as_deref(),
        os_data_dir(),
    )
}

fn resolve_data_dir(env: Option<OsString>, exe_dir: Option<&Path>, os_dir: PathBuf) -> PathBuf {
    if let Some(dir) = env.filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    match exe_dir {
        Some(dir) if dir.join("portable").is_file() => dir.join("data"),
        _ => os_dir,
    }
}

fn os_data_dir() -> PathBuf {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    let base = if cfg!(windows) {
        var("APPDATA").map(|d| PathBuf::from(d).join("Hoardling"))
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|h| PathBuf::from(h).join("Library/Application Support/Hoardling"))
    } else {
        linux_data_dir(var("XDG_DATA_HOME"), var("HOME"))
    };
    base.unwrap_or_else(|| PathBuf::from("data"))
}

// The XDG spec says a relative XDG_DATA_HOME must be ignored.
fn linux_data_dir(xdg: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let xdg = xdg.map(PathBuf::from).filter(|p| p.is_absolute());
    xdg.or_else(|| home.map(|h| PathBuf::from(h).join(".local/share")))
        .map(|d| d.join("hoardling"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, text: &str) {
        fs::write(dir.join(FILE), text).unwrap();
    }

    fn change(dir: &Path, how: impl FnOnce(&mut Settings)) {
        let mut settings = Settings::load(dir).settings;
        how(&mut settings);
        settings.save(dir).unwrap();
    }

    #[test]
    fn missing_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = Settings::load(dir.path());
        assert_eq!(loaded.settings, Settings::default());
        assert!(loaded.problem.is_none());
        assert_eq!(loaded.settings.hotkey, "Alt+Shift+V");
        assert_eq!(loaded.settings.max_clips, Some(1000));
        assert_eq!(loaded.settings.max_clip_mb, 64);
    }

    #[test]
    fn partial_file_keeps_other_defaults() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "theme = \"dark\"\nmax_clips = 50\n");
        let loaded = Settings::load(dir.path());
        assert!(loaded.problem.is_none());
        let expect = Settings {
            theme: Theme::Dark,
            max_clips: Some(50),
            ..Settings::default()
        };
        assert_eq!(loaded.settings, expect);
    }

    #[test]
    fn zero_limit_means_unlimited_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "max_clips = 0\nmax_age_days = 30\n");
        let s = Settings::load(dir.path()).settings;
        assert_eq!((s.max_clips, s.max_age_days), (None, Some(30)));
        s.save(dir.path()).unwrap();
        assert_eq!(Settings::load(dir.path()).settings, s);
    }

    #[test]
    fn invalid_value_falls_back_and_is_named() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "theme = \"purple\"\nmax_clip_mb = -4\nocr = true\n",
        );
        let loaded = Settings::load(dir.path());
        assert_eq!(loaded.settings.theme, Theme::System);
        assert!(loaded.settings.ocr && !loaded.pause_recording);
        let problem = loaded.problem.unwrap();
        assert!(problem.contains("theme") && problem.contains("max_clip_mb"));
    }

    #[test]
    fn custom_keys_are_loaded_and_saved() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "[keys]\ndelete = \"shift+ctrl+x\"\nfuture = \"y\"\n",
        );
        let s = Settings::load(dir.path()).settings;
        assert_eq!(s.keys.command("Ctrl+Shift+X"), Some("delete"));
        s.save(dir.path()).unwrap();
        let text = fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(text.contains("future"));
    }

    #[test]
    fn unknown_keys_survive_a_save() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "theme = \"light\"\nflavour = \"mint\"\n[extra]\nn = 3\n",
        );
        let loaded = Settings::load(dir.path());
        loaded.settings.save(dir.path()).unwrap();
        let text = fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(text.contains("flavour = \"mint\""));
        assert!(text.contains("[extra]\nn = 3"));
        assert!(text.contains("theme = \"light\""));
    }

    #[test]
    fn unreadable_file_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "this is [not toml");
        let loaded = Settings::load(dir.path());
        assert!(loaded.pause_recording);
        assert_eq!(loaded.settings.max_clips, None);
        let problem = loaded.problem.unwrap();
        assert!(problem.contains("recording is paused"), "{problem}");
        loaded.settings.save(dir.path()).unwrap();
        let kept = fs::read_to_string(dir.path().join("settings.toml.bad")).unwrap();
        assert_eq!(kept, "this is [not toml");
        let next = Settings::load(dir.path());
        assert_eq!(next.problem, None);
        assert_eq!(next.settings.max_clips, None, "limits stay off");
        assert_eq!(next.settings.max_clip_mb, help::NO_LIMIT);
    }

    #[test]
    fn a_limit_that_cannot_be_read_removes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        for bad in ["\"5000\"", "-1", "2147483648", "99999999999", "5.0", "[5]"] {
            let body = format!(
                "max_clips = {bad}\nmax_age_days = {bad}\nmax_history_mb = {bad}\nmax_clip_mb = {bad}\n\n[kind_limits]\nimage = \"30\"\n\n[scheduled_backup]\nkeep = {bad}\n"
            );
            write(dir.path(), &body);
            let file = Settings::load(dir.path());
            let s = &file.settings;
            assert_eq!(s.max_clips, None, "{bad}");
            assert_eq!((s.max_age_days, s.max_history_mb), (None, None), "{bad}");
            assert_eq!(s.kind_limits, KindLimits::default());
            assert_eq!(s.max_clip_mb, help::NO_LIMIT, "{bad}");
            assert_eq!(s.scheduled_backup.keep, MOST_BACKUPS, "{bad}");
            let problem = file.problem.unwrap();
            for name in ["max_clips", "max_clip_mb", "scheduled_backup.keep"] {
                assert!(problem.contains(name), "{name}: {problem}");
            }
            assert!(!file.pause_recording);
            change(dir.path(), |s| s.ocr = true);
            assert_eq!(Settings::load(dir.path()).settings.max_clips, None);
        }
        write(dir.path(), "[scheduled_backup]\nkeep = 0\n");
        let kept = Settings::load(dir.path()).settings.scheduled_backup.keep;
        assert_eq!(kept, MOST_BACKUPS);
    }

    #[test]
    fn recording_pauses_when_a_privacy_rule_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        for (name, value) in [
            ("skip_apps", "[\"KeePass\", 5]"),
            ("only_apps", "[5]"),
            ("skip_windows", "{ a = 1 }"),
            ("skip_pages", "true"),
            ("skip_patterns", "[{ pattern = 'x', app = 5 }]"),
            ("skip_patterns", "[{ pattern = 'x', ap = 'word' }]"),
            ("app_formats", "[{ app = 'word', skp = ['rtf'] }]"),
            ("hide_text", "\"yes\""),
        ] {
            write(dir.path(), &format!("{name} = {value}\n"));
            let file = Settings::load(dir.path());
            assert!(file.pause_recording, "{name} = {value}");
            let problem = file.problem.unwrap();
            let start = format!("recording is paused, because {name} could not be read");
            assert!(problem.starts_with(&start), "{problem}");
        }
        for fine in [
            "",
            "theme = 'purple'\n",
            "skip_apps = 'KeePass'\nhide_text = true\n",
            "[keys]\ndelete = 'Enter'\nfold_clip = 'Ctrl+J'\n",
            "file_rules = [5]\n",
        ] {
            write(dir.path(), fine);
            assert!(!Settings::load(dir.path()).pause_recording, "{fine}");
        }
        fs::remove_file(dir.path().join(FILE)).unwrap();
        assert!(!Settings::load(dir.path()).pause_recording);
    }

    #[test]
    fn save_replaces_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Settings::default();
        s.save(dir.path()).unwrap();
        s.autostart = true;
        s.save(dir.path()).unwrap();
        assert!(Settings::load(dir.path()).settings.autostart);
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![OsString::from(FILE)]);
    }

    #[test]
    fn save_creates_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("a/b");
        let s = Settings {
            ocr: true,
            ..Settings::default()
        };
        s.save(&nested).unwrap();
        assert!(nested.join(FILE).is_file());
    }

    #[test]
    fn portable_marker_wins_over_os_folder() {
        let exe = tempfile::tempdir().unwrap();
        fs::write(exe.path().join("portable"), "").unwrap();
        let os = PathBuf::from("/os/folder");
        let got = resolve_data_dir(None, Some(exe.path()), os.clone());
        assert_eq!(got, exe.path().join("data"));
        let plain = tempfile::tempdir().unwrap();
        assert_eq!(resolve_data_dir(None, Some(plain.path()), os.clone()), os);
    }

    #[test]
    fn env_variable_wins_over_everything() {
        let exe = tempfile::tempdir().unwrap();
        fs::write(exe.path().join("portable"), "").unwrap();
        let got = resolve_data_dir(Some("/custom".into()), Some(exe.path()), "/os".into());
        assert_eq!(got, PathBuf::from("/custom"));
        let empty = resolve_data_dir(Some("".into()), None, "/os".into());
        assert_eq!(empty, PathBuf::from("/os"));
    }

    #[test]
    fn comments_and_order_survive_a_save() {
        let dir = tempfile::tempdir().unwrap();
        let head = "# my notes\nzeta = 1\ntheme = \"dark\" # keep\nalpha = 2\n";
        write(dir.path(), head);
        let mut s = Settings::load(dir.path()).settings;
        s.autostart = true;
        s.save(dir.path()).unwrap();
        let text = fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(text.starts_with(head), "{text}");
        assert!(text.contains("autostart = true"));
    }

    #[test]
    fn invalid_value_survives_saving_another_setting() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "theme = \"purple\"\nkeys = 3\n");
        let mut s = Settings::load(dir.path()).settings;
        s.ocr = true;
        s.save(dir.path()).unwrap();
        let text = fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(text.contains("theme = \"purple\""), "{text}");
        assert!(text.contains("keys = 3"), "{text}");
        assert!(text.contains("ocr = true"));
    }

    #[test]
    fn saving_nothing_changed_leaves_the_bytes_identical() {
        let dir = tempfile::tempdir().unwrap();
        let body = "# c\n\ntheme = 'dark'   # x\nmax_clips=0\nhotkey = \"alt+shift+v\"\nbad = [1,\n 2]\nocr = \"yes\"\n";
        write(dir.path(), body);
        Settings::load(dir.path())
            .settings
            .save(dir.path())
            .unwrap();
        assert_eq!(fs::read_to_string(dir.path().join(FILE)).unwrap(), body);
    }

    #[test]
    fn failed_backup_refuses_to_save() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "this is [not toml");
        fs::write(dir.path().join("settings.toml.bad"), "old").unwrap();
        for n in 2..=99 {
            fs::write(dir.path().join(format!("settings.toml.bad{n}")), "old").unwrap();
        }
        let loaded = Settings::load(dir.path());
        assert!(loaded.settings.save(dir.path()).is_err());
        let kept = fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert_eq!(kept, "this is [not toml");
    }

    #[test]
    fn backup_takes_the_next_free_name() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "broken [");
        fs::write(dir.path().join("settings.toml.bad"), "older").unwrap();
        Settings::default().save(dir.path()).unwrap();
        let first = fs::read_to_string(dir.path().join("settings.toml.bad")).unwrap();
        let second = fs::read_to_string(dir.path().join("settings.toml.bad2")).unwrap();
        assert_eq!((first.as_str(), second.as_str()), ("older", "broken ["));
    }

    #[test]
    fn a_file_that_cannot_be_read_makes_save_fail() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(FILE)).unwrap();
        assert!(Settings::default().save(dir.path()).is_err());
        assert!(dir.path().join(FILE).is_dir());
    }

    #[test]
    fn changed_key_is_written_beside_the_others() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "[keys]\n# mine\npaste = \"Ctrl+Enter\"\n");
        let mut s = Settings::load(dir.path()).settings;
        s.keys.bind("delete", Some("Ctrl+D")).unwrap();
        s.save(dir.path()).unwrap();
        let text = fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(
            text.starts_with("[keys]\n# mine\npaste = \"Ctrl+Enter\"\n"),
            "{text}"
        );
        assert!(text.contains("delete = \"Ctrl+D\""));
        let back = Settings::load(dir.path()).settings;
        assert_eq!(back.keys.chord("paste"), "Ctrl+Enter");
        assert_eq!(back.keys.chord("delete"), "Ctrl+D");
    }

    #[test]
    fn conflicting_chords_are_named_at_load() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "[keys]\ndelete = \"Enter\"\n");
        let problem = Settings::load(dir.path()).problem.unwrap();
        assert!(
            problem.contains("Enter") && problem.contains("paste"),
            "{problem}"
        );
        assert!(problem.contains("delete"), "{problem}");
    }

    #[test]
    fn every_setting_has_an_entry() {
        for key in Settings::KEYS {
            let id = key.replace('_', "-");
            let control = help::entry(&id).map(|e| e.control);
            assert!(
                control.is_some_and(|c| c != Control::None),
                "{id}: {control:?}"
            );
        }
    }

    // What the first version of this file wrote, with a few values changed.
    #[test]
    fn old_settings_file_still_loads() {
        let dir = tempfile::tempdir().unwrap();
        let body = "hotkey = \"Ctrl+Alt+H\"\nmax_clips = 5000000\nmax_age_days = 0\nmax_clip_mb = 2000\nautostart = true\nsync = false\nocr = true\nscripts = false\nupdate_check = false\ntheme = \"dark\"\n\n[keys]\npaste = \"Enter\"\npaste_plain = \"Ctrl+Enter\"\npage_up = \"PageUp\"\npreview = \"Space\"\nkeep = \"Ctrl+K\"\n";
        write(dir.path(), body);
        let loaded = Settings::load(dir.path());
        // The build before this one gave Space to the preview, which the search field needs.
        assert!(loaded.problem.unwrap().contains("keys.preview"));
        let s = loaded.settings;
        assert_eq!(s.hotkey, "Ctrl+Alt+H");
        assert_eq!((s.max_clips, s.max_age_days), (Some(5_000_000), None));
        assert_eq!(s.max_clip_mb, 2000);
        assert!(s.autostart && s.ocr && !s.sync);
        assert_eq!(s.theme, Theme::Dark);
        assert_eq!(s.keys.command("Ctrl+Enter"), Some("paste-plain"));
        assert_eq!(s.keys, {
            let mut keys = Keymap::default();
            keys.bind("paste-plain", Some("Ctrl+Enter")).unwrap();
            keys.bind("keep", Some("Ctrl+K")).unwrap();
            keys
        });
        s.save(dir.path()).unwrap();
        assert_eq!(fs::read_to_string(dir.path().join(FILE)).unwrap(), body);
    }

    fn texts(list: &[&str]) -> Vec<String> {
        list.iter().map(|text| text.to_string()).collect()
    }

    fn everything_changed() -> Settings {
        let mut keys = Keymap::default();
        keys.bind("delete", Some("Ctrl+D")).unwrap();
        keys.bind("clear", None).unwrap();
        keys.bind("text-upper", Some("Ctrl+U")).unwrap();
        keys.bind("text-chain:tidy_up", Some("Ctrl+T")).unwrap();
        Settings {
            hotkey: "Ctrl+Alt+H".to_string(),
            hotkey_again: HotkeyAgain::Next,
            open_at: OpenAt::Last,
            open_on: OpenOn::Last,
            stay_open: true,
            on_top: false,
            enter_does: EnterDoes::CopyOnly,
            click_does: ClickDoes::Paste,
            double_click_does: DoubleClickDoes::CopyOnly,
            row_height: 3,
            preview_width: 40,
            fixed_width: true,
            theme: Theme::Light,
            theme_file: Some("C:\\themes\\warm \"2\".toml".to_string()),
            language: "pt-BR".to_string(),
            active_group: texts(&["Büro", "Rechnungen"]),
            paste_separator: "\t|\r\n".to_string(),
            type_delay: 0,
            plain_by_default: true,
            paste_moves_up: false,
            paste_delay: 250,
            app_keystrokes: vec![AppKeystrokes {
                app: "putty.exe".to_string(),
                copy: texts(&["Ctrl+Insert"]),
                paste: texts(&["Ctrl+B", "]"]),
            }],
            text_chain: vec![TextChain {
                name: "tidy_up".to_string(),
                steps: texts(&["trim-lines", "unique-lines"]),
            }],
            timestamp_format: "DD.MM.YYYY".to_string(),
            outside_editor: OutsideEditor {
                text: Some("/usr/local/bin/my editor".to_string()),
                image: None,
            },
            skip_apps: texts(&["KeePass*", "C:\\tools\\*"]),
            only_apps: texts(&["word"]),
            skip_windows: texts(&["*приватное*"]),
            skip_pages: texts(&["*.bank.example/*"]),
            skip_patterns: vec![PatternRule {
                pattern: "^\\d{16}$".to_string(),
                app: Some("excel".to_string()),
            }],
            app_formats: vec![AppFormats {
                app: "word".to_string(),
                keep: texts(&["text"]),
                skip: texts(&["rtf"]),
            }],
            record_origin: true,
            file_rules: vec![FileRule {
                app: None,
                pattern: Some("(?i)invoice".to_string()),
                group: texts(&["Work", "Invoices"]),
            }],
            clean_links: true,
            clean_empty_lines: true,
            clean_line_ends: true,
            clean_replace: vec![CleanReplace {
                pattern: "“|”".to_string(),
                replace: "\"".to_string(),
                app: None,
            }],
            clean_clipboard: true,
            max_clips: None,
            max_age_days: Some(90),
            max_history_mb: Some(500),
            kind_limits: KindLimits {
                image: Some(30),
                files: None,
                other: Some(7),
            },
            max_clip_mb: 8,
            clear_on_quit: true,
            kept_first: true,
            private_copies: AlwaysOn,
            hide_text: true,
            clear_clipboard_after: Some(45),
            encrypted_database: true,
            keys,
            command_hotkeys: vec![CommandHotkey {
                command: "text-chain:tidy_up".to_string(),
                keys: "Ctrl+Alt+T".to_string(),
            }],
            hotkeys_off_in: texts(&["mstsc.exe"]),
            win_v: true,
            scripts: true,
            outside_programs: true,
            programs: vec![Program {
                name: "jq".to_string(),
                path: "C:\\bin\\jq.exe".to_string(),
                args: texts(&["-r", ".a b"]),
            }],
            scheduled_backup: ScheduledBackup {
                every: Every::Week,
                folder: "D:\\backup".to_string(),
                keep: 3,
            },
            sync: true,
            never_send_apps: texts(&["signal"]),
            autostart: true,
            tray_icon: false,
            ocr: true,
            notice_on_copy: true,
            sound_on_copy: true,
            command_line: true,
            update_check: true,
            elevated_mode: true,
        }
    }

    #[test]
    fn every_value_survives_a_restart() {
        let (changed, default) = (everything_changed(), Settings::default());
        for key in Settings::KEYS.iter().filter(|k| **k != "private_copies") {
            let text = |s: &Settings| s.get(key).map(|v| v.to_string());
            assert_ne!(text(&changed), text(&default), "{key} is not covered");
        }
        let dir = tempfile::tempdir().unwrap();
        for settings in [&changed, &default, &changed] {
            settings.save(dir.path()).unwrap();
            let loaded = Settings::load(dir.path());
            assert_eq!(loaded.problem, None);
            assert_eq!(&loaded.settings, settings);
        }
    }

    #[test]
    fn values_pass_through_get_and_set() {
        let from = everything_changed();
        let mut to = Settings::default();
        for key in Settings::KEYS {
            let id = key.replace('_', "-");
            to.set(&id, from.get(&id).unwrap()).unwrap();
        }
        assert_eq!(to, from);
    }

    #[test]
    fn nothing_is_written_when_nothing_changed() {
        let dir = tempfile::tempdir().unwrap();
        let new = dir.path().join("new");
        Settings::default().save(&new).unwrap();
        assert!(!new.exists());

        write(
            dir.path(),
            "theme = \"dark\"\n[[skip_patterns]]\npattern = 'x'\n",
        );
        let path = dir.path().join(FILE);
        let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(long_ago).unwrap();
        drop(file);
        Settings::load(dir.path())
            .settings
            .save(dir.path())
            .unwrap();
        let written = fs::metadata(&path).unwrap().modified().unwrap();
        assert_eq!(written, long_ago);
    }

    #[test]
    fn only_changes_are_written() {
        let dir = tempfile::tempdir().unwrap();
        let s = Settings {
            max_clips: None,
            kind_limits: KindLimits {
                image: Some(30),
                ..KindLimits::default()
            },
            ..Settings::default()
        };
        s.save(dir.path()).unwrap();
        let text = fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert_eq!(text, "max_clips = 0\n\n[kind_limits]\nimage = 30\n");
    }

    #[test]
    fn a_bad_rule_leaves_the_others_in_force() {
        let dir = tempfile::tempdir().unwrap();
        let body = "skip_apps = [\"KeePass\", 5]\n\n[[skip_patterns]]\npattern = 'a'\n\n[[skip_patterns]]\npatern = 'b'\n\n[[skip_patterns]]\npattern = 'c'\napp = 'word'\n";
        write(dir.path(), body);
        let loaded = Settings::load(dir.path());
        let mut s = loaded.settings;
        assert_eq!(s.skip_apps, ["KeePass"]);
        let patterns: Vec<_> = s.skip_patterns.iter().map(|p| p.pattern.as_str()).collect();
        assert_eq!(patterns, ["a", "c"]);
        let problem = loaded.problem.unwrap();
        assert!(problem.contains("skip_apps[2]"), "{problem}");
        assert!(
            problem.contains("skip_patterns[2] needs pattern"),
            "{problem}"
        );
        s.ocr = true;
        s.save(dir.path()).unwrap();
        let text = fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(text.contains("patern = 'b'"), "{text}");
    }

    fn hotkey_on(keys: &str) -> Value {
        let hotkey = InlineTable::from_iter([("command", "text-upper"), ("keys", keys)]);
        [hotkey].into_iter().collect()
    }

    #[test]
    fn hotkeys_are_checked_and_written_one_way() {
        let mut s = Settings::default();
        s.set("hotkey", "win+v".into()).unwrap();
        s.set("command-hotkeys", hotkey_on("shift+ctrl+u")).unwrap();
        assert_eq!(s.hotkey, "Cmd+V");
        assert_eq!(s.command_hotkeys[0].keys, "Ctrl+Shift+U");
    }

    #[test]
    fn a_refused_value_changes_nothing() {
        let mut s = everything_changed();
        let bad: [(&str, Value); 14] = [
            ("max-clip-mb", 0.into()),
            ("row-height", (-1).into()),
            ("hotkey", "Ctrl+".into()),
            ("hotkey", "Shift+A".into()),
            ("command-hotkeys", hotkey_on("Space")),
            ("theme", "purple".into()),
            ("private-copies", false.into()),
            ("skip-patterns", ["x"].into_iter().collect()),
            ("programs", InlineTable::from_iter([("name", "jq")]).into()),
            ("no-such-thing", true.into()),
            ("kind-limits", InlineTable::from_iter([("imgae", 3)]).into()),
            (
                "scheduled-backup",
                InlineTable::from_iter([("keep", 0)]).into(),
            ),
            (
                "scheduled-backup",
                InlineTable::from_iter([("keep", 101)]).into(),
            ),
            ("max-clips", 3_000_000_000_i64.into()),
        ];
        for (id, value) in bad {
            let message = s.set(id, value).unwrap_err();
            assert!(!message.is_empty(), "{id}");
            assert_eq!(s, everything_changed(), "{id}");
        }
    }

    #[test]
    fn comments_in_a_section_survive() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "# weekly\n[scheduled_backup]\n# the big disk\nfolder = 'D:' # mine\nevery = 'week'\n",
        );
        let mut s = Settings::load(dir.path()).settings;
        assert_eq!(s.scheduled_backup.every, Every::Week);
        s.scheduled_backup.every = Every::Day;
        s.save(dir.path()).unwrap();
        let text = fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert_eq!(
            text,
            "# weekly\n[scheduled_backup]\n# the big disk\nfolder = 'D:' # mine\nevery = \"day\"\n"
        );
    }

    #[test]
    fn binding_an_unknown_id_is_kept_and_reported() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "[keys]\nfold_clip = \"ctrl+j\"\n");
        let loaded = Settings::load(dir.path());
        let mut s = loaded.settings;
        assert_eq!(s.keys.command("Ctrl+J"), Some("fold-clip"));
        assert_eq!(s.keys.unknown(), ["fold-clip"]);
        let problem = loaded.problem.unwrap();
        assert!(problem.contains("fold-clip"), "{problem}");
        s.keys.bind("another-one", Some("Ctrl+L")).unwrap();
        s.save(dir.path()).unwrap();
        let text = fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert_eq!(
            text,
            "[keys]\nfold_clip = \"ctrl+j\"\nanother_one = \"Ctrl+L\"\n"
        );
    }

    #[test]
    fn removed_keys_stay_removed() {
        let dir = tempfile::tempdir().unwrap();
        let body = "[keys]\ntext_upper = \"Ctrl+U\"\npaste = \"Ctrl+Enter\"\nkeep = 5\n";
        write(dir.path(), body);
        let mut s = Settings::load(dir.path()).settings;
        s.keys.bind("text-upper", None).unwrap();
        s.keys.bind("paste", None).unwrap();
        s.save(dir.path()).unwrap();
        let text = fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert_eq!(text, "[keys]\npaste = \"\"\nkeep = 5\n");
        assert_eq!(Settings::load(dir.path()).settings, s);
    }

    #[test]
    fn a_key_name_with_hyphens_is_pointed_out() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "[keys]\npage-up = \"Ctrl+Up\"\n");
        let loaded = Settings::load(dir.path());
        assert_eq!(loaded.settings, Settings::default());
        assert!(loaded.problem.unwrap().contains("page_up"));
    }

    // "/xdg" is not an absolute path on Windows.
    #[cfg(unix)]
    #[test]
    fn relative_xdg_data_home_is_ignored() {
        let home = Some(OsString::from("/home/u"));
        let got = linux_data_dir(Some("rel/dir".into()), home.clone());
        assert_eq!(got, Some(PathBuf::from("/home/u/.local/share/hoardling")));
        let got = linux_data_dir(Some("/xdg".into()), home);
        assert_eq!(got, Some(PathBuf::from("/xdg/hoardling")));
        assert_eq!(linux_data_dir(None, None), None);
    }

    #[test]
    fn comments_above_changed_keys_survive() {
        let dir = tempfile::tempdir().unwrap();
        let body = "# how many to keep\nmax_clips = 50 # tuned\n\n# dark at night\ntheme = \"dark\"\n\n[keys]\n# my delete key\ndelete = \"Ctrl+D\" # careful\n";
        write(dir.path(), body);
        let mut s = Settings::load(dir.path()).settings;
        s.max_clips = Some(75);
        s.theme = Theme::Light;
        s.keys.bind("delete", Some("Ctrl+X")).unwrap();
        s.save(dir.path()).unwrap();
        let text = fs::read_to_string(dir.path().join(FILE)).unwrap();
        let want = "# how many to keep\nmax_clips = 75 # tuned\n\n# dark at night\ntheme = \"light\"\n\n[keys]\n# my delete key\ndelete = \"Ctrl+X\" # careful\n";
        assert_eq!(text, want);
    }
}
