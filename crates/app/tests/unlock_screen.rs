// As in parts.rs: the app is built without an edition of the Slint language.
#![allow(deprecated)]

// No message of a test here may hold a typed password, so passwords are compared with `assert!` and
// the log of the calls says only which one it was.

use std::cell::{Cell, RefCell};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use hoardling::lang::Lang;
use hoardling_core::lock::{self, LockError};
use hoardling_core::{Error, Store};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery, mock_elapsed_time};
use slint::language::ColorScheme;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Key, Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{
    ComponentHandle, LogicalPosition, ModelRc, PhysicalSize, PlatformError, Rgb8Pixel,
    SharedString, VecModel,
};

slint::slint! {
    import { Theme } from "../ui/theme.slint";
    import { Describe, Descriptions, Help } from "../ui/describe.slint";
    import { QuietLabel } from "../ui/parts.slint";
    import { Password, Passwords, Unlock, UnlockPage, UnlockScreen } from "../ui/unlock.slint";

    export { Describe, Help, Passwords, Theme, Unlock, UnlockPage }

    export struct KeyHint { key: string, action: string }

    component KeyHelp inherits HorizontalLayout {
        in property <KeyHint> hint;
        spacing: 5px;

        QuietLabel {
            text: root.hint.key;
            color: Theme.text;
        }

        QuietLabel { text: root.hint.action; }
    }

    // The frame as far as this screen needs it, with a stand-in for its footer.
    export component Sheet inherits Window {
        in property <[KeyHint]> keys;
        in-out property <string> other <=> other-field.text;
        callback closed();

        public function open() {
            screen.open();
        }

        public function focus-other() {
            other-field.focus();
        }

        preferred-width: 720px;
        preferred-height: 393px;
        default-font-size: Theme.body;
        forward-focus: frame;
        background: Theme.surface;

        Descriptions {
            frame := FocusScope {
                focus-on-click: false;
                focus-on-tab-navigation: false;
                key-pressed(event) => {
                    if event.text == Key.Escape {
                        if !screen.escape() {
                            root.closed();
                        }
                        return accept;
                    }
                    return reject;
                }

                VerticalLayout {
                    screen := UnlockScreen { }

                    Rectangle {
                        height: 1px;
                        background: Theme.line;
                    }

                    Rectangle {
                        height: 32px;

                        HorizontalLayout {
                            alignment: start;
                            padding-left: Theme.edge;
                            spacing: 2 * Theme.gap;

                            for shown in root.keys: KeyHelp { hint: shown; }
                        }
                    }
                }

                // A field of another program, as far as copying goes.
                other-field := TextInput {
                    accessible-role: none;
                    width: 0;
                    height: 0;
                }
            }
        }
    }

    // The field by itself, as another screen would use it.
    export component Alone inherits Window {
        in property <Help> help;
        in property <Help> show-help;
        in property <string> busy <=> field.busy;
        out property <string> typed <=> field.text;
        out property <bool> shown <=> field.shown;
        callback accepted <=> field.accepted;

        public function refuse(why: string) {
            field.refuse(why);
        }

        public function focus-other() {
            other-field.focus();
        }

        preferred-width: 480px;
        preferred-height: 200px;
        default-font-size: Theme.body;

        Descriptions {
            VerticalLayout {
                alignment: start;

                field := Password {
                    help: root.help;
                    show: root.show-help;
                }

                other-field := TextInput { }
            }
        }
    }
}

const PASSWORD: &str = "correct horse battery";
const OTHER: &str = "something else";
const KEY_FILE: &str = "history.db.key";

fn wait(millis: u64) {
    mock_elapsed_time(Duration::from_millis(millis));
}

fn send(window: &impl ComponentHandle, event: WindowEvent) {
    window.window().dispatch_event(event);
    wait(1);
}

fn press(window: &impl ComponentHandle, key: impl Into<SharedString>) {
    let text = key.into();
    send(window, WindowEvent::KeyPressed { text: text.clone() });
    send(window, WindowEvent::KeyReleased { text });
    // What a button does, it does a moment later.
    wait(5);
}

fn type_text(window: &impl ComponentHandle, text: &str) {
    for letter in text.chars() {
        press(window, letter);
    }
}

fn press_control(window: &impl ComponentHandle, letter: char) {
    let text = SharedString::from(Key::Control);
    send(window, WindowEvent::KeyPressed { text: text.clone() });
    press(window, letter);
    send(window, WindowEvent::KeyReleased { text });
}

fn middle(element: &ElementHandle) -> LogicalPosition {
    let (at, size) = (element.absolute_position(), element.size());
    LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0)
}

fn mouse_down(window: &impl ComponentHandle, element: &ElementHandle) {
    let (position, button) = (middle(element), PointerEventButton::Left);
    send(window, WindowEvent::PointerMoved { position });
    send(window, WindowEvent::PointerPressed { position, button });
}

fn mouse_up(window: &impl ComponentHandle, element: &ElementHandle) {
    let (position, button) = (middle(element), PointerEventButton::Left);
    send(window, WindowEvent::PointerReleased { position, button });
    wait(5);
}

fn click(window: &impl ComponentHandle, element: &ElementHandle) {
    mouse_down(window, element);
    mouse_up(window, element);
}

fn all(window: &impl ComponentHandle, role: AccessibleRole) -> Vec<ElementHandle> {
    ElementQuery::from_root(window)
        .match_accessible_role(role)
        .find_all()
}

fn labels(window: &impl ComponentHandle, role: AccessibleRole) -> Vec<String> {
    all(window, role)
        .iter()
        .filter_map(|part| part.accessible_label())
        .map(String::from)
        .collect()
}

fn part(window: &impl ComponentHandle, role: AccessibleRole, label: &str) -> ElementHandle {
    all(window, role)
        .into_iter()
        .find(|part| part.accessible_label().is_some_and(|name| name == label))
        .unwrap_or_else(|| panic!("no {role:?} {label}: {:?}", labels(window, role)))
}

/// What a screen reader is told about all there is in the window.
fn told(window: &impl ComponentHandle) -> Vec<SharedString> {
    ElementQuery::from_root(window)
        .match_descendants()
        .find_all()
        .iter()
        .flat_map(|part| {
            [
                part.accessible_label(),
                part.accessible_value(),
                part.accessible_description(),
                part.accessible_placeholder_text(),
            ]
        })
        .flatten()
        .collect()
}

