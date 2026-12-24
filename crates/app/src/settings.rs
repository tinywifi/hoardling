use crate::keymap::{Keymap, normalize};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use toml::{Table, Value};

const FILE: &str = "settings.toml";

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
    unknown: Table,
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
            unknown: Table::new(),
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
            Ok(text) => match text.parse::<Table>() {
                Ok(table) => Settings::from_table(table, &mut problems),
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

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let path = dir.join(FILE);
        keep_unreadable_copy(&path);
        let text = toml::to_string(&self.to_table()).map_err(io::Error::other)?;
        let tmp = dir.join(format!("{FILE}.tmp"));
        let mut file = fs::File::create(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, &path)
    }

    fn from_table(mut table: Table, problems: &mut Vec<String>) -> Settings {
        let mut s = Settings::default();
        if let Some(v) = table.remove("hotkey") {
            match v.as_str().and_then(normalize) {
                Some(chord) => s.hotkey = chord,
                None => problems.push("hotkey is not a valid key chord".to_string()),
            }
        }
        if let Some(v) = table.remove("max_clips") {
            read_limit(&v, "max_clips", &mut s.max_clips, problems);
        }
        if let Some(v) = table.remove("max_age_days") {
            read_limit(&v, "max_age_days", &mut s.max_age_days, problems);
        }
        if let Some(v) = table.remove("max_clip_mb") {
            match number(&v).filter(|&n| n > 0) {
                Some(n) => s.max_clip_mb = n,
                None => problems.push("max_clip_mb must be a positive number".to_string()),
            }
        }
        read_flag(&mut table, "autostart", &mut s.autostart, problems);
        read_flag(&mut table, "sync", &mut s.sync, problems);
        read_flag(&mut table, "ocr", &mut s.ocr, problems);
        read_flag(&mut table, "scripts", &mut s.scripts, problems);
        read_flag(&mut table, "update_check", &mut s.update_check, problems);
        if let Some(v) = table.remove("theme") {
            match v.as_str().and_then(Theme::parse) {
                Some(theme) => s.theme = theme,
                None => problems.push("theme must be system, light or dark".to_string()),
            }
        }
        if let Some(v) = table.remove("keys") {
            match v.as_table() {
                Some(keys) => s.keys = Keymap::from_table(keys, problems),
                None => problems.push("keys must be a table".to_string()),
            }
        }
        s.unknown = table;
        s
    }

    fn to_table(&self) -> Table {
        let mut t = self.unknown.clone();
        t.insert("hotkey".into(), Value::String(self.hotkey.clone()));
        t.insert("max_clips".into(), limit_value(self.max_clips));
        t.insert("max_age_days".into(), limit_value(self.max_age_days));
        t.insert(
            "max_clip_mb".into(),
            Value::Integer(self.max_clip_mb.into()),
        );
        t.insert("autostart".into(), Value::Boolean(self.autostart));
        t.insert("theme".into(), Value::String(self.theme.name().into()));
        t.insert("sync".into(), Value::Boolean(self.sync));
        t.insert("ocr".into(), Value::Boolean(self.ocr));
        t.insert("scripts".into(), Value::Boolean(self.scripts));
        t.insert("update_check".into(), Value::Boolean(self.update_check));
        t.insert("keys".into(), Value::Table(self.keys.to_table()));
        t
    }
}

fn number(value: &Value) -> Option<u32> {
    value.as_integer().and_then(|n| u32::try_from(n).ok())
}

// TOML has no null, so 0 stands for "no limit".
fn read_limit(value: &Value, name: &str, slot: &mut Option<u32>, problems: &mut Vec<String>) {
    match number(value) {
        Some(0) => *slot = None,
        Some(n) => *slot = Some(n),
        None => problems.push(format!("{name} must be a whole number, or 0 for no limit")),
    }
}

fn limit_value(limit: Option<u32>) -> Value {
    Value::Integer(limit.unwrap_or(0).into())
}

fn read_flag(table: &mut Table, name: &str, slot: &mut bool, problems: &mut Vec<String>) {
    if let Some(v) = table.remove(name) {
        match v.as_bool() {
            Some(on) => *slot = on,
            None => problems.push(format!("{name} must be true or false")),
        }
    }
}

// A file we could not parse is the user's last copy of their settings.
fn keep_unreadable_copy(path: &Path) {
    let Ok(bytes) = fs::read(path) else { return };
    let readable = std::str::from_utf8(&bytes).is_ok_and(|t| t.parse::<Table>().is_ok());
    if !readable {
        let _ = fs::write(path.with_extension("toml.bad"), bytes);
    }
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
        var("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| var("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .map(|d| d.join("hoardling"))
    };
    base.unwrap_or_else(|| PathBuf::from("data"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::Action;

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
        let table: Table = text.parse().unwrap();
        assert_eq!(table["flavour"].as_str(), Some("mint"));
        assert_eq!(table["extra"]["n"].as_integer(), Some(3));
        assert_eq!(table["theme"].as_str(), Some("light"));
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
}
