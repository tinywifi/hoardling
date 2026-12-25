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
use hoardling_core::lock::{self, Found, LockError};
use hoardling_core::{Error, Store};
use i_slint_backend_testing::{
    AccessibleLiveness, AccessibleRole, ElementHandle, ElementQuery, mock_elapsed_time,
};
use slint::language::ColorScheme;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Key, Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{
    ComponentHandle, LogicalPosition, Model, ModelRc, PhysicalSize, PlatformError, Rgb8Pixel,
    SharedString, VecModel,
};

slint::slint! {
    import { Theme } from "../../ui/ui/theme.slint";
    import { Describe, Descriptions, Help } from "../../ui/ui/describe.slint";
    import { QuietLabel } from "../../ui/ui/parts.slint";
    import { Password, Passwords, Unlock, UnlockPage, UnlockScreen } from "../../ui/ui/unlock.slint";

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

    // The frame as far as this screen needs it, with stand-ins for its head and its footer.
    export component Sheet inherits Window {
        in property <[KeyHint]> keys;
        in-out property <string> other <=> other-field.text;
        callback closed();
        out property <int> escapes;

        public function open() {
            screen.open();
        }

        public function leave() {
            Unlock.leave();
        }

        public function focus-other() {
            other-field.focus();
        }

        preferred-width: 720px;
        preferred-height: 440px;
        default-font-size: Theme.body;
        forward-focus: frame;
        background: Theme.surface;

        Descriptions {
            frame := FocusScope {
                focus-on-click: false;
                focus-on-tab-navigation: false;
                key-pressed(event) => {
                    if event.text == Key.Escape {
                        root.escapes += 1;
                        if !Unlock.escape() {
                            root.closed();
                        }
                        return accept;
                    }
                    return reject;
                }

                VerticalLayout {
                    Rectangle {
                        height: 48px;

                        Rectangle {
                            y: parent.height - self.height;
                            height: 1px;
                            background: Theme.line;
                        }
                    }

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

thread_local! {
    /// The time of a window that is drawn, which has no other clock. A busy machine cannot change it.
    static CLOCK: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

fn wait(millis: u64) {
    let time = Duration::from_millis(millis);
    CLOCK.set(CLOCK.get() + time);
    mock_elapsed_time(time);
}

/// Until a page that has just appeared takes a click or Enter.
fn pause() {
    wait(500);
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

fn press_with(window: &impl ComponentHandle, held: &[Key], letter: char) {
    for key in held {
        let text = SharedString::from(*key);
        send(window, WindowEvent::KeyPressed { text });
    }
    press(window, letter);
    for key in held {
        let text = SharedString::from(*key);
        send(window, WindowEvent::KeyReleased { text });
    }
}

fn press_control(window: &impl ComponentHandle, letter: char) {
    press_with(window, &[Key::Control], letter);
}

fn middle(element: &ElementHandle) -> LogicalPosition {
    let (at, size) = (element.absolute_position(), element.size());
    LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0)
}

fn click(window: &impl ComponentHandle, element: &ElementHandle) {
    let (position, button) = (middle(element), PointerEventButton::Left);
    send(window, WindowEvent::PointerMoved { position });
    send(window, WindowEvent::PointerPressed { position, button });
    send(window, WindowEvent::PointerReleased { position, button });
    wait(5);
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
            "gone" => "D:\\Hoardling\\history.db",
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
    data.set_forgot_help(words(speech, "forgot", ""));
    data.set_again_help(words(speech, "shut.again", ""));
    data.set_folder_help(words(speech, "shut.folder", ""));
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
        LockError::InUse | LockError::Busy => Some("shut.in-use"),
        LockError::DriveFull => Some("shut.full"),
        LockError::Db(_)
        | LockError::Io(_)
        | LockError::CopyFailed
        | LockError::Damaged
        | LockError::OnlyALink => Some("shut.unreadable"),
    }
}

/// The same for turning encryption on or off.
fn failed_words(error: &LockError) -> &'static str {
    match error {
        LockError::InUse | LockError::Busy => "fail.in-use",
        LockError::DriveFull => "fail.full",
        LockError::Damaged => "fail.damaged",
        LockError::CopyFailed => "fail.copy",
        LockError::OnlyALink => "fail.link",
        LockError::Db(_)
        | LockError::Io(_)
        | LockError::WrongPassword
        | LockError::WrongKey
        | LockError::KeyDoesNotFit
        | LockError::KeyFileMissing
        | LockError::KeyFileDamaged => "fail.unexpected",
    }
}

/// After `change_password` failed, trying the new password tells which one holds.
fn change_words<T>(error: &LockError, new: &Result<T, LockError>) -> Vec<&'static str> {
    match new {
        Ok(_) => vec!["message.changed"],
        Err(LockError::WrongPassword) => {
            let why = match error {
                // No second copy of the history is needed here.
                LockError::DriveFull => "shut.full",
                error => failed_words(error),
            };
            vec![why, "fail.unchanged"]
        }
        Err(e @ (LockError::KeyFileMissing | LockError::KeyFileDamaged)) => {
            vec![shut_words(e).expect("no words")]
        }
        Err(_) => vec!["fail.password-unsure"],
    }
}

fn opening_words(error: Error) -> &'static str {
    match error {
        Error::NewerSchema { .. } => "shut.newer",
        Error::Db(e) => shut_words(&e.into()).expect("no words"),
        Error::Io(e) => shut_words(&e.into()).expect("no words"),
        // Encrypted or without its beginning, and no key file beside it.
        Error::NotPlain => "shut.key-missing",
        _ => "shut.unreadable",
    }
}

/// Fills a page the way the feature does, and shows it. The names are those of the pictures.
fn fill(sheet: &Sheet, speech: &Speech, state: &str) {
    let data = sheet.global::<Unlock>();
    let say = |key: &str| SharedString::from(speech.say(key));
    let lines = |lines: &[&str]| data.set_lines(model(lines.iter().map(|key| say(key)).collect()));
    let delete = |count| Help {
        label: speech.count("message.delete", count).into(),
        ..Help::default()
    };
    let is_password_new = !state.starts_with("change");
    let is_over = state.starts_with("encrypted") || state == "decrypted";
    data.set_back_help(words(speech, if is_over { "done" } else { "back" }, ""));
    data.set_unlock_help(words(
        speech,
        if state == "gone" {
            "aside.yes"
        } else {
            "unlock"
        },
        "",
    ));
    data.set_new_help(words(
        speech,
        if is_password_new {
            "password"
        } else {
            "change.new"
        },
        "on.hint",
    ));
    data.set_notice(match state {
        "on" | "on-differ" => speech.count("on.backups", 5).into(),
        "login-refused" => say("plain-copy"),
        _ if state.ends_with("-copy") => say("plain-copy"),
        _ => "".into(),
    });
    data.set_failed(state.starts_with("failed"));
    data.set_more_help(match state {
        "encrypted" | "encrypted-copy" => delete(5),
        "failed-backups" => delete(2),
        "failed-damaged" => words(speech, "shut.aside", ""),
        _ => Help::default(),
    });
    data.set_aside_help(match state {
        "key-missing" | "key-damaged" | "key-does-not-fit" => words(speech, "shut.aside", ""),
        _ => Help::default(),
    });
    data.set_old_needed(state != "change-login");

    let page = match state {
        "locked" | "wrong" | "checking" | "shown" => {
            lines(&["locked", "not-recording"]);
            UnlockPage::Locked
        }
        "login-refused" | "gone" => {
            lines(&[state, "not-recording"]);
            UnlockPage::Locked
        }
        "key-missing" | "key-damaged" | "key-does-not-fit" | "newer" | "in-use" | "unreadable"
        | "full" => {
            lines(&[&format!("shut.{state}"), "shut.unchanged"]);
            UnlockPage::Shut
        }
        "aside" => {
            lines(&["aside.question", "aside.needs-password", "aside.plain"]);
            UnlockPage::Aside
        }
        "aside-readable" => {
            lines(&["aside.question", "aside.readable", "aside.plain"]);
            UnlockPage::Aside
        }
        "home" | "home-copy" => {
            lines(&["home.is-on"]);
            UnlockPage::Home
        }
        "on" | "on-differ" => {
            data.set_lines(model(vec![
                say("on.about"),
                say("on.not-protected"),
                speech.count("on.damaged", 1).into(),
            ]));
            UnlockPage::On
        }
        "change" | "change-wrong" => {
            lines(&["change.old-copies"]);
            UnlockPage::Change
        }
        "change-login" => {
            lines(&["change.login-is-enough", "change.old-copies"]);
            UnlockPage::Change
        }
        "off" => {
            lines(&["off.about"]);
            UnlockPage::Off
        }
        "running" => {
            lines(&["running.encrypting", "running.later"]);
            UnlockPage::Running
        }
        "encrypted" | "encrypted-copy" => {
            let backups = speech.count("message.backups", 5);
            data.set_lines(model(vec![say("message.encrypted"), backups.into()]));
            UnlockPage::Message
        }
        "decrypted" => {
            lines(&["message.decrypted", "message.decrypted-backups"]);
            UnlockPage::Message
        }
        "failed-full" | "failed-damaged" => {
            let why = state.replace("failed-", "fail.");
            lines(&[&why, "fail.unchanged"]);
            UnlockPage::Message
        }
        "failed-copy" => {
            lines(&["fail.copy", "fail.unchanged"]);
            UnlockPage::Message
        }
        "failed-aside" => {
            lines(&["aside.failed", "shut.unchanged"]);
            UnlockPage::Message
        }
        "failed-backups" => {
            let kept = speech.count("message.backups-kept", 2);
            data.set_lines(model(vec![kept.into()]));
            UnlockPage::Message
        }
        _ => panic!("no state {state}"),
    };
    data.set_page(page);
    sheet.invoke_open();
}

struct Fixture {
    sheet: Sheet,
    speech: Rc<Speech>,
    calls: Rc<RefCell<Vec<String>>>,
    /// The state that a call leads to. Without one, the page stays.
    leads: Rc<RefCell<Vec<(&'static str, &'static str)>>>,
}

impl Fixture {
    fn new() -> Self {
        i_slint_backend_testing::init_no_event_loop();
        Self::on_this_platform("en", 1)
    }

    fn on_this_platform(code: &str, times: usize) -> Self {
        let lang = Lang::new(code, &[]);
        let speech = Rc::new(Speech { lang, times });
        let sheet = Sheet::new().unwrap();
        texts(&sheet, &speech);

        let calls = Rc::new(RefCell::new(Vec::<String>::new()));
        let leads = Rc::new(RefCell::new(Vec::<(&str, &str)>::new()));
        let called = {
            let (sheet, speech) = (sheet.as_weak(), speech.clone());
            let (calls, leads) = (calls.clone(), leads.clone());
            Rc::new(move |call: String| {
                let to = leads
                    .borrow()
                    .iter()
                    .find(|(from, _)| *from == call)
                    .copied();
                calls.borrow_mut().push(call);
                if let Some((_, state)) = to {
                    fill(&sheet.unwrap(), &speech, state);
                }
            })
        };
        let which = |password: SharedString| match password.as_str() {
            PASSWORD => "the password",
            OTHER => "the other one",
            "" => "nothing",
            _ => "a wrong text",
        };
        let data = sheet.global::<Unlock>();
        macro_rules! log {
            ($on:ident, || $what:expr) => {{
                let called = called.clone();
                data.$on(move || called($what.into()));
            }};
            ($on:ident, |$($arg:ident),+| $what:expr) => {{
                let called = called.clone();
                data.$on(move |$($arg),+| {
                    called($what.into());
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
            leads,
        }
    }

    fn data(&self) -> Unlock<'_> {
        self.sheet.global::<Unlock>()
    }

    fn say(&self, key: &str) -> String {
        self.speech.say(key)
    }

    /// A page that has been there for a while.
    fn show(&self, state: &str) {
        self.appear(state);
        pause();
        self.type_for(state);
    }

    fn appear(&self, state: &str) {
        fill(&self.sheet, &self.speech, state);
        wait(5);
        wait(5);
    }

    /// What a person does on the page to come into this state.
    fn type_for(&self, state: &str) {
        match state {
            "wrong" | "change-wrong" => {
                type_text(&self.sheet, OTHER);
                self.answer(&self.say("wrong"));
            }
            "checking" => {
                type_text(&self.sheet, OTHER);
                self.data().set_checking(true);
            }
            "shown" => {
                type_text(&self.sheet, "Lamp 1l O0 river ox");
                click(&self.sheet, &self.show_word("password"));
            }
            "on-differ" => {
                type_text(&self.sheet, PASSWORD);
                press(&self.sheet, Key::Return);
                type_text(&self.sheet, OTHER);
                press(&self.sheet, Key::Return);
            }
            _ => {}
        }
    }

    /// The word that shows what was typed into the field with this name.
    fn show_word(&self, field: &str) -> ElementHandle {
        let name = format!("{}, {}", self.say("show"), self.say(field));
        part(&self.sheet, AccessibleRole::Button, &name)
    }

    fn button(&self, key: &str) -> ElementHandle {
        part(&self.sheet, AccessibleRole::Button, &self.say(key))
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

    /// What a screen reader says by itself, without the focus being there.
    fn announced(&self) -> Vec<String> {
        all(&self.sheet, AccessibleRole::Text)
            .iter()
            .filter(|part| {
                part.accessible_live_region()
                    .is_some_and(|live| live != AccessibleLiveness::Off)
            })
            .filter_map(|part| part.accessible_label())
            .map(String::from)
            .collect()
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

    press(&fixture.sheet, Key::Escape);
    assert_eq!(fixture.calls(), ["closed"]);
}

/// What the password was typed for goes on, so a step back would only look like one.
#[test]
fn nobody_steps_back_while_the_password_is_checked() {
    let fixture = Fixture::new();
    for (state, back) in [("locked", "forgot"), ("off", "back"), ("change", "back")] {
        fixture.show(state);
        type_text(&fixture.sheet, OTHER);
        fixture.data().set_checking(true);
        wait(1);
        let button = fixture.button(back);
        assert_eq!(button.accessible_enabled(), Some(false), "{state}");
        click(&fixture.sheet, &button);
        assert_eq!(fixture.calls(), NOTHING);
        press(&fixture.sheet, Key::Escape);
        let wanted: &[&str] = if state == "locked" { &["closed"] } else { &[] };
        assert_eq!(fixture.calls(), wanted, "{state}");

        fixture.answer(&fixture.say("wrong"));
        press(&fixture.sheet, Key::Escape);
        let wanted = if state == "locked" { "closed" } else { "back" };
        assert_eq!(fixture.calls(), [wanted]);
    }

    // Here the login opened the history, so no field asks for the present password.
    fixture.show("change-login");
    for _ in 0..2 {
        type_text(&fixture.sheet, PASSWORD);
        press(&fixture.sheet, Key::Return);
    }
    assert_eq!(fixture.calls(), ["change nothing to the password"]);
    fixture.data().set_checking(true);
    wait(1);
    assert!(fixture.reads("Checking the password."));
    press(&fixture.sheet, Key::Return);
    assert_eq!(fixture.calls(), NOTHING);
}

/// Two clicks or two times Enter, the second on what the first one has just brought up.
#[test]
fn a_page_that_has_just_appeared_takes_no_click_and_no_enter() {
    let fixture = Fixture::new();
    let sheet = &fixture.sheet;
    fixture.leads.replace(vec![
        ("ask-aside", "aside"),
        ("encrypt the password", "encrypted"),
        ("more", "failed-backups"),
        ("back", "home"),
    ]);

    // The first call leads to the second page, where the button would do something else.
    for (state, first, then, wanted) in [
        ("key-missing", "shut.aside", "aside.yes", "start-new"),
        ("locked", "forgot", "back", "back"),
    ] {
        fixture.show(state);
        click(sheet, &fixture.button(first));
        assert_eq!(fixture.calls(), ["ask-aside"]);
        click(sheet, &fixture.button(then));
        wait(400);
        click(sheet, &fixture.button(then));
        assert_eq!(fixture.calls(), NOTHING);
        pause();
        click(sheet, &fixture.button(then));
        assert_eq!(fixture.calls(), [wanted]);
    }

    fixture.show("on");
    for _ in 0..2 {
        type_text(sheet, PASSWORD);
        press(sheet, Key::Return);
    }
    assert_eq!(fixture.calls(), ["encrypt the password"]);
    assert_eq!(fixture.focused(), "Done");
    press(sheet, Key::Return);
    press(sheet, " ");
    assert_eq!(fixture.calls(), NOTHING);
    pause();
    // The page stays and only its words change.
    press(sheet, Key::Tab);
    press(sheet, Key::Return);
    assert_eq!(fixture.calls(), ["more"]);
    let again = part(sheet, AccessibleRole::Button, "Delete 2 backups");
    click(sheet, &again);
    assert_eq!(fixture.calls(), NOTHING);
    pause();
    press(sheet, Key::Escape);
    assert_eq!(fixture.calls(), ["back"]);

    assert_eq!(fixture.focused(), "Unlock the history with your login");
    press(sheet, Key::Return);
    assert_eq!(fixture.calls(), NOTHING);
    pause();
    press(sheet, Key::Return);
    assert_eq!(fixture.calls(), ["login true"]);
}

#[test]
fn a_password_can_be_typed_as_soon_as_its_field_appears() {
    let fixture = Fixture::new();
    fixture.appear("locked");
    let (start, end) = PASSWORD.split_at(PASSWORD.rfind(' ').unwrap() + 1);
    // With its blanks, which mean nothing else in a field.
    type_text(&fixture.sheet, start);
    press(&fixture.sheet, Key::Return);
    assert_eq!(fixture.calls(), NOTHING);
    pause();
    type_text(&fixture.sheet, end);
    press(&fixture.sheet, Key::Return);
    assert_eq!(fixture.calls(), ["unlock the password"]);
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
    let ways: [Way; 5] = [
        |fixture| fixture.answer(""),
        |fixture| fixture.sheet.invoke_open(),
        |fixture| fixture.sheet.invoke_leave(),
        |fixture| press(&fixture.sheet, Key::Escape),
        |fixture| fixture.sheet.global::<Passwords>().invoke_wipe(),
    ];
    for way in ways {
        fixture.show("locked");
        type_text(&fixture.sheet, PASSWORD);
        way(&fixture);
        wait(5);
        press(&fixture.sheet, Key::Return);
        let calls = fixture.calls();
        assert!(calls.iter().all(|call| call == "closed"), "{calls:?}");
    }
}

#[test]
fn nothing_brings_a_wiped_password_back() {
    let fixture = Fixture::new();
    let sheet = &fixture.sheet;
    let undo = || press_control(sheet, 'z');
    let redo = || {
        press_with(sheet, &[Key::Control, Key::Shift], 'z');
        press_control(sheet, 'y');
    };
    // By hand, so that there is nothing left for the screen to take away.
    let by_letters = || (0..PASSWORD.len()).for_each(|_| press(sheet, Key::Backspace));
    let at_once = || {
        press_control(sheet, 'a');
        press(sheet, Key::Backspace);
    };
    let nothing = || ();
    type Way<'a> = (&'a dyn Fn(), &'a dyn Fn());
    let ways: [Way; 4] = [
        (&nothing, &undo),
        (&by_letters, &undo),
        (&at_once, &undo),
        (&undo, &redo),
    ];
    for state in ["locked", "off"] {
        for (n, (before, after)) in ways.iter().enumerate() {
            fixture.show(state);
            type_text(sheet, PASSWORD);
            before();
            sheet.invoke_leave();
            wait(60_000);
            sheet.invoke_open();
            wait(5);
            // After each step, because one more would take the password away again.
            for _ in 0..3 {
                after();
                press(sheet, Key::Return);
            }
            assert_eq!(fixture.calls(), NOTHING, "{state}, way {n}");
        }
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
    click(&fixture.sheet, &fixture.show_word("password"));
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
    click(&fixture.sheet, &fixture.show_word("password"));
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
fn a_shown_password_is_hidden_again_by_itself() {
    let alone = alone();
    let show = part(&alone, AccessibleRole::Button, "Show, Password");
    let turn_on = || {
        assert!(!alone.get_shown());
        assert_eq!(show.accessible_checked(), Some(false));
        click(&alone, &show);
        assert!(alone.get_shown());
        assert_eq!(show.accessible_checked(), Some(true));
        wait(14_900);
        assert!(alone.get_shown());
    };
    turn_on();
    wait(200);

    turn_on();
    click(&alone, &show);

    // Every time gets the whole time.
    turn_on();
    press(&alone, "x");

    turn_on();
    alone.invoke_focus_other();
    wait(5);

    // The word brings the focus along, or nothing would hide the text when it leaves.
    turn_on();
    alone.invoke_focus_other();
    wait(5);
    assert!(!alone.get_shown());
    show.invoke_accessible_default_action();
    wait(5);
    assert!(alone.get_shown());
    alone.invoke_focus_other();
    wait(5);

    turn_on();
    alone.set_busy("Checking".into());
    wait(1);
    alone.set_busy("".into());

    turn_on();
    send(&alone, WindowEvent::WindowActiveChanged(false));
    assert!(!alone.get_shown());
    send(&alone, WindowEvent::WindowActiveChanged(true));

    turn_on();
    alone.global::<Passwords>().invoke_wipe();
    wait(1);
    assert!(!alone.get_shown());
    assert!(alone.get_typed().is_empty());
}

#[test]
fn the_word_can_be_worked_with_the_keyboard() {
    let alone = alone();
    press(&alone, Key::Tab);
    press(&alone, " ");
    assert!(alone.get_shown());
    let text = SharedString::from(" ");
    send(&alone, WindowEvent::KeyPressRepeated { text });
    assert!(alone.get_shown());
    press(&alone, Key::Return);
    assert!(!alone.get_shown());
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
    let newer = opening_words(error(Store::open(&newer.path())));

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
        // After an error of `clean_up` the only copy may still wait under another name, and the next
        // `clean_up` would delete it beside a new history.
        let buttons = labels(&fixture.sheet, AccessibleRole::Button);
        let offers_new = buttons.contains(&fixture.say("shut.aside"));
        assert_eq!(offers_new, state.starts_with("key-"), "{state}");
        // There is no password to ask for.
        assert!(all(&fixture.sheet, AccessibleRole::TextInput).is_empty());
    }
}

#[test]
fn a_history_under_its_other_name_comes_back_and_is_not_replaced() {
    let history = History::new();
    // As after a crash on a drive without hard links, and something keeps it from coming back.
    let old = history.folder.path().join("history.db.old");
    fs::rename(history.path(), &old).unwrap();
    fs::create_dir(history.path()).unwrap();
    let stuck = error(lock::clean_up(&history.path()));
    assert_eq!(shut_words(&stuck), Some("shut.unreadable"));
    assert!(old.exists());

    fs::remove_dir(history.path()).unwrap();
    assert_eq!(lock::clean_up(&history.path()).unwrap(), Found::Plain);
    assert!(history.path().exists());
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

    let open = History::new();
    let store = Store::open(&open.path()).unwrap();
    let open = error(lock::encrypt(&open.path(), PASSWORD));
    assert!(matches!(open, LockError::Busy));
    drop(store);
    for (error, words) in [
        (open, "fail.in-use"),
        (LockError::InUse, "fail.in-use"),
        (LockError::DriveFull, "fail.full"),
        (LockError::CopyFailed, "fail.copy"),
        (LockError::OnlyALink, "fail.link"),
    ] {
        assert_eq!(failed_words(&error), words);
    }

    // A new history helps only against damage, and what it leaves behind can be read.
    let fixture = Fixture::new();
    fixture.leads.replace(vec![("more", "aside-readable")]);
    fixture.show("failed-full");
    assert_eq!(labels(&fixture.sheet, AccessibleRole::Button), ["Back"]);
    fixture.show("failed-damaged");
    assert!(fixture.reads(&fixture.say("fail.damaged")));
    click(&fixture.sheet, &fixture.button("shut.aside"));
    assert_eq!(fixture.calls(), ["more"]);
    assert!(fixture.reads(&fixture.say("aside.question")));
    assert!(fixture.reads(&fixture.say("aside.readable")));
}

/// The person must not have to guess which password holds.
#[test]
fn the_new_password_tells_how_a_failed_change_ended() {
    let history = History::new();
    let path = history.path();
    let key = lock::encrypt(&path, PASSWORD).unwrap();
    let busy = File::create(history.folder.path().join("history.db.lock")).unwrap();
    let busy = lock::hold_lock(busy).unwrap();
    let in_use = error(lock::change_password(&path, &key, OTHER));
    drop(busy);
    let words = change_words(&in_use, &lock::unlock(&path, OTHER));
    assert_eq!(words, ["fail.in-use", "fail.unchanged"]);
    let words = change_words(&LockError::DriveFull, &lock::unlock(&path, OTHER));
    assert_eq!(words, ["shut.full", "fail.unchanged"]);

    // The file took its place, and flushing it once more failed.
    lock::change_password(&path, &key, OTHER).unwrap();
    let flush = LockError::Io(std::io::ErrorKind::Other.into());
    let words = change_words(&flush, &lock::unlock(&path, OTHER));
    assert_eq!(words, ["message.changed"]);

    fs::remove_file(history.key()).unwrap();
    let words = change_words(&flush, &lock::unlock(&path, OTHER));
    assert_eq!(words, ["shut.key-missing"]);
    fs::create_dir(history.key()).unwrap();
    let words = change_words(&flush, &lock::unlock(&path, OTHER));
    assert_eq!(words, ["fail.password-unsure"]);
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
    // Nothing is decided about it while the password is set.
    fixture.show("on");
    assert!(all(&fixture.sheet, AccessibleRole::Switch).is_empty());

    fixture.show("home");
    let login = part(&fixture.sheet, AccessibleRole::Switch, name);
    assert_eq!(login.accessible_checked(), Some(false));
    let about = login.accessible_description().unwrap();
    assert!(about.contains("anyone who can log in as you"), "{about}");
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
    // Setting them aside promised that nothing is lost.
    assert!(
        fixture.reads("1 damaged history that was set aside is deleted for good when you encrypt.")
    );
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
fn nothing_stops_the_running_work() {
    let fixture = Fixture::new();
    fixture.show("on");
    fixture.show("running");
    assert!(fixture.reads(&fixture.say("running.later")));
    assert!(all(&fixture.sheet, AccessibleRole::Button).is_empty());
    press(&fixture.sheet, Key::Return);
    press(&fixture.sheet, Key::Escape);
    assert_eq!(fixture.calls(), NOTHING);
    assert!(
        fixture.sheet.get_escapes() == 1,
        "Esc did not reach the frame"
    );
}

/// A readable copy that could not be deleted. Without the login there may be no locked page to say it.
#[test]
fn a_readable_copy_is_named_wherever_it_can_be_left() {
    let fixture = Fixture::new();
    let words = fixture.say("plain-copy");
    assert!(words.contains("history.db.old"));
    for state in [
        "login-refused",
        "home-copy",
        "encrypted-copy",
        "failed-copy",
    ] {
        fixture.show(state);
        assert!(fixture.reads(&words), "{state}");
        assert!(fixture.announced().contains(&words), "{state}");
    }
}

#[test]
fn a_lost_history_says_where_a_backup_goes_and_what_the_button_does() {
    let fixture = Fixture::new();
    fixture.show("gone");
    let words = fixture.say("gone");
    assert!(words.contains("put it back as D:\\Hoardling\\history.db first"));
    assert!(fixture.reads(&words));
    let buttons = labels(&fixture.sheet, AccessibleRole::Button);
    assert!(buttons.contains(&"Start a new history".into()));
    assert!(!buttons.contains(&"Unlock".into()));
}

#[test]
fn a_screen_reader_says_what_a_page_is_about() {
    let fixture = Fixture::new();
    for state in STATES {
        fixture.show(state);
        let announced = fixture.announced();
        for line in fixture.data().get_lines().iter() {
            assert!(announced.contains(&line.into()), "{state}");
        }
        let notice = fixture.data().get_notice();
        assert!(
            notice.is_empty() || announced.contains(&notice.into()),
            "{state}"
        );
    }
    fixture.show("on");
    assert!(fixture.announced().contains(&fixture.say("on.forget")));
}

/// Once. If the focus comes with the refusal, the reason is read with the field.
#[test]
fn a_refusal_is_said_once() {
    let fixture = Fixture::new();
    let wrong = fixture.say("wrong");
    fixture.show("locked");
    type_text(&fixture.sheet, OTHER);
    press(&fixture.sheet, Key::Return);
    fixture.answer(&wrong);
    assert!(fixture.announced().contains(&wrong));

    type_text(&fixture.sheet, OTHER);
    click(&fixture.sheet, &fixture.button("unlock"));
    fixture.answer(&wrong);
    assert!(fixture.reads(&wrong));
    assert!(!fixture.announced().contains(&wrong));
    let field = part(&fixture.sheet, AccessibleRole::TextInput, "Password");
    assert!(field.accessible_description().unwrap().contains(&wrong));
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

    fixture.show("failed-backups");
    assert_eq!(fixture.focused(), "Back");
    assert_eq!(
        labels(&fixture.sheet, AccessibleRole::Button),
        ["Back", "Delete 2 backups"]
    );
}

#[test]
fn a_change_needs_the_present_password_unless_the_login_opened_the_history() {
    let fixture = Fixture::new();
    fixture.show("change");
    assert!(fixture.reads(&fixture.say("change.old-copies")));
    // Each word says which field it belongs to.
    assert_eq!(
        labels(&fixture.sheet, AccessibleRole::Button)[..2],
        ["Show, Present password", "Show, New password"]
    );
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
    fn duration_since_start(&self) -> Duration {
        CLOCK.get()
    }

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

/// Without the testing backend, what comes into view is laid out only when a picture is drawn.
fn settle(screen: &MinimalSoftwareWindow) {
    for _ in 0..3 {
        wait(5);
        draw(screen);
    }
    pause();
    draw(screen);
}

fn save(screen: &MinimalSoftwareWindow, path: &Path) {
    let size = screen.size();
    let bytes: Vec<u8> = draw(screen).iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    let mut picture = png::Encoder::new(File::create(path).unwrap(), size.width, size.height);
    picture.set_color(png::ColorType::Rgb);
    let mut picture = picture.write_header().unwrap();
    picture.write_image_data(&bytes).unwrap();
}

const STATES: [&str; 32] = [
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
    "full",
    "aside",
    "aside-readable",
    "home",
    "home-copy",
    "on",
    "on-differ",
    "change",
    "change-wrong",
    "change-login",
    "off",
    "running",
    "encrypted",
    "encrypted-copy",
    "decrypted",
    "failed-full",
    "failed-damaged",
    "failed-copy",
    "failed-aside",
    "failed-backups",
];

fn keys(state: &str) -> Vec<KeyHint> {
    let keys: &[(&str, &str)] = match state {
        "locked" | "wrong" | "checking" | "shown" | "login-refused" => {
            &[("Enter", "unlock"), ("Esc", "close")]
        }
        "gone" => &[("Enter", "start"), ("Esc", "close")],
        "key-missing" | "key-damaged" | "key-does-not-fit" | "newer" | "in-use" | "unreadable"
        | "full" => &[("Enter", "try again"), ("Esc", "close")],
        "home" | "home-copy" => &[("Space", "turn on or off"), ("Esc", "close")],
        "on" | "on-differ" => &[("Enter", "encrypt"), ("Tab", "next field"), ("Esc", "back")],
        "change" | "change-wrong" | "change-login" => {
            &[("Enter", "change"), ("Tab", "next field"), ("Esc", "back")]
        }
        "off" => &[("Enter", "turn off"), ("Esc", "back")],
        "running" => &[],
        "encrypted" | "encrypted-copy" | "decrypted" => &[("Esc", "done")],
        _ => &[("Esc", "back")],
    };
    let hint = |(key, action): &(&str, &str)| KeyHint {
        key: (*key).into(),
        action: (*action).into(),
    };
    keys.iter().map(hint).collect()
}

/// Of the smallest window, without its head and its footer.
const PAGE: std::ops::Range<f32> = 48.0..227.0;

fn inks(screen: &MinimalSoftwareWindow, part: &ElementHandle, ink: slint::Color) -> usize {
    let (at, size) = (part.absolute_position(), part.size());
    let pixels = draw(screen);
    let row = screen.size().width as usize;
    let columns = at.x as usize..(at.x + size.width) as usize;
    (at.y as usize..(at.y + size.height) as usize)
        .flat_map(|y| &pixels[y * row + columns.start..y * row + columns.end])
        .filter(|p| (p.r, p.g, p.b) == (ink.red(), ink.green(), ink.blue()))
        .count()
}

#[test]
fn colours_warn_and_do_not_recommend() {
    let screen = screen();
    screen.set_size(PhysicalSize::new(720, 440));
    let fixture = Fixture::on_this_platform("en", 1);
    let theme = fixture.sheet.global::<Theme>();
    let line = |key: &str| part(&fixture.sheet, AccessibleRole::Text, &fixture.say(key));

    for state in ["failed-full", "failed-damaged", "failed-copy"] {
        fixture.appear(state);
        settle(&screen);
        let why = state.replace("failed-", "fail.");
        let red = inks(&screen, &line(&why), theme.get_wrong());
        assert!(red > 50, "{state}: {red}");
        let calm = line("fail.unchanged");
        assert_eq!(inks(&screen, &calm, theme.get_wrong()), 0, "{state}");
    }
    fixture.appear("encrypted");
    settle(&screen);
    let fine = line("message.encrypted");
    assert_eq!(inks(&screen, &fine, theme.get_wrong()), 0);

    // More than the ring around the one in focus.
    let is_filled = |button: &ElementHandle| {
        let size = button.size();
        inks(&screen, button, theme.get_accent()) as f32 > size.width * size.height / 4.0
    };
    for (state, button, filled) in [
        ("locked", "unlock", true),
        ("locked", "forgot", false),
        ("key-missing", "shut.aside", false),
        ("aside", "aside.yes", false),
        ("aside", "back", false),
        ("failed-damaged", "shut.aside", false),
        ("encrypted", "done", false),
    ] {
        fixture.appear(state);
        settle(&screen);
        assert_eq!(
            is_filled(&fixture.button(button)),
            filled,
            "{state} {button}"
        );
    }
    let delete = part(&fixture.sheet, AccessibleRole::Button, "Delete 5 backups");
    assert!(!is_filled(&delete));
}

/// Enter in the second field begins the work, so by then the warning must have been in sight.
#[test]
fn the_warning_about_a_forgotten_password_is_seen_before_the_last_enter() {
    let screen = screen();
    for (code, width) in [("en", 480), ("de", 480), ("en", 560), ("de", 640)] {
        screen.set_size(PhysicalSize::new(width, 260));
        for state in ["on", "change-login"] {
            let fixture = Fixture::on_this_platform(code, 1);
            let warning = fixture.say("on.forget");
            let is_whole = || {
                settle(&screen);
                let lines = all(&fixture.sheet, AccessibleRole::Text);
                let line = lines
                    .into_iter()
                    .find(|line| line.accessible_label().is_some_and(|text| text == warning));
                line.is_some_and(|line| {
                    let (top, height) = (line.absolute_position().y, line.size().height);
                    top >= PAGE.start - 1.0 && top + height <= PAGE.end + 1.0
                })
            };
            fixture.appear(state);
            let mut was_whole = is_whole();
            type_text(&fixture.sheet, PASSWORD);
            was_whole |= is_whole();
            press(&fixture.sheet, Key::Return);
            was_whole |= is_whole();
            assert!(was_whole, "{state}, {code}, {width}");
            fixture.sheet.hide().unwrap();
        }
    }
}

#[test]
fn long_words_stay_inside_the_smallest_window_and_every_control_can_be_reached() {
    let screen = screen();
    let fullest = [
        "wrong",
        "login-refused",
        "gone",
        "key-missing",
        "aside",
        "home-copy",
        "on-differ",
        "change-wrong",
        "off",
        "encrypted-copy",
        "failed-damaged",
        "failed-backups",
    ];
    for (state, times) in fullest
        .into_iter()
        .flat_map(|state| [(state, 1), (state, 2)])
    {
        let case = format!("{state} {times}");
        let fixture = Fixture::on_this_platform("de", times);
        // The search finds only what is in sight, and here that is everything.
        screen.set_size(PhysicalSize::new(480, 3000));
        fixture.appear(state);
        settle(&screen);
        let mut wanted: Vec<String> = [
            AccessibleRole::TextInput,
            AccessibleRole::Button,
            AccessibleRole::Switch,
        ]
        .into_iter()
        .flat_map(|role| labels(&fixture.sheet, role))
        .collect();

        screen.set_size(PhysicalSize::new(480, 260));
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
        let page = PAGE.start as usize..PAGE.end as usize;
        for line in pixels.chunks(480).skip(page.start).take(page.len()) {
            assert!(is_paper(line[0]) && is_paper(line[479]), "{case}");
        }

        // One step more for the field outside of the page.
        let mut reached = Vec::new();
        for _ in 0..=wanted.len() {
            let at = fixture.sheet.global::<Describe>().get_subject();
            assert!(at.x >= 0.0 && at.x + at.width <= 480.0, "{case}");
            // A control higher than the page shows its beginning.
            let bottom = at.y + at.height.min(PAGE.end - PAGE.start);
            let is_in_sight = at.y >= PAGE.start - 1.0 && bottom <= PAGE.end + 1.0;
            let name = String::from(at.help.label);
            assert!(is_in_sight, "{case}: {name} {} {}", at.y, at.height);
            reached.push(name);
            press(&fixture.sheet, Key::Tab);
            settle(&screen);
        }
        // The word beside a field has the name of the field too, for a screen reader.
        let show = fixture.say("show");
        for name in &mut wanted {
            if name.starts_with(&format!("{show}, ")) {
                name.clone_from(&show);
            }
        }
        wanted.sort();
        reached.sort();
        reached.dedup();
        wanted.dedup();
        assert_eq!(reached, wanted, "{case}");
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
    let paint = |state: &str, code: &str, scheme, (width, height), name: String| {
        let fixture = Fixture::on_this_platform(code, 1);
        screen.set_size(PhysicalSize::new(width, height));
        fixture.sheet.global::<Theme>().set_wanted(scheme);
        fixture.sheet.set_keys(model(keys(state)));
        fixture.appear(state);
        if name.starts_with("rtl") {
            turn_around(&fixture);
        }
        settle(&screen);
        fixture.type_for(state);
        settle(&screen);
        save(&screen, &folder.join(name + ".png"));
        fixture.sheet.hide().unwrap();
    };
    let (light, dark) = (ColorScheme::Light, ColorScheme::Dark);
    let (usual, smallest) = ((720, 440), (480, 260));
    for state in STATES {
        paint(state, "en", light, usual, format!("{state}-light"));
        paint(state, "en", dark, usual, format!("{state}-dark"));
        paint(state, "de", light, usual, format!("german-{state}"));
    }
    paint("locked", "en", light, usual, "rtl-locked".into());
    let warnings = [
        "login-refused",
        "gone",
        "key-missing",
        "key-does-not-fit",
        "aside",
        "aside-readable",
        "home-copy",
        "on",
        "on-differ",
        "change",
        "change-login",
        "off",
        "encrypted-copy",
        "failed-damaged",
        "failed-backups",
    ];
    for state in warnings {
        for code in ["en", "de"] {
            let name = format!("smallest-{state}-{code}");
            paint(state, code, light, smallest, name);
        }
    }
}