/// The text of the focused field as Slint hands it to Windows and macOS: that of the first text
/// field inside the part that has a role. The testing backend cannot tell which one it is.
fn handed_to_the_system(window: &impl ComponentHandle) -> SharedString {
    use slint::private_unstable_api::re_exports::{
        ItemRef, ItemTreeNode, TextInput, WindowInner, vtable::VRc,
    };
    let focused = WindowInner::from_pub(window.window())
        .focus_item
        .borrow()
        .upgrade()
        .expect("nothing has the focus");
    let tree = VRc::borrow_pin(focused.item_tree());
    let tree = tree.as_ref();
    let nodes = tree.get_item_tree();
    let mut wrapper = focused.index();
    while tree.accessible_role(wrapper) == AccessibleRole::None {
        wrapper = nodes[wrapper as usize].parent_index();
    }
    let mut open = vec![wrapper];
    while let Some(at) = open.pop() {
        if let ItemTreeNode::Item {
            children_index,
            children_count,
            ..
        } = &nodes[at as usize]
        {
            let item = tree.get_item_ref(at);
            if let Some(input) = ItemRef::downcast_pin::<TextInput>(item) {
                return input.text();
            }
            open.extend((*children_index..children_index + children_count).rev());
        }
    }
    panic!("no text field in the focused part");
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

/// The words of `say.unlock`, or the same ones several times over, for a language that needs more.
struct Speech {
    lang: Lang,
    times: usize,
}

impl Speech {
    fn say(&self, key: &str) -> String {
        let file = match key {
            "plain-copy" => "D:\\Hoardling\\history.db.old",
            _ => KEY_FILE,
        };
        let words = self.lang.say(&format!("unlock.{key}"), &[("file", file)]);
        vec![words; self.times].join(" ")
    }

    fn count(&self, key: &str, count: u64) -> String {
        let folder = [("folder", "D:\\Backups")];
        let words = self.lang.count(&format!("unlock.{key}"), count, &folder);
        vec![words; self.times].join(" ")
    }
}

/// `label` and `about` are keys, `about` may be empty.
fn words(speech: &Speech, label: &str, about: &str) -> Help {
    let say = |key: &str| match key {
        "" => SharedString::new(),
        _ => speech.say(key).into(),
    };
    Help {
        label: say(label),
        description: say(about),
        cost: SharedString::new(),
    }
}

/// Everything that stays the same on all pages.
fn texts(sheet: &Sheet, speech: &Speech) {
    let data = sheet.global::<Unlock>();
    let say = |key: &str| SharedString::from(speech.say(key));
    data.set_show_help(words(speech, "show", "show-about"));
    data.set_checking_words(say("checking"));
    data.set_empty_words(say("empty"));
    data.set_differ_words(say("differ"));
    data.set_forget_words(say("on.forget"));
    data.set_password_help(words(speech, "password", ""));
    data.set_unlock_help(words(speech, "unlock", ""));
    data.set_forgot_help(words(speech, "forgot", ""));
    data.set_again_help(words(speech, "shut.again", ""));
    data.set_folder_help(words(speech, "shut.folder", ""));
    data.set_aside_help(words(speech, "shut.aside", ""));
    data.set_aside_yes_help(words(speech, "aside.yes", ""));
    data.set_login_help(words(speech, "home.login", "home.login-about"));
    data.set_change_help(words(speech, "change.start", ""));
    data.set_off_help(words(speech, "home.off", "home.off-about"));
    data.set_repeat_help(words(speech, "on.repeat", ""));
    data.set_encrypt_help(words(speech, "on.start", ""));
    data.set_old_help(words(speech, "change.old", ""));
    data.set_change_yes_help(words(speech, "change.start", ""));
    data.set_off_yes_help(words(speech, "off.start", ""));
}

/// The words for each reason that keeps a history shut. There is no arm for all the others, so a new
/// error cannot go without words. `None` means that the page of the password stays.
fn shut_words(error: &LockError) -> Option<&'static str> {
    match error {
        LockError::WrongPassword | LockError::WrongKey => None,
        LockError::KeyDoesNotFit => Some("shut.key-does-not-fit"),
        LockError::KeyFileMissing => Some("shut.key-missing"),
        LockError::KeyFileDamaged => Some("shut.key-damaged"),
        LockError::InUse => Some("shut.in-use"),
        LockError::Db(e) if trouble(e, e.sqlite_error_code()) == Trouble::InUse => {
            Some("shut.in-use")
        }
        LockError::Db(_) | LockError::Io(_) | LockError::CopyFailed => Some("shut.unreadable"),
    }
}

/// The same for turning encryption on or off.
fn failed_words(error: &LockError) -> &'static str {
    let trouble = match error {
        LockError::Db(e) => trouble(e, e.sqlite_error_code()),
        LockError::Io(e) if e.kind() == std::io::ErrorKind::StorageFull => Trouble::Full,
        LockError::InUse => Trouble::InUse,
        LockError::CopyFailed => return "fail.copy",
        LockError::Io(_)
        | LockError::WrongPassword
        | LockError::WrongKey
        | LockError::KeyDoesNotFit
        | LockError::KeyFileMissing
        | LockError::KeyFileDamaged => Trouble::Other,
    };
    match trouble {
        Trouble::Full => "fail.full",
        Trouble::InUse => "fail.in-use",
        Trouble::Damage => "fail.damaged",
        Trouble::Other => "fail.unexpected",
    }
}

fn opening_words(error: &Error) -> &'static str {
    match error {
        Error::NewerSchema { .. } => "shut.newer",
        Error::Db(e) if trouble(e, e.sqlite_error_code()) == Trouble::InUse => "shut.in-use",
        Error::Db(_) | Error::Io(_) | Error::Query(_) => "shut.unreadable",
    }
}

#[derive(PartialEq)]
enum Trouble {
    InUse,
    Full,
    Damage,
    Other,
}

/// By its name, because this package does not know the crate that the code comes from. A damaged page
/// that `encrypt` meets has no code of its own, only the text that SQLite has for it.
fn trouble(error: &impl std::fmt::Display, code: Option<impl std::fmt::Debug>) -> Trouble {
    match code.map(|code| format!("{code:?}")).as_deref() {
        Some("DatabaseBusy" | "DatabaseLocked") => Trouble::InUse,
        Some("DiskFull") => Trouble::Full,
        Some("DatabaseCorrupt" | "NotADatabase") => Trouble::Damage,
        _ if error.to_string().contains("malformed") => Trouble::Damage,
        _ => Trouble::Other,
    }
}

