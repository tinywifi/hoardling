use crate::update::{Fetch, Update, UpdateError, latest};
use hoardling_sys::{Error, HotkeyProblem};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// What the system holds under Hoardling's name among the programs started at login.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginEntry {
    Missing,
    /// It starts this program, hidden.
    Current,
    /// It starts another copy or an old place.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginWas {
    Missing,
    Other,
    LeftOver,
    Unreadable(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginRepair {
    pub was: LoginWas,
    /// Why the repair did not work.
    pub failed: Option<String>,
}

/// `None` means there was nothing to repair. `set` is `Platform::set_autostart`.
///
/// A copy that was started again as administrator may belong to another account,
/// so it leaves the entry alone. With the switch off, an entry for another copy
/// is that copy's business.
pub fn check_login_entry(
    wanted: bool,
    found: Result<LoginEntry, Error>,
    restarted: bool,
    set: impl FnOnce(bool) -> Result<(), Error>,
) -> Option<LoginRepair> {
    if restarted {
        return None;
    }
    let was = match found {
        Ok(LoginEntry::Missing) if wanted => LoginWas::Missing,
        Ok(LoginEntry::Other) if wanted => LoginWas::Other,
        Ok(LoginEntry::Current) if !wanted => LoginWas::LeftOver,
        Ok(_) => return None,
        Err(e) => LoginWas::Unreadable(e.to_string()),
    };
    let failed = set(wanted).err().map(|e| e.to_string());
    Some(LoginRepair { was, failed })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Volume {
    Local,
    Removable,
    Network,
    Unknown,
}

impl Volume {
    /// `remote` is what `hoardling_sys::volume::is_remote` said.
    pub fn of(remote: io::Result<bool>, removable: bool) -> Volume {
        match remote {
            Ok(true) => Volume::Network,
            Ok(false) if removable => Volume::Removable,
            Ok(false) => Volume::Local,
            Err(_) => Volume::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryPlace {
    pub path: PathBuf,
    pub volume: Volume,
    pub open: bool,
    /// What to show next to the path. `None` when there is nothing to say.
    pub note: Option<&'static str>,
}

pub fn history_place(path: &Path, volume: Volume) -> HistoryPlace {
    let note = match volume {
        Volume::Local => None,
        Volume::Removable => Some(
            "The history is on a removable drive. Quit Hoardling before you take the drive out.",
        ),
        Volume::Network => Some(
            "The history is not opened because a network drive can damage it, so move the data folder to a drive in this computer.",
        ),
        Volume::Unknown => Some(
            "Hoardling could not tell what kind of drive holds the history. If it is a network drive, move the data folder to a drive in this computer.",
        ),
    };
    HistoryPlace {
        path: path.to_path_buf(),
        volume,
        open: volume != Volume::Network,
        note,
    }
}

/// Makes the folder if needed and writes a file in it. Do not call it for a
/// folder that `history_place` refused.
pub fn check_writable(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let probe = dir.join(format!("write-test-{}", std::process::id()));
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&probe)?;
    fs::remove_file(probe)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProblemKind {
    LoginEntry,
    Hotkey,
    Settings,
    DataFolder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub kind: ProblemKind,
    /// Safe for the log.
    pub text: &'static str,
    /// For the status screen only: it can name keys or folders.
    pub reason: String,
}

/// `settings` is `settings::Loaded::problem`, `data` the error of `check_writable`
/// and `hotkeys` the errors of `Platform::set_hotkey`.
pub fn start_problems(
    login: Option<&LoginRepair>,
    hotkeys: &[Error],
    settings: Option<&str>,
    data: Option<&io::Error>,
) -> Vec<Problem> {
    let mut problems = Vec::new();
    let mut add = |kind, text, reason| problems.push(Problem { kind, text, reason });
    if let Some(e) = data {
        add(
            ProblemKind::DataFolder,
            "Hoardling cannot save in its data folder. Check that you may write to it and that the drive is not full.",
            e.to_string(),
        );
    }
    if let Some(reason) = settings {
        add(
            ProblemKind::Settings,
            "Not all settings could be used. Correct the file settings.toml and start Hoardling again.",
            reason.to_string(),
        );
    }
    for e in hotkeys {
        let text = match e {
            Error::Hotkey(_, HotkeyProblem::Taken | HotkeyProblem::Reserved) => {
                "A hotkey is not available. Choose other keys in the settings."
            }
            _ => "A hotkey could not be set up. Choose other keys in the settings.",
        };
        add(ProblemKind::Hotkey, text, e.to_string());
    }
    if let Some(reason) = login.and_then(|repair| repair.failed.clone()) {
        add(
            ProblemKind::LoginEntry,
            "Start at login could not be set up. Turn the switch off and on again in the settings.",
            reason,
        );
    }
    problems
}

/// What caused this look at elevated mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Occasion {
    /// The hidden start at login.
    Login,
    /// A start by the person.
    Start,
    /// The switch was just turned on.
    TurnedOn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elevation {
    GoOn,
    Restart,
    /// Wanted, but the Windows prompt never appears by itself at login.
    NotAtLogin,
}

pub fn elevation(wanted: bool, elevated: bool, restarted: bool, occasion: Occasion) -> Elevation {
    // A restarted copy that is not elevated would otherwise ask for ever.
    if !wanted || elevated || restarted {
        Elevation::GoOn
    } else if occasion == Occasion::Login {
        Elevation::NotAtLogin
    } else {
        Elevation::Restart
    }
}

/// Marks the restarted copy. The folder follows it as the next argument.
pub const RESTARTED: &str = "--elevated";

/// The arguments for `elevate::restart_elevated`. The new process does not get
/// the environment, so it must be told the folder. `None` if the folder's name
/// is not valid text.
pub fn restart_args(data: &Path) -> Option<[String; 2]> {
    let data = std::path::absolute(data).ok()?;
    Some([
        RESTARTED.to_string(),
        data.into_os_string().into_string().ok()?,
    ])
}

/// A restarted copy can be quicker than the old one is to leave. It should try
/// to claim the folder again instead of handing over to the copy that is closing.
pub fn claim_again(restarted: bool, waited: Duration) -> bool {
    restarted && waited < Duration::from_secs(10)
}

/// What an elevated Hoardling does not do, because it would lend other programs
/// its rights. The command channel is limited by `instance` itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feature {
    OutsideProgram,
    OutsideEditor,
    ScriptPrograms,
}

pub fn refusal(feature: Feature, elevated: bool) -> Option<&'static str> {
    elevated.then_some(match feature {
        Feature::OutsideProgram => {
            "Hoardling runs as administrator and does not start other programs. Turn that mode off to use them."
        }
        Feature::OutsideEditor => {
            "Hoardling runs as administrator and does not open an outside editor. Edit the clip here or turn that mode off."
        }
        Feature::ScriptPrograms => {
            "Hoardling runs as administrator, so scripts cannot start programs. Turn that mode off to let them."
        }
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElevatedPaste {
    Ask,
    GoOn,
    Refuse(&'static str),
}

pub const ASK_ELEVATED_PASTE: &str =
    "This window belongs to a program that runs as administrator. Paste into it?";

/// The answers about administrator windows, one for each program, kept until
/// Hoardling quits.
#[derive(Debug, Default)]
pub struct ElevatedPastes(HashMap<PathBuf, bool>);

impl ElevatedPastes {
    /// `program` is `None` when nobody can tell which it is, and then it asks
    /// every time.
    pub fn check(
        &self,
        program: Option<&Path>,
        target_elevated: bool,
        elevated: bool,
    ) -> ElevatedPaste {
        if !target_elevated {
            return ElevatedPaste::GoOn;
        }
        if !elevated {
            return ElevatedPaste::Refuse(
                "Windows does not let Hoardling paste into an administrator window. Press Ctrl+V there, or turn on the administrator mode.",
            );
        }
        match program.and_then(|program| self.0.get(program)) {
            Some(true) => ElevatedPaste::GoOn,
            Some(false) => ElevatedPaste::Refuse(
                "Nothing was pasted, because you said no for this program. Restart Hoardling to be asked again.",
            ),
            None => ElevatedPaste::Ask,
        }
    }

    pub fn answer(&mut self, program: Option<&Path>, paste: bool) {
        if let Some(program) = program {
            self.0.insert(program.to_path_buf(), paste);
        }
    }
}

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Holds the time of the last try and the newest release date seen.
const UPDATE_FILE: &str = "update-check";

#[derive(Debug, PartialEq, Eq)]
pub enum Checked {
    UpToDate,
    Newer(Update),
    /// The server sent a release older than one it sent before.
    Older,
    Failed(String),
}

/// `None` when no check is due, and then nothing is fetched. Blocks, so call it
/// from the worker when it is idle. It downloads only the release information.
pub fn check_for_update(
    enabled: bool,
    data: &Path,
    now: SystemTime,
    fetch: &dyn Fetch,
    key: &str,
    current: &str,
) -> Option<Checked> {
    if !enabled {
        return None;
    }
    let file = data.join(UPDATE_FILE);
    let before = fs::read_to_string(&file).unwrap_or_default();
    let mut lines = before.lines();
    let last = lines
        .next()
        .and_then(|line| line.parse().ok())
        .and_then(|secs| UNIX_EPOCH.checked_add(Duration::from_secs(secs)));
    if !update_due(last, now) {
        return None;
    }
    let seen = lines.next().unwrap_or_default();
    let secs = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let record = |date: &str| fs::write(&file, format!("{secs}\n{date}\n"));
    // Written first: without it, every idle moment would try again.
    if let Err(e) = record(seen) {
        return Some(Checked::Failed(format!(
            "cannot note the time of the check: {e}"
        )));
    }
    let checked = latest(fetch, key).and_then(|release| {
        // Dates are year, month, day, so they sort as text.
        if release.date.as_str() < seen {
            return Ok(Checked::Older);
        }
        // Losing the date only weakens the next comparison.
        let _ = record(&release.date);
        let update = release.newer_than(current)?;
        Ok(update.map_or(Checked::UpToDate, Checked::Newer))
    });
    Some(checked.unwrap_or_else(|e: UpdateError| Checked::Failed(e.to_string())))
}

// A last try in the future means the clock was set back. Waiting for it to catch
// up could take years.
fn update_due(last: Option<SystemTime>, now: SystemTime) -> bool {
    last.is_none_or(|last| now.duration_since(last).map_or(true, |since| since >= DAY))
}

/// What the Win+V switch shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WinVSwitch {
    pub on: bool,
    pub note: Option<String>,
}

/// `taken` is `win_v::state()`, and `registered` whether registering Win+V as a
/// hotkey worked.
pub fn win_v_switch(taken: Result<bool, Error>, registered: bool) -> WinVSwitch {
    let (on, note) = match taken {
        Ok(false) => (false, None),
        Ok(true) if registered => (true, None),
        Ok(true) => (
            true,
            Some(
                "Win+V is not free yet. Sign out and sign in again. If that does not help, another program uses it."
                    .to_string(),
            ),
        ),
        Err(e) => (false, Some(format!("Hoardling cannot read the Win+V setting: {e}"))),
    };
    WinVSwitch { on, note }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minisign::{KeyAlgorithm, KeyPair};
    use std::cell::Cell;

    fn os(text: &str) -> Error {
        Error::Os(text.into())
    }

    #[test]
    fn login_entry_is_repaired() {
        use LoginEntry::{Current, Missing, Other};
        for (wanted, found, was) in [
            (true, Missing, Some(LoginWas::Missing)),
            (true, Other, Some(LoginWas::Other)),
            (true, Current, None),
            (false, Current, Some(LoginWas::LeftOver)),
            (false, Missing, None),
            (false, Other, None),
        ] {
            let mut set = None;
            let repair = check_login_entry(wanted, Ok(found), false, |on| {
                set = Some(on);
                Ok(())
            });
            assert_eq!(set, was.is_some().then_some(wanted), "{wanted} {found:?}");
            let want = was.map(|was| LoginRepair { was, failed: None });
            assert_eq!(repair, want, "{wanted} {found:?}");
        }
    }

    #[test]
    fn no_entry_is_made_while_the_switch_is_off() {
        let repair = check_login_entry(false, Err(os("denied")), false, |on| {
            assert!(!on);
            Ok(())
        });
        assert_eq!(repair.unwrap().was, LoginWas::Unreadable("denied".into()));
    }

    #[test]
    fn a_restarted_copy_leaves_the_login_entry_alone() {
        let found = Ok(LoginEntry::Missing);
        assert_eq!(
            check_login_entry(true, found, true, |_| panic!("changed")),
            None
        );
    }

    #[test]
    fn failed_start_is_shown_with_its_reason() {
        let repair = check_login_entry(true, Ok(LoginEntry::Missing), false, |_| Err(os("no")));
        let hotkey = Error::Hotkey("Alt+V".into(), HotkeyProblem::Taken);
        let data = io::Error::other("disk full");
        let found = start_problems(repair.as_ref(), &[hotkey], Some("bad line 3"), Some(&data));
        let got: Vec<_> = found.iter().map(|p| (p.kind, p.reason.as_str())).collect();
        assert_eq!(
            got,
            [
                (ProblemKind::DataFolder, "disk full"),
                (ProblemKind::Settings, "bad line 3"),
                (
                    ProblemKind::Hotkey,
                    "Alt+V is already used by another program or hotkey"
                ),
                (ProblemKind::LoginEntry, "no"),
            ]
        );
        assert!(found.iter().all(|p| !p.text.contains("Alt+V")));
    }

    #[test]
    fn a_good_start_has_no_problems() {
        let repair = check_login_entry(true, Ok(LoginEntry::Missing), false, |_| Ok(()));
        assert_eq!(start_problems(repair.as_ref(), &[], None, None), []);
    }

    #[test]
    fn network_folder_is_refused_with_its_path() {
        let path = Path::new("share/data");
        let place = history_place(path, Volume::of(Ok(true), false));
        assert!(!place.open);
        assert_eq!(place.path, path);
        assert!(place.note.unwrap().contains("network drive"));
    }

    #[test]
    fn other_drives_are_opened_each_with_its_own_answer() {
        let local = history_place(Path::new("d"), Volume::of(Ok(false), false));
        let removable = history_place(Path::new("d"), Volume::of(Ok(false), true));
        let unknown = history_place(
            Path::new("d"),
            Volume::of(Err(io::ErrorKind::Other.into()), false),
        );
        assert!(local.open && removable.open && unknown.open);
        assert_eq!(local.note, None);
        assert!(removable.note.is_some() && unknown.note.is_some());
        assert_ne!(removable.note, unknown.note);
    }

    #[test]
    fn a_folder_that_cannot_be_written_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let new = dir.path().join("made");
        check_writable(&new).unwrap();
        assert_eq!(fs::read_dir(&new).unwrap().count(), 0);
        let file = dir.path().join("file");
        fs::write(&file, "").unwrap();
        assert!(check_writable(&file.join("data")).is_err());
    }

    #[test]
    fn elevation_never_happens_by_itself_at_login() {
        use Elevation::{GoOn, NotAtLogin, Restart};
        use Occasion::{Login, Start, TurnedOn};
        assert_eq!(elevation(true, false, false, Login), NotAtLogin);
        assert_eq!(elevation(true, false, false, Start), Restart);
        assert_eq!(elevation(true, false, false, TurnedOn), Restart);
        assert_eq!(elevation(false, false, false, Start), GoOn);
        assert_eq!(elevation(true, true, false, Start), GoOn);
        assert_eq!(elevation(true, false, true, Start), GoOn);
    }

    #[test]
    fn restart_names_the_whole_data_folder() {
        let [mark, folder] = restart_args(Path::new("data")).unwrap();
        assert_eq!(mark, RESTARTED);
        assert!(Path::new(&folder).is_absolute());
        assert!(claim_again(true, Duration::ZERO));
        assert!(!claim_again(true, Duration::from_secs(10)));
        assert!(!claim_again(false, Duration::ZERO));
    }

    #[test]
    fn elevated_mode_refuses_programs() {
        for feature in [
            Feature::OutsideProgram,
            Feature::OutsideEditor,
            Feature::ScriptPrograms,
        ] {
            assert!(refusal(feature, true).is_some());
            assert_eq!(refusal(feature, false), None);
        }
    }

    #[test]
    fn an_administrator_window_is_asked_about_once() {
        let mut pastes = ElevatedPastes::default();
        let (a, b) = (Some(Path::new("a.exe")), Some(Path::new("b.exe")));
        assert_eq!(pastes.check(a, false, false), ElevatedPaste::GoOn);
        assert!(matches!(
            pastes.check(a, true, false),
            ElevatedPaste::Refuse(_)
        ));
        assert_eq!(pastes.check(a, true, true), ElevatedPaste::Ask);
        pastes.answer(a, true);
        assert_eq!(pastes.check(a, true, true), ElevatedPaste::GoOn);
        assert_eq!(pastes.check(b, true, true), ElevatedPaste::Ask);
        pastes.answer(b, false);
        assert!(matches!(
            pastes.check(b, true, true),
            ElevatedPaste::Refuse(_)
        ));
        pastes.answer(None, true);
        assert_eq!(pastes.check(None, true, true), ElevatedPaste::Ask);
    }

    // Answers like the download server, with a signed manifest.
    struct Site {
        manifest: String,
        signature: String,
        asked: Cell<usize>,
    }

    impl Site {
        fn new(pair: &KeyPair, version: &str, date: &str) -> Site {
            let platform = if cfg!(target_os = "macos") {
                "macos"
            } else if cfg!(target_arch = "aarch64") {
                "windows-aarch64"
            } else {
                "windows-x86_64"
            };
            let hash = "0".repeat(64);
            let manifest = format!(
                "version = \"{version}\"\ndate = {date}\n[{platform}]\nfile = \"a.exe\"\n\
                 size = 1\nsha256 = \"{hash}\"\nurl = \"https://example.com/a.exe\"\n"
            );
            let signature = minisign::sign(None, &pair.sk, manifest.as_bytes(), None, None)
                .unwrap()
                .into_string();
            Site {
                manifest,
                signature,
                asked: Cell::new(0),
            }
        }
    }

    impl Fetch for Site {
        fn get(&self, url: &str, _: usize) -> Result<Vec<u8>, UpdateError> {
            self.asked.set(self.asked.get() + 1);
            let page = if url.ends_with(".minisig") {
                &self.signature
            } else {
                &self.manifest
            };
            Ok(page.clone().into_bytes())
        }
    }

    fn pair() -> (KeyPair, String) {
        let pair = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
        let key = pair.pk.to_base64();
        (pair, key)
    }

    #[test]
    fn update_check_runs_once_a_day() {
        let dir = tempfile::tempdir().unwrap();
        let (pair, key) = pair();
        let site = Site::new(&pair, "1.0.0", "2026-05-01");
        let start = UNIX_EPOCH + 100 * DAY;
        let check = |on, now| check_for_update(on, dir.path(), now, &site, &key, "1.0.0");
        let second = Duration::from_secs(1);

        assert_eq!(check(false, start), None);
        assert_eq!(site.asked.get(), 0);
        assert_eq!(check(true, start), Some(Checked::UpToDate));
        assert_eq!(check(true, start + DAY - second), None);
        assert_eq!(check(true, start + DAY), Some(Checked::UpToDate));
        // Asleep for a week, then a clock set back.
        assert!(check(true, start + 8 * DAY).is_some());
        assert!(check(true, start + 2 * DAY).is_some());
        assert_eq!(check(true, start + 2 * DAY + second), None);
    }

    #[test]
    fn a_failed_try_counts_and_an_old_release_is_noticed() {
        let dir = tempfile::tempdir().unwrap();
        let (pair, key) = pair();
        let start = UNIX_EPOCH + 100 * DAY;
        let check = |site: &Site, days: u32| {
            check_for_update(true, dir.path(), start + days * DAY, site, &key, "1.0.0")
        };

        let newer = Site::new(&pair, "1.1.0", "2026-05-01");
        assert!(matches!(check(&newer, 0), Some(Checked::Newer(u)) if u.version == "1.1.0"));
        let forged = Site::new(&self::pair().0, "9.0.0", "2027-01-01");
        assert!(matches!(check(&forged, 1), Some(Checked::Failed(_))));
        assert_eq!(check(&forged, 1), None);
        let old = Site::new(&pair, "1.0.5", "2026-04-01");
        assert_eq!(check(&old, 2), Some(Checked::Older));
        assert_eq!(check(&old, 3), Some(Checked::Older));
    }

    #[test]
    fn win_v_shows_the_real_state() {
        assert!(!win_v_switch(Ok(false), true).on);
        assert_eq!(
            win_v_switch(Ok(true), true),
            WinVSwitch {
                on: true,
                note: None
            }
        );
        let waiting = win_v_switch(Ok(true), false);
        assert!(waiting.on && waiting.note.unwrap().contains("sign in again"));
        let broken = win_v_switch(Err(os("denied")), false);
        assert!(!broken.on && broken.note.unwrap().contains("denied"));
    }
}
