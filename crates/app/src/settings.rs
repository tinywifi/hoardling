use crate::keymap::{Action, Keymap, normalize};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, Item, Table, TableLike, Value};

const FILE: &str = "settings.toml";
const MAX_BACKUPS: u32 = 99;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    System,
    Light,
    Dark,
}

impl Theme {
    fn name(self) -> &'static str {
        match self {
            Theme::System => "system",
            Theme::Light => "light",
            Theme::Dark => "dark",
        }
    }

    fn parse(text: &str) -> Option<Theme> {
        match text {
            "system" => Some(Theme::System),
            "light" => Some(Theme::Light),
            "dark" => Some(Theme::Dark),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub hotkey: String,
    pub max_clips: Option<u32>,
    pub max_age_days: Option<u32>,
    pub max_clip_mb: u32,
    pub autostart: bool,
    pub theme: Theme,
    pub keys: Keymap,
    pub sync: bool,
    pub ocr: bool,
    pub scripts: bool,
    pub update_check: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            hotkey: "Alt+Shift+V".to_string(),
            max_clips: Some(1000),
            max_age_days: None,
            max_clip_mb: 64,
            autostart: false,
            theme: Theme::System,
            keys: Keymap::default(),
            sync: false,
            ocr: false,
            scripts: false,
            update_check: false,
        }
    }
}

pub struct Loaded {
    pub settings: Settings,
    pub problem: Option<String>,
}