struct Fixture {
    sheet: Sheet,
    speech: Speech,
    calls: Rc<RefCell<Vec<String>>>,
}

impl Fixture {
    fn new() -> Self {
        i_slint_backend_testing::init_no_event_loop();
        Self::on_this_platform("en", 1)
    }

    fn on_this_platform(code: &str, times: usize) -> Self {
        let lang = Lang::new(code, &[]);
        let speech = Speech { lang, times };
        let sheet = Sheet::new().unwrap();
        texts(&sheet, &speech);

        let calls = Rc::new(RefCell::new(Vec::<String>::new()));
        let which = |password: SharedString| match password.as_str() {
            PASSWORD => "the password",
            OTHER => "the other one",
            "" => "nothing",
            _ => "a wrong text",
        };
        let data = sheet.global::<Unlock>();
        macro_rules! log {
            ($on:ident, || $what:expr) => {{
                let log = calls.clone();
                data.$on(move || log.borrow_mut().push($what.into()));
            }};
            ($on:ident, |$($arg:ident),+| $what:expr) => {{
                let log = calls.clone();
                data.$on(move |$($arg),+| {
                    log.borrow_mut().push($what.into());
                    Default::default()
                });
            }};
        }
        log!(on_unlock, |password| format!("unlock {}", which(password)));
        log!(on_again, || "again");
        log!(on_open_folder, || "open-folder");
        log!(on_ask_aside, || "ask-aside");
        log!(on_start_new, || "start-new");
        log!(on_login, |on| format!("login {on}"));
        log!(on_open, |page| format!("open {page:?}"));
        log!(on_encrypt, |password| format!(
            "encrypt {}",
            which(password)
        ));
        log!(on_change, |old, new| format!(
            "change {} to {}",
            which(old),
            which(new)
        ));
        log!(on_decrypt, |password| format!(
            "decrypt {}",
            which(password)
        ));
        log!(on_stop, || "stop");
        log!(on_more, || "more");
        log!(on_back, || "back");
        let log = calls.clone();
        sheet.on_closed(move || log.borrow_mut().push("closed".into()));

        sheet.show().unwrap();
        send(&sheet, WindowEvent::WindowActiveChanged(true));
        Self {
            sheet,
            speech,
            calls,
        }
    }

    fn data(&self) -> Unlock<'_> {
        self.sheet.global::<Unlock>()
    }

    fn say(&self, key: &str) -> String {
        self.speech.say(key)
    }

    fn show(&self, state: &str) {
        self.fill(state);
        self.type_for(state);
    }

    /// Fills a page the way the feature does, and shows it. The names are those of the pictures.
    fn fill(&self, state: &str) {
        let data = self.data();
        let lines = |lines: &[&str]| {
            let lines = lines.iter().map(|key| self.say(key).into());
            data.set_lines(model(lines.collect()));
        };
        let back = |key: &str| data.set_back_help(words(&self.speech, key, ""));
        back("back");
        data.set_notice("".into());
        data.set_more_help(Help::default());
        data.set_stop_help(Help::default());
        data.set_failed(state.starts_with("failed"));
        data.set_progress(-1.0);
        data.set_stopping(false);
        data.set_old_needed(true);
        let new = if state.starts_with("change") {
            "change.new"
        } else {
            "password"
        };
        let about = if state.starts_with("on") || state.starts_with("change") {
            "on.hint"
        } else {
            ""
        };
        data.set_new_help(words(&self.speech, new, about));

        let page = match state {
            "locked" | "wrong" | "checking" | "shown" => {
                lines(&["locked", "not-recording"]);
                UnlockPage::Locked
            }
            "login-refused" => {
                lines(&["login-refused", "not-recording"]);
                data.set_notice(self.say("plain-copy").into());
                UnlockPage::Locked
            }
            "gone" => {
                lines(&["gone", "not-recording"]);
                UnlockPage::Locked
            }
            "key-missing" | "key-damaged" | "key-does-not-fit" | "newer" | "in-use"
            | "unreadable" => {
                lines(&[&format!("shut.{state}"), "shut.unchanged"]);
                let aside = match state {
                    "newer" | "in-use" => Help::default(),
                    _ => words(&self.speech, "shut.aside", ""),
                };
                data.set_aside_help(aside);
                UnlockPage::Shut
            }
            "aside" => {
                lines(&["aside.question", "aside.needs-password", "aside.plain"]);
                UnlockPage::Aside
            }
            "home" => {
                lines(&["home.is-on"]);
                UnlockPage::Home
            }
            "on" | "on-differ" => {
                lines(&["on.about", "on.not-protected"]);
                data.set_notice(self.speech.count("on.backups", 5).into());
                UnlockPage::On
            }
            "change" | "change-wrong" => {
                lines(&[]);
                UnlockPage::Change
            }
            "change-login" => {
                lines(&["change.login-is-enough"]);
                data.set_old_needed(false);
                UnlockPage::Change
            }
            "off" => {
                lines(&["off.about"]);
                UnlockPage::Off
            }
            "running" | "running-progress" | "stopping" => {
                lines(&["running.encrypting", "running.later"]);
                if state != "running" {
                    data.set_stop_help(words(&self.speech, "running.stop", ""));
                    data.set_progress(0.4);
                }
                if state == "stopping" {
                    lines(&["running.stopping"]);
                    data.set_stopping(true);
                }
                UnlockPage::Running
            }
            "encrypted" => {
                back("done");
                let backups = self.speech.count("message.backups", 5);
                data.set_lines(model(vec![
                    self.say("message.encrypted").into(),
                    backups.into(),
                ]));
                data.set_more_help(Help {
                    label: self.speech.count("message.delete", 5).into(),
                    ..Help::default()
                });
                UnlockPage::Message
            }
            "failed-full" => {
                lines(&["fail.full", "fail.unchanged"]);
                UnlockPage::Message
            }
            _ => panic!("no state {state}"),
        };
        data.set_page(page);
        wait(1);
        self.sheet.invoke_open();
        wait(5);
        wait(5);
    }

    /// What a person does on the page to come into this state.
    fn type_for(&self, state: &str) {
        match state {
            "wrong" => {
                type_text(&self.sheet, OTHER);
                self.answer(&self.say("wrong"));
            }
            "checking" => {
                type_text(&self.sheet, OTHER);
                self.data().set_checking(true);
            }
            "shown" => type_text(&self.sheet, "Lamp 1l O0 river ox"),
            "on-differ" => {
                type_text(&self.sheet, PASSWORD);
                press(&self.sheet, Key::Return);
                type_text(&self.sheet, OTHER);
                press(&self.sheet, Key::Return);
            }
            "change-wrong" => {
                type_text(&self.sheet, OTHER);
                self.answer(&self.say("wrong"));
            }
            _ => {}
        }
    }

    /// What the feature does while the key is computed and after it.
    fn answer(&self, wrong: &str) {
        self.data().set_checking(true);
        wait(1);
        self.data().set_wrong(wrong.into());
        self.data().set_checking(false);
        wait(1);
    }

    fn reads(&self, text: &str) -> bool {
        labels(&self.sheet, AccessibleRole::Text)
            .iter()
            .any(|read| read == text)
    }

    fn focused(&self) -> String {
        let subject = self.sheet.global::<Describe>().get_subject();
        subject.help.label.into()
    }

    fn calls(&self) -> Vec<String> {
        self.calls.take()
    }
}

const NOTHING: [&str; 0] = [];

#[test]
fn a_locked_history_starts_in_the_field_and_says_that_nothing_is_recorded() {
    let fixture = Fixture::new();
    fixture.show("locked");
    assert_eq!(fixture.focused(), "Password");
    assert!(fixture.reads("Nothing you copy is recorded until the history is open."));

    press(&fixture.sheet, Key::Return);
    assert_eq!(fixture.calls(), NOTHING);
    assert!(fixture.reads("Type a password."));

    type_text(&fixture.sheet, PASSWORD);
    assert!(!fixture.reads("Type a password."));
    press(&fixture.sheet, Key::Return);
    assert_eq!(fixture.calls(), ["unlock the password"]);
    let unlock = part(&fixture.sheet, AccessibleRole::Button, "Unlock");
    click(&fixture.sheet, &unlock);
    assert_eq!(fixture.calls(), ["unlock the password"]);

    press(&fixture.sheet, Key::Escape);
    assert_eq!(fixture.calls(), ["closed"]);
}

#[test]
fn a_password_is_sent_once_and_the_page_stays_usable() {
    let fixture = Fixture::new();
    fixture.show("locked");
    type_text(&fixture.sheet, PASSWORD);
    press(&fixture.sheet, Key::Return);
    assert_eq!(fixture.calls(), ["unlock the password"]);
    fixture.data().set_checking(true);
    wait(1);
    assert!(fixture.reads("Checking the password."));

    press(&fixture.sheet, Key::Return);
    let unlock = part(&fixture.sheet, AccessibleRole::Button, "Unlock");
    assert_eq!(unlock.accessible_enabled(), Some(false));
    click(&fixture.sheet, &unlock);
    assert_eq!(fixture.calls(), NOTHING);

    let forgot = part(
        &fixture.sheet,
        AccessibleRole::Button,
        "I forgot the password",
    );
    click(&fixture.sheet, &forgot);
    press(&fixture.sheet, Key::Escape);
    assert_eq!(fixture.calls(), ["ask-aside", "closed"]);
}

#[test]
fn a_held_enter_sends_nothing_again() {
    let fixture = Fixture::new();
    fixture.show("locked");
    type_text(&fixture.sheet, PASSWORD);
    let text = SharedString::from(Key::Return);
    send(
        &fixture.sheet,
        WindowEvent::KeyPressRepeated { text: text.clone() },
    );
    assert_eq!(fixture.calls(), NOTHING);
    send(&fixture.sheet, WindowEvent::KeyPressed { text });
    assert_eq!(fixture.calls(), ["unlock the password"]);
}

#[test]
fn a_wrong_password_is_marked_so_that_typing_replaces_it() {
    let fixture = Fixture::new();
    fixture.show("wrong");
    let wrong = fixture.say("wrong");
    assert!(fixture.reads(&wrong));
    assert_eq!(fixture.focused(), "Password");
    let field = part(&fixture.sheet, AccessibleRole::TextInput, "Password");
    let description = field.accessible_description().unwrap();
    assert!(description.contains(&wrong), "{description}");

    type_text(&fixture.sheet, PASSWORD);
    assert!(!fixture.reads(&wrong));
    press(&fixture.sheet, Key::Return);
    assert_eq!(fixture.calls(), ["unlock the password"]);

    // The same answer a second time.
    fixture.answer(&wrong);
    assert!(fixture.reads(&wrong));
}

#[test]
fn an_answer_does_not_replace_what_was_typed_meanwhile() {
    let fixture = Fixture::new();
    fixture.show("checking");
    press_control(&fixture.sheet, 'a');
    let (start, end) = PASSWORD.split_at(5);
    type_text(&fixture.sheet, start);
    fixture.data().set_wrong(fixture.say("wrong").into());
    fixture.data().set_checking(false);
    wait(1);
    type_text(&fixture.sheet, end);
    press(&fixture.sheet, Key::Return);
    assert_eq!(fixture.calls(), ["unlock the password"]);
}

#[test]
fn a_right_password_does_not_stay_in_the_field() {
    let fixture = Fixture::new();
    type Way = fn(&Fixture);
    let ways: [Way; 4] = [
        |fixture| fixture.answer(""),
        |fixture| fixture.sheet.invoke_open(),
        |fixture| press(&fixture.sheet, Key::Escape),
        |fixture| fixture.sheet.global::<Passwords>().invoke_wipe(),
    ];
    for way in ways {
        fixture.show("locked");
        type_text(&fixture.sheet, PASSWORD);
        way(&fixture);
        wait(5);
        press(&fixture.sheet, Key::Return);
        press_control(&fixture.sheet, 'z');
        press(&fixture.sheet, Key::Return);
        let calls = fixture.calls();
        assert!(calls.iter().all(|call| call == "closed"), "{calls:?}");
    }
}

#[test]
fn a_screen_reader_hears_neither_the_password_nor_its_length() {
    let fixture = Fixture::new();
    fixture.show("locked");
    assert!(handed_to_the_system(&fixture.sheet).is_empty());
    type_text(&fixture.sheet, PASSWORD);

    let dots: String = PASSWORD.chars().map(|_| '\u{25cf}').collect();
    let is_quiet = || {
        assert!(handed_to_the_system(&fixture.sheet).is_empty());
        let told = told(&fixture.sheet);
        assert!(told.iter().any(|text| text == "Password"));
        for text in told {
            assert!(!text.contains(PASSWORD) && !text.contains(&dots));
            assert!(text != PASSWORD.len().to_string().as_str());
        }
    };
    is_quiet();
    let show = part(&fixture.sheet, AccessibleRole::Button, "Show");
    mouse_down(&fixture.sheet, &show);
    is_quiet();
    mouse_up(&fixture.sheet, &show);
    is_quiet();

    // It may still write into the field.
    let field = part(&fixture.sheet, AccessibleRole::TextInput, "Password");
    field.set_accessible_value(OTHER);
    press(&fixture.sheet, Key::Return);
    assert_eq!(fixture.calls(), ["unlock the other one"]);
}