impl Settings {
    pub fn load(dir: &Path) -> Loaded {
        let mut problems = Vec::new();
        let settings = match fs::read_to_string(dir.join(FILE)) {
            Ok(text) => match text.parse::<DocumentMut>() {
                Ok(doc) => Settings::from_table(doc.as_table(), &mut problems),
                Err(err) => {
                    problems.push(format!("{FILE} could not be read: {}", err.message()));
                    Settings::default()
                }
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound => Settings::default(),
            Err(err) => {
                problems.push(format!("{FILE} could not be read: {err}"));
                Settings::default()
            }
        };
        let problem = (!problems.is_empty()).then(|| problems.join("; "));
        Loaded { settings, problem }
    }

    // Edits the file as it is now, so comments, order, unknown keys and
    // values we could not read stay as the user left them.
    pub fn save(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let path = dir.join(FILE);
        let (mut doc, fresh) = match fs::read(&path) {
            Ok(bytes) => match parse(&bytes) {
                Some(doc) => (doc, false),
                None => {
                    back_up(&path, &bytes)?;
                    (DocumentMut::new(), true)
                }
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound => (DocumentMut::new(), true),
            Err(err) => return Err(err),
        };
        let before = doc.to_string();
        let on_disk = Settings::from_table(doc.as_table(), &mut Vec::new());
        self.write_changes(doc.as_table_mut(), &on_disk, fresh);
        let text = doc.to_string();
        if !fresh && text == before {
            return Ok(());
        }
        replace_file(dir, &path, text.as_bytes())
    }

    fn write_changes(&self, t: &mut Table, old: &Settings, all: bool) {
        let differs = |changed: bool| all || changed;
        if differs(self.hotkey != old.hotkey) {
            set_like(t, "hotkey", Value::from(self.hotkey.as_str()));
        }
        if differs(self.max_clips != old.max_clips) {
            set_like(t, "max_clips", limit_value(self.max_clips));
        }
        if differs(self.max_age_days != old.max_age_days) {
            set_like(t, "max_age_days", limit_value(self.max_age_days));
        }
        if differs(self.max_clip_mb != old.max_clip_mb) {
            set_like(t, "max_clip_mb", Value::from(i64::from(self.max_clip_mb)));
        }
        let flags = [
            ("autostart", self.autostart, old.autostart),
            ("sync", self.sync, old.sync),
            ("ocr", self.ocr, old.ocr),
            ("scripts", self.scripts, old.scripts),
            ("update_check", self.update_check, old.update_check),
        ];
        for (name, new, was) in flags {
            if differs(new != was) {
                set_like(t, name, Value::from(new));
            }
        }
        if differs(self.theme != old.theme) {
            set_like(t, "theme", Value::from(self.theme.name()));
        }
        let changed: Vec<Action> = Action::ALL
            .into_iter()
            .filter(|&a| differs(self.keys.chord(a) != old.keys.chord(a)))
            .collect();
        if changed.is_empty() {
            return;
        }
        if t.get("keys").is_none_or(|k| k.as_table_like().is_none()) {
            t.insert("keys", Item::Table(Table::new()));
        }
        if let Some(keys) = t.get_mut("keys").and_then(Item::as_table_like_mut) {
            for action in changed {
                set_like(keys, action.name(), Value::from(self.keys.chord(action)));
            }
        }
    }

    fn from_table(table: &Table, problems: &mut Vec<String>) -> Settings {
        let mut s = Settings::default();
        if let Some(v) = table.get("hotkey") {
            match v.as_str().and_then(normalize) {
                Some(chord) => s.hotkey = chord,
                None => problems.push("hotkey is not a valid key chord".to_string()),
            }
        }
        if let Some(v) = table.get("max_clips") {
            read_limit(v, "max_clips", &mut s.max_clips, problems);
        }
        if let Some(v) = table.get("max_age_days") {
            read_limit(v, "max_age_days", &mut s.max_age_days, problems);
        }
        if let Some(v) = table.get("max_clip_mb") {
            match number(v).filter(|&n| n > 0) {
                Some(n) => s.max_clip_mb = n,
                None => problems.push("max_clip_mb must be a positive number".to_string()),
            }
        }
        read_flag(table, "autostart", &mut s.autostart, problems);
        read_flag(table, "sync", &mut s.sync, problems);
        read_flag(table, "ocr", &mut s.ocr, problems);
        read_flag(table, "scripts", &mut s.scripts, problems);
        read_flag(table, "update_check", &mut s.update_check, problems);
        if let Some(v) = table.get("theme") {
            match v.as_str().and_then(Theme::parse) {
                Some(theme) => s.theme = theme,
                None => problems.push("theme must be system, light or dark".to_string()),
            }
        }
        if let Some(v) = table.get("keys") {
            match v.as_table_like() {
                Some(keys) => s.keys = Keymap::from_table(keys, problems),
                None => problems.push("keys must be a table".to_string()),
            }
        }
        s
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

fn number(value: &Item) -> Option<u32> {
    value.as_integer().and_then(|n| u32::try_from(n).ok())
}

// TOML has no null, so 0 stands for "no limit".
fn read_limit(value: &Item, name: &str, slot: &mut Option<u32>, problems: &mut Vec<String>) {
    match number(value) {
        Some(0) => *slot = None,
        Some(n) => *slot = Some(n),
        None => problems.push(format!("{name} must be a whole number, or 0 for no limit")),
    }
}

fn limit_value(limit: Option<u32>) -> Value {
    Value::from(i64::from(limit.unwrap_or(0)))
}

fn read_flag(table: &Table, name: &str, slot: &mut bool, problems: &mut Vec<String>) {
    if let Some(v) = table.get(name) {
        match v.as_bool() {
            Some(on) => *slot = on,
            None => problems.push(format!("{name} must be true or false")),
        }
    }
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
        assert_eq!(loaded.settings.max_clip_mb, 64);
        assert!(loaded.settings.ocr);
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
        assert_eq!(s.keys.action("Ctrl+Shift+X"), Some(Action::Delete));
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
        assert!(loaded.problem.is_some());
        loaded.settings.save(dir.path()).unwrap();
        let kept = fs::read_to_string(dir.path().join("settings.toml.bad")).unwrap();
        assert_eq!(kept, "this is [not toml");
        assert!(Settings::load(dir.path()).problem.is_none());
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
        Settings::default().save(&nested).unwrap();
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
        assert!(s.keys.set(Action::Delete, "Ctrl+D"));
        s.save(dir.path()).unwrap();
        let text = fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(
            text.starts_with("[keys]\n# mine\npaste = \"Ctrl+Enter\"\n"),
            "{text}"
        );
        assert!(text.contains("delete = \"Ctrl+D\""));
        let back = Settings::load(dir.path()).settings;
        assert_eq!(back.keys.chord(Action::Paste), "Ctrl+Enter");
        assert_eq!(back.keys.chord(Action::Delete), "Ctrl+D");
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
        assert!(s.keys.set(Action::Delete, "Ctrl+X"));
        s.save(dir.path()).unwrap();
        let text = fs::read_to_string(dir.path().join(FILE)).unwrap();
        let want = "# how many to keep\nmax_clips = 75 # tuned\n\n# dark at night\ntheme = \"light\"\n\n[keys]\n# my delete key\ndelete = \"Ctrl+X\" # careful\n";
        assert_eq!(text, want);
    }
}