#[test]
fn a_password_can_be_pasted_but_not_copied() {
    let fixture = Fixture::new();
    fixture.show("locked");
    type_text(&fixture.sheet, OTHER);
    let copied = |keys: &[char]| {
        for key in keys {
            press_control(&fixture.sheet, *key);
        }
        fixture.sheet.set_other("".into());
        fixture.sheet.invoke_focus_other();
        wait(1);
        press_control(&fixture.sheet, 'v');
        fixture.sheet.get_other()
    };
    assert!(copied(&['a', 'c']).is_empty());
    let field = part(&fixture.sheet, AccessibleRole::TextInput, "Password");
    click(&fixture.sheet, &field);
    assert!(copied(&['a', 'x']).is_empty());
    let show = part(&fixture.sheet, AccessibleRole::Button, "Show");
    click(&fixture.sheet, &show);
    assert!(copied(&['a', 'c', 'x']).is_empty());

    fixture.sheet.set_other(PASSWORD.into());
    fixture.sheet.invoke_focus_other();
    wait(1);
    press_control(&fixture.sheet, 'a');
    press_control(&fixture.sheet, 'c');
    click(&fixture.sheet, &field);
    press_control(&fixture.sheet, 'a');
    press_control(&fixture.sheet, 'v');
    press(&fixture.sheet, Key::Return);
    assert_eq!(fixture.calls(), ["unlock the password"]);
}

fn alone() -> Alone {
    i_slint_backend_testing::init_no_event_loop();
    let speech = Speech {
        lang: Lang::new("en", &[]),
        times: 1,
    };
    let alone = Alone::new().unwrap();
    alone.set_help(words(&speech, "password", ""));
    alone.set_show_help(words(&speech, "show", "show-about"));
    alone.show().unwrap();
    send(&alone, WindowEvent::WindowActiveChanged(true));
    press(&alone, Key::Tab);
    type_text(&alone, PASSWORD);
    assert!(alone.get_typed() == PASSWORD);
    alone
}

#[test]
fn the_word_shows_the_password_while_it_is_held() {
    let alone = alone();
    let show = part(&alone, AccessibleRole::Button, "Show");
    assert!(!alone.get_shown());
    mouse_down(&alone, &show);
    assert!(alone.get_shown());
    wait(500);
    mouse_up(&alone, &show);
    assert!(!alone.get_shown());

    press(&alone, Key::Tab);
    let text = SharedString::from(" ");
    send(&alone, WindowEvent::KeyPressed { text: text.clone() });
    assert!(alone.get_shown());
    wait(300);
    // The keyboard sends this while the key is down.
    send(&alone, WindowEvent::KeyPressRepeated { text: text.clone() });
    wait(300);
    assert!(alone.get_shown());
    send(&alone, WindowEvent::KeyReleased { text });
    assert!(!alone.get_shown());
}

#[test]
fn a_click_shows_the_password_until_something_else_happens() {
    let alone = alone();
    let show = part(&alone, AccessibleRole::Button, "Show");
    let turn_on = || {
        click(&alone, &show);
        assert!(alone.get_shown());
        assert_eq!(show.accessible_checked(), Some(true));
        wait(5000);
        assert!(alone.get_shown());
    };
    turn_on();
    click(&alone, &show);
    assert!(!alone.get_shown());

    turn_on();
    press(&alone, "x");
    assert!(!alone.get_shown());

    turn_on();
    alone.invoke_focus_other();
    wait(5);
    assert!(!alone.get_shown());

    // From there, the word brings the focus along, or nothing would hide the text again.
    turn_on();
    alone.set_busy("Checking".into());
    wait(1);
    assert!(!alone.get_shown());
    alone.set_busy("".into());

    turn_on();
    alone.global::<Passwords>().invoke_wipe();
    wait(1);
    assert!(!alone.get_shown());
    assert!(alone.get_typed().is_empty());
}

struct History {
    folder: tempfile::TempDir,
}

impl History {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let history = Self { folder };
        drop(Store::open(&history.path()).unwrap());
        history
    }

    fn path(&self) -> PathBuf {
        self.folder.path().join("history.db")
    }

    fn key(&self) -> PathBuf {
        self.folder.path().join(KEY_FILE)
    }
}

fn error<T, E>(result: Result<T, E>) -> E {
    result.err().expect("it worked")
}

#[test]
fn every_reason_that_keeps_a_history_shut_has_words_of_its_own() {
    let fixture = Fixture::new();
    let (history, other) = (History::new(), History::new());
    let path = history.path();
    let key = lock::encrypt(&path, PASSWORD).unwrap();
    drop(lock::encrypt(&other.path(), PASSWORD).unwrap());

    let wrong = error(lock::unlock(&path, OTHER));
    assert!(matches!(wrong, LockError::WrongPassword));
    assert!(shut_words(&wrong).is_none());
    let wrong = error(lock::unlock_with_login(&other.path(), key.bytes()));
    assert!(matches!(wrong, LockError::WrongKey));
    assert!(shut_words(&wrong).is_none());

    let own_key = fs::read(history.key()).unwrap();
    fs::copy(other.key(), history.key()).unwrap();
    let other_key = lock::unlock(&path, PASSWORD).unwrap();
    let does_not_fit = error(lock::decrypt(&path, &other_key));
    fs::write(history.key(), "hoardling-key 2\n").unwrap();
    let damaged = error(lock::login_blob(&path));
    fs::remove_file(history.key()).unwrap();
    let missing = error(lock::login_blob(&path));
    fs::write(history.key(), own_key).unwrap();
    let busy = File::create(history.folder.path().join("history.db.lock")).unwrap();
    let busy = lock::hold_lock(busy).unwrap();
    let in_use = error(lock::clean_up(&path));
    drop(busy);
    let unreadable = error(lock::clean_up(&history.key().join("history.db")));

    let newer = History::new();
    let mut bytes = fs::read(newer.path()).unwrap();
    // Where SQLite keeps `user_version`.
    bytes[60..64].copy_from_slice(&9999u32.to_be_bytes());
    fs::write(newer.path(), bytes).unwrap();
    let newer = opening_words(&error(Store::open(&newer.path())));

    let mut seen = vec![(newer, "newer")];
    for (error, state) in [
        (does_not_fit, "key-does-not-fit"),
        (damaged, "key-damaged"),
        (missing, "key-missing"),
        (in_use, "in-use"),
        (unreadable, "unreadable"),
    ] {
        seen.push((shut_words(&error).expect("no words"), state));
    }
    for (words, state) in seen {
        assert_eq!(words, format!("shut.{state}"));
        fixture.show(state);
        assert!(fixture.reads(&fixture.say(words)), "{state}");
        assert!(fixture.reads(&fixture.say("shut.unchanged")), "{state}");
        assert_eq!(fixture.focused(), "Try again");
        press(&fixture.sheet, Key::Return);
        press(&fixture.sheet, Key::Escape);
        assert_eq!(fixture.calls(), ["again", "closed"]);
        // There is no password to ask for.
        assert!(all(&fixture.sheet, AccessibleRole::TextInput).is_empty());
    }
}

#[test]
fn a_change_that_failed_says_why() {
    // Damaged in the middle, where opening it does not look.
    let history = History::new();
    let mut bytes = fs::read(history.path()).unwrap();
    let page = usize::from(u16::from_be_bytes([bytes[16], bytes[17]]));
    for byte in &mut bytes[page..] {
        *byte = 0xff;
    }
    fs::write(history.path(), bytes).unwrap();
    let damaged = error(lock::encrypt(&history.path(), PASSWORD));
    assert_eq!(failed_words(&damaged), "fail.damaged");

    let twice = History::new();
    drop(lock::encrypt(&twice.path(), PASSWORD).unwrap());
    let twice = error(lock::encrypt(&twice.path(), PASSWORD));
    assert_eq!(failed_words(&twice), "fail.unexpected");

    let full = LockError::Io(std::io::ErrorKind::StorageFull.into());
    assert_eq!(failed_words(&full), "fail.full");
    assert_eq!(failed_words(&LockError::InUse), "fail.in-use");
    assert_eq!(failed_words(&LockError::CopyFailed), "fail.copy");
}

#[test]
fn a_new_history_is_never_the_first_choice() {
    let fixture = Fixture::new();
    fixture.show("key-missing");
    press(&fixture.sheet, Key::Backtab);
    assert_eq!(fixture.focused(), "Start a new history\u{2026}");
    press(&fixture.sheet, Key::Return);
    press(&fixture.sheet, Key::Backtab);
    press(&fixture.sheet, Key::Return);
    assert_eq!(fixture.calls(), ["ask-aside", "open-folder"]);
    // It would only bring the same trouble again.
    fixture.show("newer");
    assert_eq!(
        labels(&fixture.sheet, AccessibleRole::Button),
        ["Open the folder", "Try again"]
    );

    fixture.show("aside");
    assert_eq!(fixture.focused(), "Back");
    press(&fixture.sheet, Key::Return);
    press(&fixture.sheet, Key::Escape);
    assert_eq!(fixture.calls(), ["back", "back"]);
    press(&fixture.sheet, Key::Tab);
    press(&fixture.sheet, " ");
    assert_eq!(fixture.calls(), ["start-new"]);
}

#[test]
fn the_login_is_off_until_a_person_turns_it_on() {
    let fixture = Fixture::new();
    let name = "Unlock the history with your login";
    for state in ["on", "home"] {
        fixture.show(state);
        let login = part(&fixture.sheet, AccessibleRole::Switch, name);
        assert_eq!(login.accessible_checked(), Some(false));
        let about = login.accessible_description().unwrap();
        assert!(about.contains("anyone who can log in as you"), "{about}");
    }
    assert_eq!(fixture.focused(), name);
    press(&fixture.sheet, " ");
    assert_eq!(fixture.calls(), ["login true"]);

    let why = fixture.say("home.login-failed");
    fixture.data().set_login_problem(why.as_str().into());
    wait(1);
    let login = part(&fixture.sheet, AccessibleRole::Switch, name);
    let about = login.accessible_description().unwrap();
    assert!(about.ends_with(&why), "{about}");

    press(&fixture.sheet, Key::Tab);
    press(&fixture.sheet, Key::Return);
    press(&fixture.sheet, Key::Tab);
    press(&fixture.sheet, Key::Return);
    press(&fixture.sheet, Key::Escape);
    assert_eq!(fixture.calls(), ["open Change", "open Off", "closed"]);
}

#[test]
fn encryption_needs_the_same_password_twice() {
    let fixture = Fixture::new();
    fixture.show("on");
    for key in ["on.about", "on.not-protected", "on.forget"] {
        assert!(fixture.reads(&fixture.say(key)), "{key}");
    }
    assert!(fixture.reads(
        "5 earlier backups can be read without a password. They stay like that until you delete them."
    ));
    assert_eq!(fixture.focused(), "Password");
    let start = part(
        &fixture.sheet,
        AccessibleRole::Button,
        "Encrypt the history",
    );
    click(&fixture.sheet, &start);
    assert!(fixture.reads("Type a password."));

    type_text(&fixture.sheet, PASSWORD);
    press(&fixture.sheet, Key::Return);
    assert_eq!(fixture.focused(), "The same password again");
    type_text(&fixture.sheet, OTHER);
    press(&fixture.sheet, Key::Return);
    assert!(fixture.reads(&fixture.say("differ")));
    assert_eq!(fixture.calls(), NOTHING);
    // The marked text is replaced.
    type_text(&fixture.sheet, PASSWORD);
    press(&fixture.sheet, Key::Return);
    assert_eq!(fixture.calls(), ["encrypt the password"]);
    press(&fixture.sheet, Key::Return);
    assert_eq!(fixture.calls(), NOTHING);
    press(&fixture.sheet, Key::Escape);
    assert_eq!(fixture.calls(), ["back"]);
}

#[test]
fn a_new_password_that_cannot_be_one_stays_in_the_field() {
    let fixture = Fixture::new();
    fixture.show("on");
    let fine = Rc::new(Cell::new(false));
    let (is_fine, log) = (fine.clone(), fixture.calls.clone());
    fixture.data().on_encrypt(move |_| {
        log.borrow_mut().push("encrypt".into());
        SharedString::from(if is_fine.get() {
            ""
        } else {
            "Type a password."
        })
    });
    for _ in 0..2 {
        type_text(&fixture.sheet, "  ");
        press(&fixture.sheet, Key::Return);
    }
    assert_eq!(fixture.calls(), ["encrypt"]);
    assert!(fixture.reads("Type a password."));
    assert_eq!(fixture.focused(), "Password");
}

#[test]
fn running_work_can_be_stopped_if_there_is_a_way() {
    let fixture = Fixture::new();
    fixture.show("running-progress");
    let bar = &all(&fixture.sheet, AccessibleRole::ProgressIndicator)[0];
    assert_eq!(bar.accessible_value().unwrap(), "40");
    assert_eq!(fixture.focused(), "Stop");
    press(&fixture.sheet, Key::Return);
    press(&fixture.sheet, Key::Escape);
    assert_eq!(fixture.calls(), ["stop", "stop"]);

    fixture.show("stopping");
    assert!(fixture.reads(&fixture.say("running.stopping")));
    press(&fixture.sheet, Key::Return);
    press(&fixture.sheet, Key::Escape);
    assert_eq!(fixture.calls(), NOTHING);

    // Nobody knows how far it is, and it cannot be stopped.
    fixture.show("running");
    assert!(all(&fixture.sheet, AccessibleRole::ProgressIndicator).is_empty());
    assert!(all(&fixture.sheet, AccessibleRole::Button).is_empty());
    press(&fixture.sheet, Key::Return);
    press(&fixture.sheet, Key::Escape);
    assert_eq!(fixture.calls(), NOTHING);
}

#[test]
fn deleting_the_backups_is_offered_but_not_first() {
    let fixture = Fixture::new();
    fixture.show("encrypted");
    assert!(fixture.reads(&fixture.say("message.encrypted")));
    assert_eq!(fixture.focused(), "Done");
    press(&fixture.sheet, Key::Return);
    press(&fixture.sheet, Key::Tab);
    assert_eq!(fixture.focused(), "Delete 5 backups");
    press(&fixture.sheet, Key::Return);
    press(&fixture.sheet, Key::Escape);
    assert_eq!(fixture.calls(), ["back", "more", "back"]);

    fixture.show("failed-full");
    assert_eq!(labels(&fixture.sheet, AccessibleRole::Button), ["Back"]);
}

#[test]
fn a_change_needs_the_present_password_unless_the_login_opened_the_history() {
    let fixture = Fixture::new();
    fixture.show("change");
    assert_eq!(fixture.focused(), "Present password");
    type_text(&fixture.sheet, OTHER);
    press(&fixture.sheet, Key::Return);
    assert_eq!(fixture.focused(), "New password");
    type_text(&fixture.sheet, PASSWORD);
    press(&fixture.sheet, Key::Return);
    type_text(&fixture.sheet, PASSWORD);
    press(&fixture.sheet, Key::Return);
    assert_eq!(fixture.calls(), ["change the other one to the password"]);

    // Only the wrong one has to be typed again.
    fixture.answer(&fixture.say("wrong"));
    assert_eq!(fixture.focused(), "Present password");
    type_text(&fixture.sheet, PASSWORD);
    let start = part(
        &fixture.sheet,
        AccessibleRole::Button,
        "Change the password",
    );
    click(&fixture.sheet, &start);
    assert_eq!(fixture.calls(), ["change the password to the password"]);
    fixture.answer("");
    click(&fixture.sheet, &start);
    assert_eq!(fixture.calls(), NOTHING);

    fixture.show("change-login");
    assert_eq!(fixture.focused(), "New password");
    type_text(&fixture.sheet, PASSWORD);
    press(&fixture.sheet, Key::Return);
    type_text(&fixture.sheet, PASSWORD);
    press(&fixture.sheet, Key::Return);
    assert_eq!(fixture.calls(), ["change nothing to the password"]);
}

#[test]
fn turning_it_off_needs_the_present_password() {
    let fixture = Fixture::new();
    fixture.show("off");
    assert!(fixture.reads(&fixture.say("off.about")));
    press(&fixture.sheet, Key::Return);
    assert_eq!(fixture.calls(), NOTHING);
    type_text(&fixture.sheet, PASSWORD);
    press(&fixture.sheet, Key::Return);
    assert_eq!(fixture.calls(), ["decrypt the password"]);
    fixture.answer(&fixture.say("wrong"));
    assert!(fixture.reads(&fixture.say("wrong")));
    press(&fixture.sheet, Key::Escape);
    assert_eq!(fixture.calls(), ["back"]);
}

struct Screen(Rc<MinimalSoftwareWindow>);

impl Platform for Screen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
}

fn screen() -> Rc<MinimalSoftwareWindow> {
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Screen(screen.clone()))).unwrap();
    screen
}

fn draw(screen: &MinimalSoftwareWindow) -> Vec<Rgb8Pixel> {
    slint::platform::update_timers_and_animations();
    screen.request_redraw();
    let size = screen.size();
    let mut pixels = vec![Rgb8Pixel::default(); (size.width * size.height) as usize];
    screen.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, size.width as usize);
    });
    pixels
}

/// Without the testing backend, timers go by the real clock and run when a picture is drawn.
fn settle(screen: &MinimalSoftwareWindow) {
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(5));
        draw(screen);
    }
}

fn save(screen: &MinimalSoftwareWindow, path: &Path) {
    let size = screen.size();
    let bytes: Vec<u8> = draw(screen).iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    let mut picture = png::Encoder::new(File::create(path).unwrap(), size.width, size.height);
    picture.set_color(png::ColorType::Rgb);
    let mut picture = picture.write_header().unwrap();
    picture.write_image_data(&bytes).unwrap();
}

const STATES: [&str; 25] = [
    "locked",
    "wrong",
    "checking",
    "shown",
    "login-refused",
    "gone",
    "key-missing",
    "key-damaged",
    "key-does-not-fit",
    "newer",
    "in-use",
    "unreadable",
    "aside",
    "home",
    "on",
    "on-differ",
    "change",
    "change-wrong",
    "change-login",
    "off",
    "running",
    "running-progress",
    "stopping",
    "encrypted",
    "failed-full",
];

fn keys(state: &str) -> Vec<KeyHint> {
    let keys: &[(&str, &str)] = match state {
        "locked" | "wrong" | "checking" | "shown" | "login-refused" | "gone" => {
            &[("Enter", "unlock"), ("Esc", "close")]
        }
        "key-missing" | "key-damaged" | "key-does-not-fit" | "newer" | "in-use" | "unreadable" => {
            &[("Enter", "try again"), ("Esc", "close")]
        }
        "home" => &[("Space", "turn on or off"), ("Esc", "close")],
        "on" | "on-differ" => &[("Enter", "encrypt"), ("Tab", "next field"), ("Esc", "back")],
        "change" | "change-wrong" | "change-login" => {
            &[("Enter", "change"), ("Tab", "next field"), ("Esc", "back")]
        }
        "off" => &[("Enter", "turn off"), ("Esc", "back")],
        "running-progress" => &[("Esc", "stop")],
        "running" | "stopping" => &[],
        "encrypted" => &[("Esc", "done")],
        _ => &[("Esc", "back")],
    };
    let hint = |(key, action): &(&str, &str)| KeyHint {
        key: (*key).into(),
        action: (*action).into(),
    };
    keys.iter().map(hint).collect()
}

#[test]
fn long_words_stay_inside_the_smallest_window_and_every_control_can_be_reached() {
    let screen = screen();
    screen.set_size(PhysicalSize::new(480, 260));
    let fullest = [
        "wrong",
        "login-refused",
        "key-missing",
        "aside",
        "home",
        "on-differ",
        "change-wrong",
        "off",
        "running-progress",
        "encrypted",
    ];
    for (state, times) in fullest
        .into_iter()
        .flat_map(|state| [(state, 1), (state, 2)])
    {
        let fixture = Fixture::on_this_platform("de", times);
        fixture.fill(state);
        settle(&screen);
        fixture.type_for(state);
        settle(&screen);

        // Nothing is drawn in the outermost columns, so nothing runs out of the window.
        let pixels = draw(&screen);
        let paper = pixels[0];
        // Allows for the rounding where a rounded corner is blended onto the same colour.
        let is_paper = |p: Rgb8Pixel| {
            p.r.abs_diff(paper.r) < 8 && p.g.abs_diff(paper.g) < 8 && p.b.abs_diff(paper.b) < 8
        };
        let above_the_footer = 260 - 33;
        for line in pixels.chunks(480).take(above_the_footer) {
            assert!(is_paper(line[0]) && is_paper(line[479]), "{state} {times}");
        }

        let buttons = labels(&fixture.sheet, AccessibleRole::Button).len();
        let fields = labels(&fixture.sheet, AccessibleRole::TextInput).len();
        for _ in 0..buttons + fields + 1 {
            let at = fixture.sheet.global::<Describe>().get_subject();
            assert!(at.x >= 0.0 && at.x + at.width <= 480.0, "{state} {times}");
            // A control higher than the window shows its beginning.
            let bottom = at.y + at.height.min(above_the_footer as f32);
            let is_in_sight = at.y >= -1.0 && bottom <= above_the_footer as f32 + 1.0;
            let name = at.help.label;
            assert!(
                is_in_sight || at.id == 0,
                "{state} {times}: {name} {} {}",
                at.y,
                at.height
            );
            press(&fixture.sheet, Key::Tab);
            settle(&screen);
        }
        fixture.sheet.hide().unwrap();
    }
}

/// Words that run from right to left, without a language for them.
fn turn_around(fixture: &Fixture) {
    let help = |label: &str| Help {
        label: label.into(),
        ..Help::default()
    };
    let data = fixture.data();
    let lines = [
        "\u{5d4}\u{5d9}\u{5e1}\u{5d8}\u{5d5}\u{5e8}\u{5d9}\u{5d4} \u{5e0}\u{5e2}\u{5d5}\u{5dc}\u{5d4}. \u{5d4}\u{5e7}\u{5dc}\u{5d3} \u{5d0}\u{5ea} \u{5d4}\u{5e1}\u{5d9}\u{5e1}\u{5de}\u{5d4}.",
    ];
    data.set_lines(model(lines.map(Into::into).to_vec()));
    data.set_password_help(help("\u{5e1}\u{5d9}\u{5e1}\u{5de}\u{5d4}"));
    data.set_show_help(help("\u{5d4}\u{5e6}\u{5d2}"));
    data.set_unlock_help(help("\u{5e4}\u{5ea}\u{5d7}"));
    data.set_forgot_help(help("\u{5e9}\u{5db}\u{5d7}\u{5ea}\u{5d9}"));
}

/// PICTURES=<folder> cargo test -p hoardling --test unlock_screen -- --ignored
#[test]
#[ignore = "draws pictures for a person to look at"]
fn pictures() {
    let folder = PathBuf::from(std::env::var_os("PICTURES").expect("PICTURES is set"));
    let screen = screen();
    let paint = |state: &str, code, scheme, scale: f32, (width, height), name: String| {
        let fixture = Fixture::on_this_platform(code, 1);
        let scale_factor = scale;
        screen.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
        let pixels = |length: f32| (length * scale) as u32;
        screen.set_size(PhysicalSize::new(pixels(width), pixels(height)));
        fixture.sheet.global::<Theme>().set_wanted(scheme);
        fixture.sheet.set_keys(model(keys(state)));
        fixture.fill(state);
        if name.starts_with("rtl") {
            turn_around(&fixture);
        }
        // The page takes the focus only now.
        settle(&screen);
        fixture.type_for(state);
        if state == "shown" {
            let show = part(&fixture.sheet, AccessibleRole::Button, &fixture.say("show"));
            mouse_down(&fixture.sheet, &show);
        }
        settle(&screen);
        save(&screen, &folder.join(name + ".png"));
        fixture.sheet.hide().unwrap();
    };
    let usual = (720.0, 393.0);
    for (scheme, theme) in [(ColorScheme::Light, "light"), (ColorScheme::Dark, "dark")] {
        for scale in [1u8, 2] {
            for state in STATES {
                let name = format!("{state}-{theme}-{scale}00");
                paint(state, "en", scheme, scale.into(), usual, name);
            }
        }
    }
    let light = ColorScheme::Light;
    paint(
        "locked",
        "en",
        light,
        1.0,
        usual,
        "rtl-locked-light-100".into(),
    );
    for state in STATES {
        paint(
            state,
            "de",
            light,
            1.0,
            usual,
            format!("german-{state}-light-100"),
        );
        let small = (480.0, 260.0);
        paint(
            state,
            "de",
            light,
            1.0,
            small,
            format!("smallest-{state}-light-100"),
        );
    }
}
