// The app is built without an edition of the Slint language, and so is the screen here. Slint warns
// about that with a deprecated constant.
#![allow(deprecated)]

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use hoardling::help;
use hoardling::lang::Lang;
use hoardling::rules_view::{RuleProblem, compile};
use hoardling::settings as stored;
use hoardling::settings_view::{
    Fault, Field, Item, Leads, Named, New, Number, Part, Question, Section, State, ToCount,
    Unsaved, Widget, answer, change_or_ask, counted, entry_problem, forget_counts, notice, only,
    own_separator, part_of, place, search, section_of, sections, to_count,
};
use i_slint_backend_testing::{
    AccessibleRole, ElementHandle, ElementQuery, ElementRoot, mock_elapsed_time,
};
use slint::language::ColorScheme;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Key, Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{
    ComponentHandle, LogicalPosition, LogicalSize, Model, ModelRc, PhysicalSize, PlatformError,
    Rgb8Pixel, SharedString, Timer, TimerMode, VecModel,
};

slint::slint! {
    import { Theme } from "../../ui/ui/theme.slint";
    import { Describe, Described, Descriptions } from "../../ui/ui/describe.slint";
    import { Calm, QuietLabel } from "../../ui/ui/parts.slint";
    import { Settings, SettingsScreen } from "../../ui/ui/settings.slint";

    export { Describe, Settings, Theme }

    export struct FooterKey { key: string, action: string }

    // Stands in for the frame of Task 13, and looks like the window with the clips.
    export component Frame inherits Window {
        in-out property <string> query;
        in property <string> hint;
        in property <string> count;
        in property <[FooterKey]> keys;
        // Whole pixels of the screen.
        property <length> stroke: floor(1.1px / 1phx) * 1phx;
        in property <bool> shown: true;
        // Where the screen opens, or empty, and a number that goes up when it is there already.
        in-out property <string> section;
        in-out property <string> at;
        in-out property <int> asks;
        callback searched(typed: string);
        callback escaped();

        public function focus-search() { input.focus(); }
        public function open() { root.open-at("", ""); }
        public function open-at(section: string, setting: string) {
            root.section = section;
            root.at = setting;
            root.asks += 1;
        }

        preferred-width: 720px;
        preferred-height: 440px;
        min-width: 480px;
        min-height: 260px;
        background: Theme.surface;
        default-font-size: Theme.body;

        Descriptions {
            everything := FocusScope {
                focus-on-click: false;
                focus-on-tab-navigation: false;
                key-pressed(event) => {
                    if event.text == Key.Escape {
                        root.escaped();
                        return accept;
                    }
                    return reject;
                }

                VerticalLayout {
                    Described {
                        height: 48px;
                        focused: input.has-focus;

                        Rectangle {
                            x: Theme.edge - 22px;
                            width: 12px;
                            height: 12px;

                            Rectangle {
                                x: 0;
                                y: 0;
                                width: 9px;
                                height: 9px;
                                border-radius: self.width / 2;
                                border-width: root.stroke;
                                border-color: Theme.quiet;
                            }

                            for step in ceil(4px / 1phx): Rectangle {
                                x: 7.5px + step * 1phx;
                                y: self.x;
                                width: root.stroke;
                                height: root.stroke;
                                background: Theme.quiet;
                            }
                        }

                        count := QuietLabel {
                            x: parent.width - self.width - 2 * Theme.gap;
                            width: self.preferred-width;
                            text: root.count;
                            accessible-role: none;
                        }

                        if input.text.is-empty: QuietLabel {
                            x: Theme.edge;
                            text: root.hint;
                            font-size: 15px;
                            accessible-role: none;
                        }

                        input := TextInput {
                            x: Theme.edge;
                            width: count.x - self.x;
                            text <=> root.query;
                            color: Theme.text;
                            font-size: 15px;
                            text-cursor-width: 2px;
                            vertical-alignment: center;
                            accessible-label: root.hint;
                            edited => { root.searched(self.text); }
                        }
                    }

                    Rectangle {
                        height: 1px;
                        background: Theme.line;
                    }

                    Rectangle {
                        vertical-stretch: 1;

                        // Nothing outside can call the functions of the screen.
                        if root.shown: Calm {
                            SettingsScreen {
                                property <int> asks: root.asks;

                                init => { self.come(); }
                                changed asks => { self.come(); }

                                function come() {
                                    self.open();
                                    if !root.at.is-empty {
                                        self.open-at(root.section, root.at);
                                    }
                                }
                            }
                        }
                    }

                    Rectangle {
                        height: 1px;
                        background: Theme.line;
                    }

                    Rectangle {
                        height: 32px;

                        HorizontalLayout {
                            x: Theme.edge;
                            width: self.preferred-width;
                            spacing: 2 * Theme.gap;

                            for shown in root.keys: HorizontalLayout {
                                spacing: 5px;

                                QuietLabel {
                                    text: shown.key;
                                    color: Theme.text;
                                }

                                QuietLabel { text: shown.action; }
                            }
                        }
                    }
                }
            }
        }

        Rectangle {
            border-width: 1px;
            border-color: Theme.mark;
        }
    }
}

// From the logic to the screen. Task 14 can copy these.

fn text_model(texts: impl IntoIterator<Item = String>) -> ModelRc<SharedString> {
    let texts: Vec<SharedString> = texts.into_iter().map(SharedString::from).collect();
    ModelRc::new(VecModel::from(texts))
}

fn number_line(number: &Number) -> SettingLine {
    let asks = number.asks.as_ref();
    SettingLine {
        kind: SettingKind::Number,
        value: number.value as i32,
        minimum: number.min as i32,
        maximum: number.max as i32,
        no_limit: number.none.as_deref().unwrap_or_default().into(),
        unit: number.unit.as_str().into(),
        limits: number.refusal.as_str().into(),
        question: asks.map(|a| a.question.as_str()).unwrap_or_default().into(),
        delete: asks.map(|a| a.delete.as_str()).unwrap_or_default().into(),
        keep: asks.map(|a| a.keep.as_str()).unwrap_or_default().into(),
        ..SettingLine::default()
    }
}

fn choice_line(choices: &[Named], chosen: usize) -> SettingLine {
    SettingLine {
        kind: SettingKind::Choice,
        names: text_model(choices.iter().map(|c| c.name.to_string())),
        options: text_model(choices.iter().map(|c| c.label.clone())),
        chosen: chosen as i32,
        ..SettingLine::default()
    }
}

fn text_line(kind: SettingKind, text: &str) -> SettingLine {
    SettingLine {
        kind,
        text: text.into(),
        ..SettingLine::default()
    }
}

fn widget_line(widget: &Widget) -> SettingLine {
    match widget {
        Widget::Switch(on) => SettingLine {
            kind: SettingKind::Switch,
            on: *on,
            ..SettingLine::default()
        },
        Widget::Number(number) => number_line(number),
        Widget::Choice { choices, chosen } => choice_line(choices, *chosen),
        Widget::Text { text, hint } => SettingLine {
            hint: hint.as_str().into(),
            ..text_line(SettingKind::Text, text)
        },
        Widget::List { entries, add } => SettingLine {
            kind: SettingKind::List,
            entries: text_model(entries.iter().cloned()),
            add: add.as_str().into(),
            ..SettingLine::default()
        },
        Widget::Table => text_line(SettingKind::Table, ""),
        Widget::Key { keys, none } => SettingLine {
            screen: "recorder".into(),
            hint: none.as_str().into(),
            ..text_line(SettingKind::Key, keys)
        },
        Widget::Screen { id, state } => SettingLine {
            screen: (*id).into(),
            ..text_line(SettingKind::Link, state)
        },
        Widget::Button { state } => text_line(SettingKind::Button, state),
    }
}

fn field_line(id: &str, field: &Field) -> SettingLine {
    let line = match &field.part {
        Part::Number(number) => number_line(number),
        Part::Choice { choices, chosen } => choice_line(choices, *chosen),
        Part::Text { text, hint } => SettingLine {
            hint: hint.as_str().into(),
            ..text_line(SettingKind::Text, text)
        },
    };
    SettingLine {
        id: id.into(),
        part: field.name.as_str().into(),
        help: Help {
            label: field.label.as_str().into(),
            description: field.text.as_str().into(),
            ..Help::default()
        },
        whole: field.text.as_str().into(),
        ..line
    }
}

fn row(heading: &str, note: &str, item: &Item) -> SettingRow {
    let id = item.entry.id;
    let parts: Vec<SettingLine> = item.fields.iter().map(|f| field_line(id, f)).collect();
    SettingRow {
        heading: heading.into(),
        note: note.into(),
        line: SettingLine {
            id: id.into(),
            help: Help {
                label: item.label.as_str().into(),
                description: item.shown.as_str().into(),
                cost: item.cost.as_deref().unwrap_or_default().into(),
            },
            whole: item.text.as_str().into(),
            held: item.held.as_deref().unwrap_or_default().into(),
            problem: item.problem.as_deref().unwrap_or_default().into(),
            locked: item.locked,
            ..widget_line(&item.widget)
        },
        parts: ModelRc::new(VecModel::from(parts)),
        joined: item.joined,
    }
}

/// The rows of one section, or the hits of a search with the place of each group.
fn rows(shown: &[Section], searching: bool, lang: &Lang) -> Vec<SettingRow> {
    let mut rows = Vec::new();
    for section in shown {
        for group in &section.groups {
            let mut heading = match searching {
                true => place(section, group, lang),
                false => group.label.clone(),
            };
            let mut note = group.note.clone().unwrap_or_default();
            for item in &group.items {
                rows.push(row(&heading, &note, item));
                heading.clear();
                note.clear();
            }
        }
    }
    rows
}

/// The list on the left. In a search the arrow keys pass over the sections without a hit.
fn left(all: &[Section], hits: &[Section], searching: bool) -> Vec<SettingsSection> {
    let found = |section: &Section| hits.iter().any(|s| s.id == section.id);
    let stops = |section: &&Section| !searching || found(section);
    let id = |section: Option<&Section>| section.map(|s| s.id).unwrap_or_default().into();
    let row = |(at, section): (usize, &Section)| SettingsSection {
        id: section.id.into(),
        label: section.label.as_str().into(),
        found: searching && found(section),
        up: id(all[..at].iter().rev().find(stops)),
        down: id(all[at + 1..].iter().find(stops)),
    };
    all.iter().enumerate().map(row).collect()
}

/// Changes what differs and leaves everything else as it is, so that no control is built anew.
fn update<T: Clone + PartialEq + 'static>(
    model: &VecModel<T>,
    new: Vec<T>,
    same: impl Fn(&T, &T) -> bool,
    keep: impl Fn(&T, &mut T),
) {
    let count = model.row_count();
    let as_before = count == new.len() && model.iter().zip(&new).all(|(old, new)| same(&old, new));
    if !as_before {
        model.set_vec(new);
        return;
    }
    for (at, mut new) in new.into_iter().enumerate() {
        let Some(old) = model.row_data(at) else {
            return;
        };
        keep(&old, &mut new);
        if old != new {
            model.set_row_data(at, new);
        }
    }
}

fn update_rows(model: &VecModel<SettingRow>, new: Vec<SettingRow>) {
    let same = |old: &SettingRow, new: &SettingRow| old.line.id == new.line.id;
    update(model, new, same, |old, new| {
        let parts = old.parts.as_any().downcast_ref::<VecModel<SettingLine>>();
        if let Some(parts) = parts {
            let same = |old: &SettingLine, new: &SettingLine| old.part == new.part;
            update(parts, new.parts.iter().collect(), same, keep_texts);
            new.parts = old.parts.clone();
        }
        keep_texts(&old.line, &mut new.line);
    });
}

fn keep_texts(old: &SettingLine, new: &mut SettingLine) {
    for (old, new) in [
        (&old.names, &mut new.names),
        (&old.options, &mut new.options),
        (&old.entries, &mut new.entries),
    ] {
        if old.iter().eq(new.iter()) {
            *new = old.clone();
        }
    }
}

const HISTORY: &str = "/Users/mira/Library/Application Support/Hoardling/history.db";

const UNSAVED: Unsaved = Unsaved {
    clips: false,
    backups: false,
    others: true,
};

/// What the app keeps while the screen is open.
struct Keeper {
    loaded: stored::Loaded,
    lang: Lang,
    macos: bool,
    section: String,
    typed: String,
    /// What was found when it was typed.
    hits: Vec<&'static str>,
    questions: Vec<Question>,
    /// The last one of the person's own.
    separator: String,
    problems: Vec<RuleProblem>,
    faults: Vec<Fault>,
    unsaved: Unsaved,
    /// How many clips a clean-up with these limits would delete.
    clips: fn(&stored::Settings) -> Option<u64>,
    /// How many backups there are.
    backups: u64,
    /// What the worker still has to count, and whether it takes its time.
    to_count: Vec<ToCount>,
    is_slow: bool,
    shown: Rc<VecModel<SettingRow>>,
    left: Rc<VecModel<SettingsSection>>,
    calls: Vec<String>,
    /// Comes in from elsewhere just before the next change.
    intruder: Option<stored::Settings>,
    /// Makes every text longer.
    stretch: Option<fn(&mut SettingRow)>,
}

impl Keeper {
    fn state(&self) -> State<'_> {
        State {
            // `startup::acts_elevated` in the app.
            elevated: false,
            lends_rights: false,
            macos: self.macos,
            history: Some((Path::new(HISTORY), "14.2 MB")),
            problems: &self.problems,
            unread: self.loaded.problem.is_some(),
            paused: self.loaded.pause_recording,
            never_send_is_cut: self.loaded.never_send_is_cut,
            unsaved: self.unsaved,
            faults: &self.faults,
            questions: &self.questions,
            separator: &self.separator,
        }
    }

    fn all(&self) -> Vec<Section> {
        sections(&self.loaded.settings, self.state(), &self.lang)
    }

    fn show(&self, frame: &Frame) {
        let all = self.all();
        let searching = !self.typed.is_empty();
        let hits = only(&all, &self.hits);
        let same = |old: &SettingsSection, new: &SettingsSection| old.id == new.id;
        update(&self.left, left(&all, &hits, searching), same, |_, _| ());
        // Another version may have called the remembered one something else.
        let at = all.iter().position(|s| s.id == self.section).unwrap_or(0);
        let shown = match searching {
            true => &hits[..],
            false => &all[at..=at],
        };
        let mut rows = rows(shown, searching, &self.lang);
        if let Some(stretch) = self.stretch {
            rows.iter_mut().for_each(stretch);
        }
        update_rows(&self.shown, rows);

        let global = frame.global::<Settings>();
        global.set_section(at as i32);
        global.set_typed(self.typed.as_str().into());
        let say = |key| SharedString::from(self.lang.say(key, &[]));
        global.set_sections_label(say("settings.sections"));
        global.set_no_hits(say("settings.no-hits"));
        global.set_remove(say("settings.remove"));
        global.set_emptied(say("settings.emptied"));
        let count = self.hits.len() as u64;
        global.set_hits(match count {
            0 => SharedString::new(),
            count => self.lang.count("settings.hits", count, &[]).into(),
        });
        let notice = notice(self.state(), &self.lang);
        global.set_notice(
            notice.map_or_else(SettingsNotice::default, |notice| SettingsNotice {
                text: notice.text.into(),
                word: notice.word.into(),
            }),
        );
    }

    fn pick(&mut self, frame: &Frame, section: &str) {
        self.section = section.to_string();
        self.typed.clear();
        self.hits.clear();
        self.questions.clear();
        frame.set_query("".into());
        self.show(frame);
    }

    fn search(&mut self, frame: &Frame) {
        self.typed = frame.get_query().into();
        self.questions.clear();
        self.hits = match self.typed.is_empty() {
            true => Vec::new(),
            false => search(&self.all(), &self.typed),
        };
        self.show(frame);
    }

    fn change(&mut self, frame: &Frame, id: &str, new: New) -> bool {
        if let Some(settings) = self.intruder.take() {
            self.loaded.settings = settings;
        }
        let (settings, questions) = (&self.loaded.settings, &mut self.questions);
        let changed = change_or_ask(settings, questions, id, new.clone(), &self.lang);
        let taken = match changed {
            Ok(Some(settings)) => self.take(id, &new, settings).map(|()| true),
            Ok(None) => Ok(false),
            Err(why) => Err(why),
        };
        if let Err(why) = &taken {
            frame.global::<Settings>().set_refusal(why.into());
        }
        self.count();
        self.show(frame);
        taken.unwrap_or(false)
    }

    /// Whenever a question or a setting is new. In the app the worker counts, and the answer comes later.
    fn count(&mut self) {
        let wanted = to_count(&self.loaded.settings, &mut self.questions, &self.lang);
        self.to_count.extend(wanted);
        if !self.is_slow {
            self.counted();
        }
    }

    /// The numbers arrive. The app saves the settings here too.
    fn counted(&mut self) {
        while let Some(wanted) = self.to_count.pop() {
            let (wanted, lost) = match &wanted {
                ToCount::Clips(with) => (with, (self.clips)(with)),
                // `BackupPlan::would_remove` in the app. The next one takes a place too.
                ToCount::Backups(with) => {
                    let kept = u64::from(with.scheduled_backup.keep) - 1;
                    (with, Some(self.backups.saturating_sub(kept)))
                }
            };
            let (settings, questions) = (&self.loaded.settings, &mut self.questions);
            if let Some(settings) = counted(settings, questions, wanted, lost, &self.lang) {
                self.loaded.settings = settings;
                self.count();
            }
        }
    }

    /// Unless it is an entry that would stop all recording. The app saves the settings here.
    fn take(&mut self, id: &str, new: &New, settings: stored::Settings) -> Result<(), String> {
        let before = std::mem::replace(&mut self.loaded.settings, settings);
        let problems = compile(&self.loaded, &self.lang).problems;
        if let Some(why) = entry_problem(&problems, id, new, &self.loaded.settings) {
            self.loaded.settings = before;
            return Err(why);
        }
        if let Some(own) = own_separator(&before) {
            self.separator = own.to_string();
        }
        self.problems = problems;
        Ok(())
    }

    fn answer(&mut self, frame: &Frame, id: &str, part: &str, delete: bool) {
        let (settings, questions) = (&self.loaded.settings, &mut self.questions);
        // The app saves these like any others.
        if let Some(settings) = answer(settings, questions, id, part, delete, &self.lang) {
            self.loaded.settings = settings;
        }
        self.count();
        self.show(frame);
    }
}

fn open_at(frame: &Frame, all: &[Section], id: &str) -> bool {
    let section = section_of(all, id);
    if let Some(section) = section {
        frame.invoke_open_at(section.into(), id.into());
    }
    section.is_some()
}

struct Fixture {
    frame: Frame,
    keeper: Rc<RefCell<Keeper>>,
}

impl Fixture {
    fn new() -> Self {
        i_slint_backend_testing::init_no_event_loop();
        Self::on_this_platform(stored::Settings::default(), "en")
    }

    fn with(settings: stored::Settings) -> Self {
        i_slint_backend_testing::init_no_event_loop();
        Self::on_this_platform(settings, "en")
    }

    fn on_this_platform(settings: stored::Settings, lang: &str) -> Self {
        let frame = Frame::new().unwrap();
        let nothing = tempfile::tempdir().unwrap();
        let mut loaded = stored::Settings::load(nothing.path());
        loaded.settings = settings;
        let lang = Lang::new(lang, &[]);
        let keeper = Keeper {
            problems: compile(&loaded, &lang).problems,
            loaded,
            lang,
            macos: false,
            section: "history".to_string(),
            typed: String::new(),
            hits: Vec::new(),
            questions: Vec::new(),
            separator: String::new(),
            faults: Vec::new(),
            unsaved: Unsaved::default(),
            clips: |_| Some(0),
            backups: 0,
            to_count: Vec::new(),
            is_slow: false,
            shown: Rc::default(),
            left: Rc::default(),
            calls: Vec::new(),
            intruder: None,
            stretch: None,
        };
        let global = frame.global::<Settings>();
        global.set_rows(keeper.shown.clone().into());
        global.set_sections(keeper.left.clone().into());
        keeper.show(&frame);
        let keeper = Rc::new(RefCell::new(keeper));

        macro_rules! on {
            ($callback:ident, |$keeper:ident, $frame:ident $(, $arg:ident)*| $body:expr) => {{
                let (weak, shared) = (frame.as_weak(), keeper.clone());
                global.$callback(move |$($arg),*| {
                    let $frame = weak.unwrap();
                    let mut $keeper = shared.borrow_mut();
                    $body
                });
            }};
        }
        on!(on_picked, |keeper, frame, id| {
            keeper.pick(&frame, &id);
        });
        on!(on_switched, |keeper, frame, id, on| {
            keeper.change(&frame, &id, New::Switch(on));
        });
        on!(on_numbered, |keeper, frame, id, part, value| {
            keeper.change(&frame, &id, part_of(&part, New::Number(value.into())))
        });
        on!(on_answered, |keeper, frame, id, part, delete| {
            keeper.answer(&frame, &id, &part, delete);
        });
        on!(on_chosen, |keeper, frame, id, part, name| {
            keeper.change(&frame, &id, part_of(&part, New::Text(name.into())));
        });
        on!(on_written, |keeper, frame, id, part, text| {
            keeper.change(&frame, &id, part_of(&part, New::Text(text.into())))
        });
        on!(on_added, |keeper, frame, id, text| {
            keeper.change(&frame, &id, New::Added(text.into()))
        });
        on!(on_rewritten, |keeper, frame, id, index, was, text| {
            let (at, was, text) = (index as usize, was.into(), text.into());
            keeper.change(&frame, &id, New::Edited { at, was, text })
        });
        on!(on_removed, |keeper, frame, id, index, was| {
            let (at, was) = (index as usize, was.into());
            keeper.change(&frame, &id, New::Removed { at, was });
        });
        on!(on_opened, |keeper, _frame, id, screen| {
            keeper.calls.push(format!("open {screen} for {id}"));
        });
        on!(on_run, |keeper, _frame, id| {
            keeper.calls.push(format!("run {id}"));
        });
        on!(on_noticed, |keeper, frame| {
            match notice(keeper.state(), &keeper.lang).map(|notice| notice.leads) {
                Some(Leads::Setting(id)) => {
                    open_at(&frame, &keeper.all(), id);
                }
                Some(Leads::Status) => keeper.calls.push("open status".to_string()),
                _ => (),
            }
        });
        let (weak, shared) = (frame.as_weak(), keeper.clone());
        // A search that finds nearly everything takes a fifth of a second.
        let pause = Timer::default();
        frame.on_searched(move |_| {
            let (weak, shared) = (weak.clone(), shared.clone());
            let wait = Duration::from_millis(100);
            pause.start(TimerMode::SingleShot, wait, move || {
                shared.borrow_mut().search(&weak.unwrap());
            });
        });
        let shared = keeper.clone();
        frame.on_escaped(move || shared.borrow_mut().calls.push("escaped".into()));

        frame.set_hint("Search settings".into());
        frame.global::<Describe>().set_in_place(true);
        frame.show().unwrap();
        send(&frame, WindowEvent::WindowActiveChanged(true));
        frame.invoke_open();
        settle();
        Self { frame, keeper }
    }

    fn settings(&self) -> stored::Settings {
        self.keeper.borrow().loaded.settings.clone()
    }

    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut self.keeper.borrow_mut().calls)
    }

    /// Changes the settings from elsewhere, for example by hand in the file.
    fn set(&self, change: impl FnOnce(&mut stored::Settings)) {
        let mut keeper = self.keeper.borrow_mut();
        change(&mut keeper.loaded.settings);
        keeper.problems = compile(&keeper.loaded, &keeper.lang).problems;
        keeper.count();
        drop(keeper);
        self.show();
    }

    fn show(&self) {
        self.keeper.borrow().show(&self.frame);
        settle();
    }

    fn resize(&self, width: f32, height: f32) {
        let size = LogicalSize::new(width, height);
        send(&self.frame, WindowEvent::Resized { size });
    }

    fn press(&self, key: impl Into<SharedString>) {
        let text = key.into();
        let down = WindowEvent::KeyPressed { text: text.clone() };
        send(&self.frame, down);
        send(&self.frame, WindowEvent::KeyReleased { text });
    }

    fn type_text(&self, text: &str) {
        for letter in text.chars() {
            self.press(letter);
        }
    }

    /// Replaces a number and presses Enter.
    fn enter(&self, text: &str) {
        for _ in 0..8 {
            self.press(Key::Backspace);
        }
        self.type_text(text);
        self.press(Key::Return);
    }

    fn click(&self, x: f32, y: f32) {
        let position = LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        send(&self.frame, WindowEvent::PointerMoved { position });
        send(
            &self.frame,
            WindowEvent::PointerPressed { position, button },
        );
        send(
            &self.frame,
            WindowEvent::PointerReleased { position, button },
        );
        wait(2);
    }

    fn scroll(&self, by: f32) {
        let window = self.frame.window();
        let size = window.size().to_logical(window.scale_factor());
        let position = LogicalPosition::new(size.width - 60.0, size.height / 2.0);
        let event = WindowEvent::PointerScrolled {
            position,
            delta_x: 0.0,
            delta_y: by,
        };
        send(&self.frame, event);
        wait(500);
    }

    fn go_to(&self, section: &str) {
        self.frame
            .global::<Settings>()
            .invoke_picked(section.into());
        wait(1);
        self.frame.invoke_open();
        settle();
    }

    /// What the app does when something elsewhere names a setting.
    fn open_at(&self, id: &str) -> bool {
        let all = self.keeper.borrow().all();
        let found = open_at(&self.frame, &all, id);
        settle();
        found
    }

    /// What the frame does when the window hides. It is the same when another screen comes.
    fn leave(&self) {
        self.frame.invoke_focus_search();
        self.frame.hide().unwrap();
        wait(1);
        self.frame.set_shown(false);
        self.keeper.borrow_mut().questions.clear();
        self.show();
    }

    /// Opens the window with this screen, at a setting if there is one.
    fn come_back(&self, id: &str) {
        let section = section_of(&self.keeper.borrow().all(), id);
        self.frame.set_section(section.unwrap_or_default().into());
        self.frame.set_at(id.into());
        self.frame.set_shown(true);
        self.frame.show().unwrap();
        settle();
    }

    /// The worker has counted.
    fn arrive(&self) {
        self.keeper.borrow_mut().counted();
        self.keeper.borrow().show(&self.frame);
        wait(1);
    }

    /// What the app does with `News::Clips`.
    fn change_history(&self, clips: fn(&stored::Settings) -> Option<u64>) {
        let mut keeper = self.keeper.borrow_mut();
        keeper.clips = clips;
        forget_counts(&mut keeper.questions);
        keeper.count();
        keeper.show(&self.frame);
    }

    /// Goes to a control of the section with Tab.
    fn tab_to(&self, id: &str, part: &str) {
        for _ in 0..40 {
            self.press(Key::Tab);
            if self.focus() == (id.to_string(), part.to_string()) {
                return;
            }
        }
        panic!("no {id} {part}");
    }

    fn kind(&self) -> SettingKind {
        self.frame.global::<Settings>().get_focused().kind
    }

    fn focus(&self) -> (String, String) {
        let focused = self.frame.global::<Settings>().get_focused();
        (focused.id.into(), focused.part.into())
    }

    fn by_id(&self, id: &str) -> Vec<ElementHandle> {
        ElementHandle::find_by_element_id(&self.frame, id).collect()
    }

    fn page(&self) -> Place {
        area(&self.by_id("SettingsScreen::page")[0])
    }

    /// Where the control in focus is on screen.
    fn spot(&self) -> Place {
        let subject = self.frame.global::<Describe>().get_subject();
        Place {
            x: subject.x,
            y: subject.y,
            width: subject.width,
            height: subject.height,
        }
    }

    fn part(&self, role: AccessibleRole, label: &str) -> ElementHandle {
        let found = by_role(&self.frame, role);
        let mut found = found
            .into_iter()
            .filter(|e| e.accessible_label().is_some_and(|name| name == label));
        found
            .next()
            .unwrap_or_else(|| panic!("no {role:?} {label}"))
    }

    fn has(&self, role: AccessibleRole, label: &str) -> bool {
        let mut found = by_role(&self.frame, role).into_iter();
        found.any(|e| e.accessible_label().is_some_and(|name| name == label))
    }

    fn click_on(&self, role: AccessibleRole, label: &str) {
        let at = area(&self.part(role, label));
        self.click(at.x + 30.0, at.y + 12.0);
    }

    /// Whether Esc works on the control in focus before it leaves the screen.
    fn is_open(&self) -> bool {
        self.frame.global::<Settings>().get_focused().open
    }

    fn headings(&self) -> Vec<String> {
        let shown = self.keeper.borrow().shown.clone();
        let headings = shown.iter().map(|row| String::from(row.heading));
        headings.filter(|heading| !heading.is_empty()).collect()
    }

    fn shown_ids(&self) -> Vec<String> {
        let shown = self.keeper.borrow().shown.clone();
        shown.iter().map(|row| row.line.id.into()).collect()
    }

    fn search(&self, typed: &str) {
        self.click(200.0, 24.0);
        self.frame.set_query(typed.into());
        self.frame.invoke_searched(typed.into());
        wait(100);
        settle();
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl Place {
    fn holds(self, other: Place) -> bool {
        other.y > self.y - 0.6 && other.y + other.height < self.y + self.height + 0.6
    }
}

fn area(element: &ElementHandle) -> Place {
    let (at, size) = (element.absolute_position(), element.size());
    Place {
        x: at.x,
        y: at.y,
        width: size.width,
        height: size.height,
    }
}

fn by_role(root: &impl ElementRoot, role: AccessibleRole) -> Vec<ElementHandle> {
    let found = ElementQuery::from_root(root).match_accessible_role(role);
    found.find_all()
}

thread_local! {
    /// How long the test has waited so far.
    static WAITED: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

fn wait(millis: u64) {
    let time = Duration::from_millis(millis);
    WAITED.set(WAITED.get() + time);
    mock_elapsed_time(time);
}

/// Until the timers have run and the pause after a new page is over.
fn settle() {
    for millis in [1, 2, 2, 600] {
        wait(millis);
    }
}

fn send(window: &impl ComponentHandle, event: WindowEvent) {
    window.window().dispatch_event(event);
    wait(1);
}

/// Every stop of the Tab key in a section, the way the logic lists them.
fn stops(section: &Section) -> Vec<(String, String)> {
    let mut stops = Vec::new();
    for item in section.groups.iter().flat_map(|g| &g.items) {
        let id = item.entry.id;
        if item.widget != Widget::Table {
            stops.push((id.to_string(), String::new()));
        }
        let parts = item.fields.iter().map(|f| (id.to_string(), f.name.clone()));
        stops.extend(parts);
    }
    stops
}

#[test]
fn every_setting_is_shown_once() {
    let fixture = Fixture::new();
    let all = fixture.keeper.borrow().all();
    let left: Vec<_> = by_role(&fixture.frame, AccessibleRole::ListItem)
        .iter()
        .map(|e| String::from(e.accessible_label().unwrap()))
        .collect();
    let labels: Vec<_> = all.iter().map(|s| s.label.clone()).collect();
    assert_eq!(left, labels);

    // What is scrolled out of the window cannot be found.
    fixture.resize(720.0, 3000.0);
    let mut said = Vec::new();
    for section in &all {
        fixture.go_to(section.id);
        for element in ElementQuery::from_root(&fixture.frame).find_all() {
            let role = element.accessible_role().unwrap_or(AccessibleRole::None);
            if role != AccessibleRole::None {
                said.extend(element.accessible_description());
            }
        }
    }
    let settings = help::ALL
        .iter()
        .filter(|e| e.control != help::Control::None);
    for entry in settings {
        let count = said.iter().filter(|text| text.starts_with(entry.text));
        assert_eq!(count.count(), 1, "{}", entry.id);
    }
}

#[test]
fn the_keyboard_reaches_every_control_and_keeps_it_in_view() {
    let fixture = Fixture::new();
    let all = fixture.keeper.borrow().all();
    for (width, height) in [(720.0, 440.0), (480.0, 260.0)] {
        fixture.resize(width, height);
        fixture.go_to("history");
        for (at, section) in all.iter().enumerate() {
            assert_eq!(fixture.kind(), SettingKind::Sections);
            let page = fixture.page();
            for stop in stops(section) {
                fixture.press(Key::Tab);
                assert_eq!(fixture.focus(), stop);
                let spot = fixture.spot();
                // Of a list that is too high, the line of the keys is in view.
                let high = spot.height > page.height;
                let top = spot.y >= page.y - 0.6 || fixture.kind() == SettingKind::List;
                assert!(
                    page.holds(spot) || (high && top),
                    "{stop:?} at {spot:?} in {page:?}"
                );
            }
            // Back the same way.
            for stop in stops(section).iter().rev().skip(1) {
                fixture.press(Key::Backtab);
                assert_eq!(fixture.focus(), *stop);
                let spot = fixture.spot();
                assert!(page.holds(spot) || spot.height > page.height, "{stop:?}");
            }
            fixture.press(Key::Backtab);
            assert_eq!(fixture.kind(), SettingKind::Sections);
            fixture.press(Key::DownArrow);
            let next = (at + 1).min(all.len() - 1);
            assert_eq!(fixture.keeper.borrow().section, all[next].id);
            // The chosen section is in view on the left too.
            let left = by_role(&fixture.frame, AccessibleRole::ListItem);
            let chosen = left
                .iter()
                .find(|e| e.accessible_item_selected() == Some(true));
            assert!(page.holds(area(chosen.expect("a chosen section"))));
        }
    }
}

#[test]
fn every_kind_of_control_is_worked_by_keyboard_and_keeps_the_focus() {
    let fixture = Fixture::new();
    let stays = |id: &str, part: &str| {
        assert_eq!(fixture.focus(), (id.to_string(), part.to_string()));
    };
    fixture.tab_to("max-age-days", "");
    fixture.type_text("50");
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().max_age_days, Some(50));
    stays("max-age-days", "");
    fixture.press(Key::UpArrow);
    fixture.press(Key::Tab);
    assert_eq!(fixture.settings().max_age_days, Some(51));
    stays("kind-limits", "image");
    fixture.type_text("90");
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().kind_limits.image, Some(90));
    stays("kind-limits", "image");
    fixture.press(Key::UpArrow);
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().kind_limits.image, Some(91));

    fixture.tab_to("clear-on-quit", "");
    for on in [true, false] {
        fixture.press(" ");
        assert_eq!(fixture.settings().clear_on_quit, on);
        stays("clear-on-quit", "");
    }
    fixture.tab_to("compact", "");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["run compact"]);
    settle();
    fixture.tab_to("scheduled-backup", "every");
    fixture.press(Key::RightArrow);
    fixture.press(Key::RightArrow);
    assert_eq!(fixture.settings().scheduled_backup.every.name(), "week");
    fixture.press(Key::Tab);
    fixture.type_text("D:\\Backup");
    // Without a folder there was a sentence, which moved the rows.
    settle();
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().scheduled_backup.folder, "D:\\Backup");
    stays("scheduled-backup", "folder");
    fixture.tab_to("file-rules", "");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["open rules for file-rules"]);

    fixture.go_to("privacy");
    fixture.tab_to("skip-apps", "");
    fixture.press(Key::Return);
    fixture.type_text("KeePassXC.exe");
    fixture.press(Key::Return);
    fixture.type_text("mstsc.exe");
    fixture.press(Key::Return);
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().skip_apps, ["KeePassXC.exe", "mstsc.exe"]);
    stays("skip-apps", "");
    fixture.press(Key::DownArrow);
    fixture.press(Key::DownArrow);
    fixture.press(Key::Delete);
    assert_eq!(fixture.settings().skip_apps, ["KeePassXC.exe"]);
    stays("skip-apps", "");

    fixture.go_to("window");
    fixture.tab_to("hotkey", "");
    fixture.press(" ");
    assert_eq!(fixture.calls(), ["open recorder for hotkey"]);
}

#[test]
fn a_change_that_touches_other_rows_leaves_the_focus_alone() {
    let fixture = Fixture::new();
    fixture.go_to("system");
    fixture.tab_to("scripts", "");
    let held = |id: &str| {
        let shown = fixture.keeper.borrow().shown.clone();
        let row = shown.iter().find(|row| row.line.id == id).unwrap();
        String::from(row.line.held)
    };
    let before = fixture.spot().y;
    assert!(held("outside-programs").contains("Scripts"));
    fixture.press(" ");
    assert_eq!(held("outside-programs"), "");
    assert!(held("programs").contains("Let scripts start programs"));
    assert_eq!(fixture.focus().0, "scripts");
    assert_eq!(fixture.spot().y, before);
    fixture.press(" ");
    assert!(!fixture.settings().scripts);

    // Another language changes every word there is.
    fixture.go_to("history");
    fixture.tab_to("kind-limits", "files");
    fixture.type_text("7");
    fixture.keeper.borrow_mut().lang = Lang::new("de", &[]);
    fixture.set(|settings| settings.sync = true);
    assert_eq!(fixture.focus().1, "files");
    fixture.type_text("5");
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().kind_limits.files, Some(75));
    fixture.part(AccessibleRole::Spinbox, "Dateien, Tage");
}

#[test]
fn a_text_of_their_own_gets_a_field_and_the_focus_is_never_lost() {
    let fixture = Fixture::new();
    fixture.go_to("pasting");
    fixture.tab_to("paste-separator", "");
    let fields = || {
        by_role(&fixture.frame, AccessibleRole::TextInput)
            .iter()
            .filter(|e| e.accessible_label().is_some_and(|name| name == "Own text"))
            .count()
    };
    assert_eq!(fields(), 0);
    for want in ["\t", ",", ""] {
        fixture.press(Key::RightArrow);
        assert_eq!(fixture.settings().paste_separator, want);
        assert_eq!(fixture.kind(), SettingKind::Choice);
    }
    assert_eq!(fields(), 1);
    fixture.press(Key::Tab);
    assert_eq!(fixture.kind(), SettingKind::Text);
    fixture.type_text(" / ");
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().paste_separator, " / ");
    assert_eq!(fixture.kind(), SettingKind::Text);

    // Exactly what one of the choices stands for: the field goes, and the choice has the focus.
    for _ in 0..3 {
        fixture.press(Key::Backspace);
    }
    fixture.type_text(",");
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().paste_separator, ",");
    assert_eq!(fields(), 0);
    assert_eq!(fixture.kind(), SettingKind::Choice);
    fixture.press(Key::LeftArrow);
    assert_eq!(fixture.settings().paste_separator, "\t");

    // The text of their own comes back after a look at the other choices.
    fixture.set(|settings| settings.paste_separator = " / ".into());
    fixture.press(Key::LeftArrow);
    assert_eq!(fixture.settings().paste_separator, ",");
    fixture.press(Key::RightArrow);
    assert_eq!(fixture.settings().paste_separator, " / ");
}

#[test]
fn typing_narrows_the_settings_and_says_where_they_belong() {
    let fixture = Fixture::new();
    fixture.search("images");
    assert!(fixture.shown_ids().contains(&"ocr".to_string()));
    assert_eq!(
        fixture.headings(),
        [
            "History \u{203a} how much is kept",
            "Pasting and editing \u{203a} editing and tools",
            "Sync \u{203a} each paired computer",
            "System \u{203a} start and updates",
        ][..fixture.headings().len()]
    );
    // No section is the one on screen, and those with a hit are told apart.
    let left = by_role(&fixture.frame, AccessibleRole::ListItem);
    assert!(
        left.iter()
            .all(|e| e.accessible_item_selected() != Some(true))
    );
    let found = fixture.keeper.borrow().left.clone();
    let found: Vec<_> = found.iter().filter(|s| s.found).map(|s| s.id).collect();
    assert_eq!(found.len(), {
        let mut sections: Vec<_> = fixture.headings();
        sections
            .iter_mut()
            .for_each(|h| *h = h.split(" \u{203a} ").next().unwrap().to_string());
        sections.dedup();
        sections.len()
    });

    // The limits by kind need their heading when the age is not there.
    fixture.search("limits by kind");
    assert_eq!(fixture.shown_ids(), ["kind-limits"]);
    fixture.part(AccessibleRole::Groupbox, "Limits by kind");
    let headings = ElementHandle::find_by_element_type_name(&fixture.frame, "Table");
    assert_eq!(headings.count(), 1);

    // A hit is changed like any other row.
    fixture.tab_to("kind-limits", "image");
    fixture.type_text("30");
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().kind_limits.image, Some(30));
    assert_eq!(fixture.focus().1, "image");

    // The keys belong to the search field again.
    fixture.click(200.0, 24.0);
    assert_eq!(fixture.kind(), SettingKind::Nothing);

    fixture.search("qqqq");
    let nothing = "No setting matches. Try another word.";
    fixture.part(AccessibleRole::Text, nothing);
    assert_eq!(fixture.shown_ids(), [""; 0]);

    // Picking a section ends the search.
    let sync = area(&fixture.part(AccessibleRole::ListItem, "Sync"));
    fixture.click(sync.x + 80.0, sync.y + 10.0);
    assert_eq!(fixture.frame.get_query(), "");
    assert_eq!(
        fixture.headings(),
        ["this computer", "each paired computer"]
    );
    assert_eq!(fixture.kind(), SettingKind::Sections);
}

#[test]
fn a_click_on_a_section_first_hands_over_what_was_typed() {
    // More than that needs no question.
    let fixture = Fixture::with(stored::Settings {
        max_clips: Some(400),
        ..stored::Settings::default()
    });
    fixture.tab_to("max-clips", "");
    fixture.type_text("500");
    let privacy = area(&fixture.part(AccessibleRole::ListItem, "Privacy"));
    fixture.click(privacy.x + 80.0, privacy.y + 10.0);
    assert_eq!(fixture.settings().max_clips, Some(500));
    assert_eq!(fixture.keeper.borrow().section, "privacy");

    // A screen reader presses it without going there first.
    fixture.go_to("history");
    fixture.tab_to("max-clips", "");
    fixture.type_text("700");
    let sync = fixture.part(AccessibleRole::ListItem, "Sync");
    sync.invoke_accessible_default_action();
    // The timer starts with the next turn.
    wait(1);
    wait(2);
    assert_eq!(fixture.settings().max_clips, Some(700));
    assert_eq!(fixture.keeper.borrow().section, "sync");
}

#[test]
fn a_list_that_changed_underneath_is_not_overwritten() {
    let fixture = Fixture::with(stored::Settings {
        skip_apps: vec!["KeePassXC.exe".into(), "mstsc.exe".into()],
        ..stored::Settings::default()
    });
    fixture.go_to("privacy");
    fixture.tab_to("skip-apps", "");
    fixture.press(Key::DownArrow);
    fixture.press(Key::Return);
    fixture.press(Key::End);
    fixture.type_text("x");
    let mut other = fixture.settings();
    other.skip_apps = vec![
        "1Password.exe".into(),
        "KeePassXC.exe".into(),
        "mstsc.exe".into(),
    ];
    fixture.keeper.borrow_mut().intruder = Some(other.clone());
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().skip_apps, other.skip_apps);
    let said = "Apps to leave out has changed in the meantime. Try again.";
    fixture.part(AccessibleRole::Text, said);
}

#[test]
fn a_number_that_is_refused_says_why_in_view() {
    let fixture = Fixture::new();
    fixture.resize(480.0, 260.0);
    fixture.go_to("look");
    fixture.tab_to("row-height", "");
    let page = fixture.page();
    fixture.type_text("99");
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().row_height, 1);
    let why = "Row height must be a whole number from 1 to 10.";
    let why = area(&fixture.part(AccessibleRole::Text, why));
    assert!(page.holds(why), "{why:?} in {page:?}");
    assert_eq!(fixture.focus().0, "row-height");

    // A sentence of several lines asks for more room than there is beneath the control.
    let german = Fixture::on_this_platform(stored::Settings::default(), "de");
    german.resize(480.0, 260.0);
    german.go_to("history");
    for part in ["image", "files", "other"] {
        german.tab_to("kind-limits", part);
        // It is there while the person still types.
        german.type_text("99999999");
        let texts = by_role(&german.frame, AccessibleRole::Text);
        let why = texts
            .iter()
            .find(|e| e.accessible_label().unwrap().contains("ganze Zahl"));
        let why = area(why.unwrap());
        assert!(german.page().holds(why), "{part} {why:?}");
        german.press(Key::Escape);
    }
}

#[test]
fn a_page_scrolls_only_when_it_has_to() {
    let fixture = Fixture::new();
    let marks = || fixture.by_id("ScrollMark::mark").len();
    let shades = || fixture.by_id("Fade::shade").len();
    fixture.resize(720.0, 900.0);
    fixture.go_to("sync");
    assert_eq!((marks(), shades()), (0, 0));

    fixture.resize(720.0, 440.0);
    fixture.go_to("pasting");
    assert_eq!((marks(), shades()), (1, 1));
    let top = || area(&fixture.by_id("SettingsScreen::rows")[0]).y;
    let start = top();
    fixture.tab_to("plain-by-default", "");
    assert_eq!(top(), start);
    fixture.scroll(-300.0);
    assert!(top() < start - 200.0, "{} {start}", top());
    // The keys bring back what they work on.
    fixture.press(" ");
    assert!(fixture.settings().plain_by_default);
    assert!(fixture.page().holds(fixture.spot()));

    // Down at the end the shade is gone, and another section starts at the top.
    fixture.scroll(-9000.0);
    assert_eq!((marks(), shades()), (1, 0));
    fixture.go_to("window");
    assert_eq!(top(), start);
    fixture.scroll(-300.0);
    fixture.press(Key::UpArrow);
    assert_eq!(fixture.keeper.borrow().section, "look");
    assert_eq!(top(), start);
}

#[test]
fn a_click_does_not_move_the_page() {
    let fixture = Fixture::new();
    fixture.go_to("pasting");
    let bottom = fixture.page().y + fixture.page().height;
    let top = || area(&fixture.by_id("SettingsScreen::rows")[0]).y;
    // One whose label is cut off by the lower edge.
    let cut = || {
        let switches = by_role(&fixture.frame, AccessibleRole::Switch);
        let mut switches = switches.iter().map(area);
        switches.find(|s| s.y + 18.0 < bottom && s.y + 23.0 > bottom)
    };
    for _ in 0..200 {
        if cut().is_some() {
            break;
        }
        fixture.scroll(-3.0);
    }
    let last = cut().unwrap();
    let start = top();
    let before = fixture.settings();
    fixture.click(last.x + last.width - 20.0, last.y + 14.0);
    assert!(fixture.settings() != before);
    assert_eq!(fixture.kind(), SettingKind::Switch);
    wait(500);
    assert!((top() - start).abs() < 0.5, "{} {start}", top());
}

#[test]
fn rings_and_marked_rows_keep_the_same_distance_from_the_edges() {
    let fixture = Fixture::new();
    for (width, height) in [(720.0, 440.0), (480.0, 260.0)] {
        fixture.resize(width, height);
        fixture.go_to("history");
        let page = fixture.page();
        fixture.tab_to("max-clips", "");
        let ring = fixture.spot();
        assert_eq!(ring.x, page.x + 8.0);
        assert_eq!(ring.x + ring.width, width - 12.0);
        for mark in fixture.by_id("ScrollMark::mark") {
            let mark = area(&mark);
            let (left, right) = (mark.x, mark.x + mark.width);
            assert!(right < page.x && left > page.x - 9.0 || left > ring.x + ring.width);
        }
        let row = area(&fixture.by_id("Sections::marked")[0]);
        assert_eq!((row.x, row.x + row.width), (8.0, page.x - 1.0 - 8.0));
    }
}

#[test]
fn it_opens_at_any_setting() {
    let fixture = Fixture::new();
    let all = fixture.keeper.borrow().all();
    for (width, height) in [(720.0, 440.0), (480.0, 260.0)] {
        fixture.resize(width, height);
        let page = fixture.page();
        for section in all.iter().rev() {
            for item in section.groups.iter().flat_map(|g| &g.items) {
                let id = item.entry.id;
                assert!(fixture.open_at(id));
                assert_eq!(fixture.keeper.borrow().section, section.id);
                let part = item.fields.first().map(|f| f.name.clone());
                let part = part.filter(|_| item.widget == Widget::Table);
                assert_eq!(fixture.focus(), (id.to_string(), part.unwrap_or_default()));
                let rows = fixture.by_id("SettingsScreen::shown");
                let spot = fixture.spot();
                let row = rows.iter().map(area).find(|r| r.holds(spot)).unwrap();
                assert!(page.holds(row) || row.y.round() == page.y, "{id} {row:?}");
            }
        }
    }

    // Again where it already is, after the page has moved, and out of a search.
    fixture.open_at("sound-on-copy");
    fixture.scroll(-9000.0);
    fixture.open_at("sound-on-copy");
    assert!(fixture.page().holds(fixture.spot()));
    fixture.press(" ");
    assert!(fixture.settings().sound_on_copy);
    fixture.search("images");
    fixture.open_at("row-height");
    assert_eq!(fixture.focus().0, "row-height");
    fixture.press(Key::UpArrow);
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().row_height, 2);

    // It asks for the focus once and not whenever the section is shown.
    fixture.go_to("privacy");
    fixture.go_to("look");
    assert_eq!(fixture.kind(), SettingKind::Sections);
    assert!(!fixture.open_at("no-such-setting"));
}

#[test]
fn a_long_list_keeps_the_line_of_the_keys_in_view() {
    let apps = (1..=30).map(|n| format!("program-{n}.exe"));
    let fixture = Fixture::with(stored::Settings {
        skip_apps: apps.collect(),
        ..stored::Settings::default()
    });
    fixture.go_to("privacy");
    fixture.tab_to("skip-apps", "");
    let page = fixture.page();
    let line = || {
        let current = by_role(&fixture.frame, AccessibleRole::ListItem);
        let mut current = current.iter().filter(|e| {
            let name = e.accessible_label().unwrap_or_default();
            name.starts_with("program-") && e.accessible_item_selected() == Some(true)
        });
        current.next().map(area)
    };
    for _ in 1..30 {
        fixture.press(Key::DownArrow);
        let line = line().unwrap();
        assert!(page.holds(line), "{line:?} in {page:?}");
    }
    // Writing in it keeps it there, and leaving the list and coming back too.
    fixture.press(Key::Return);
    fixture.press("x");
    assert!(page.holds(line().unwrap()));
    fixture.press(Key::Escape);
    fixture.press(Key::Backtab);
    fixture.press(Key::Tab);
    assert_eq!(fixture.focus().0, "skip-apps");
    assert!(page.holds(line().unwrap()));
}

#[test]
fn a_screen_reader_gets_role_state_and_description_once() {
    let fixture = Fixture::with(stored::Settings {
        max_age_days: Some(50),
        clear_on_quit: true,
        ..stored::Settings::default()
    });
    fixture.resize(720.0, 3000.0);
    let age = fixture.part(AccessibleRole::Spinbox, "Keep history for, days");
    assert_eq!(age.accessible_value().unwrap(), "50");
    let quit = fixture.part(AccessibleRole::Switch, "Clear history when quitting");
    assert_eq!(quit.accessible_checked(), Some(true));
    let kinds = fixture.part(AccessibleRole::Groupbox, "Limits by kind");
    let text = help::entry("kind-limits").unwrap().text;
    assert_eq!(kinds.accessible_description().unwrap(), text);
    fixture.part(AccessibleRole::Button, "Group for new clips, none");
    fixture.part(AccessibleRole::Text, "14.2 MB");
    let compact = fixture.part(AccessibleRole::Button, "Compact the history file");
    let said = compact.accessible_description().unwrap();
    assert!(said.ends_with(&format!("The history is in {HISTORY}.")));
    let left = fixture.part(AccessibleRole::List, "Sections");
    assert_eq!(left.accessible_item_count(), Some(7));
    let history = fixture.part(AccessibleRole::ListItem, "History");
    assert_eq!(history.accessible_item_index(), Some(0));
    assert_eq!(history.accessible_item_selected(), Some(true));

    let all = fixture.keeper.borrow().all();
    for section in &all {
        fixture.go_to(section.id);
        for element in ElementQuery::from_root(&fixture.frame).find_all() {
            let role = element.accessible_role().unwrap_or(AccessibleRole::None);
            let name = element.accessible_label().unwrap_or_default();
            assert!(
                role == AccessibleRole::None || !name.trim().is_empty(),
                "{role:?} {:?} without a name",
                element.id()
            );
            let described = help::ALL.iter().any(|e| name.starts_with(e.text));
            assert!(
                role == AccessibleRole::None || !described,
                "read twice: {name}"
            );
        }
    }
}

#[test]
fn what_the_limits_spare_is_said_once() {
    let fixture = Fixture::new();
    fixture.resize(720.0, 3000.0);
    let spared = "Kept, pinned and grouped clips and clips with a hotkey stay.";
    // Shown as a text of its own, at the end of a shown text, and at the end of what is read out.
    let said = || {
        let all = ElementQuery::from_root(&fixture.frame).find_all();
        let labels: Vec<_> = all.iter().filter_map(|e| e.accessible_label()).collect();
        let own = labels.iter().filter(|text| *text == spared).count();
        let ends = labels.iter().filter(|text| text.ends_with(spared)).count();
        let read = all.iter().filter_map(|e| e.accessible_description());
        (
            own,
            ends,
            read.filter(|text| text.ends_with(spared)).count(),
        )
    };
    assert_eq!(said(), (1, 1, 5));
    fixture.search("max-clips");
    assert_eq!(fixture.shown_ids(), ["max-clips"]);
    assert_eq!(said(), (1, 1, 1));
    fixture.search("limits by kind");
    assert_eq!(said(), (1, 1, 1));
    fixture.search("max-clip-mb");
    assert_eq!(fixture.shown_ids(), ["max-clip-mb"]);
    assert_eq!(said(), (0, 0, 0));
}

fn twice(text: &mut SharedString) {
    let words = text.split(' ').map(|word| word.repeat(2));
    *text = words.collect::<Vec<_>>().join(" ").into();
}

#[test]
fn long_words_find_room_in_a_small_window() {
    let fixture = Fixture::new();
    fixture.keeper.borrow_mut().stretch = Some(|row| {
        twice(&mut row.heading);
        twice(&mut row.note);
        twice(&mut row.line.help.label);
        twice(&mut row.line.help.description);
        twice(&mut row.line.held);
        twice(&mut row.line.text);
    });
    fixture.resize(480.0, 260.0);
    let all = fixture.keeper.borrow().all();
    for section in &all {
        fixture.go_to(section.id);
        let page = fixture.page();
        assert!(page.width > 280.0);
        // The names on the left have the room that is there.
        let names = by_role(&fixture.frame, AccessibleRole::ListItem);
        assert!(names.iter().map(area).all(|n| n.x + n.width <= page.x));
        let mut below = 0.0;
        let rows = fixture.by_id("SettingsScreen::shown");
        assert!(!rows.is_empty());
        for row in rows {
            let row = area(&row);
            assert!(row.x + row.width <= page.x + page.width, "{}", section.id);
            assert!(row.y >= below - 0.1);
            below = row.y + row.height;
        }
        for _ in stops(section) {
            fixture.press(Key::Tab);
            let spot = fixture.spot();
            assert!(spot.x + spot.width <= page.x + page.width);
            assert!(page.holds(spot) || spot.height > page.height);
        }
    }
}

#[test]
fn a_locked_setting_can_be_seen_but_not_changed() {
    let fixture = Fixture::new();
    fixture.keeper.borrow_mut().macos = true;
    fixture.go_to("window");
    fixture.tab_to("win-v", "");
    fixture.press(" ");
    assert!(!fixture.settings().win_v);
    let win_v = fixture.part(AccessibleRole::Switch, "Open with Win+V");
    assert_eq!(win_v.accessible_enabled(), Some(false));
    let said = win_v.accessible_description().unwrap();
    assert!(said.ends_with("Windows only."), "{said}");
}

const LOST: &str = "4,995 clips would be deleted for good.";

/// Somebody with 5000 clips, the oldest of them 5000 days old.
fn hoarder() -> Fixture {
    let fixture = Fixture::on_this_platform(
        stored::Settings {
            max_clips: Some(5000),
            ..stored::Settings::default()
        },
        "en",
    );
    fixture.keeper.borrow_mut().clips = |limits| {
        let kinds = &limits.kind_limits;
        let limits = [
            limits.max_clips,
            limits.max_age_days,
            limits.max_history_mb,
            kinds.image,
        ];
        let kept = limits.into_iter().flatten().min().unwrap_or(5000);
        Some(5000 - u64::from(kept.min(5000)))
    };
    fixture
}

#[test]
fn a_limit_that_deletes_clips_waits_for_a_yes() {
    i_slint_backend_testing::init_no_event_loop();
    type Way = (&'static str, fn(&Fixture));
    let ways: [Way; 8] = [
        ("Enter", |f| f.press(Key::Return)),
        ("Tab", |f| f.press(Key::Tab)),
        ("Shift+Tab", |f| f.press(Key::Backtab)),
        ("an arrow key and Tab", |f| {
            f.press(Key::UpArrow);
            f.press(Key::DownArrow);
            f.press(Key::Tab);
        }),
        ("a click into the search field", |f| f.click(200.0, 24.0)),
        ("a click on another setting", |f| {
            f.click_on(AccessibleRole::Spinbox, "Other clips, days");
        }),
        ("a click on a section", |f| {
            f.click_on(AccessibleRole::ListItem, "Privacy");
        }),
        ("a screen reader", |f| {
            f.press(Key::Escape);
            let limit = f.part(AccessibleRole::Spinbox, "Number of clips, clips");
            limit.set_accessible_value("5");
            wait(1);
        }),
    ];
    for (way, leave) in ways {
        for (width, height) in [(720.0, 440.0), (480.0, 260.0)] {
            let fixture = hoarder();
            fixture.resize(width, height);
            settle();
            fixture.tab_to("max-clips", "");
            fixture.type_text("5");
            assert_eq!(fixture.settings().max_clips, Some(5000));
            leave(&fixture);
            settle();
            assert_eq!(fixture.settings().max_clips, Some(5000), "{way}");
            assert_eq!(fixture.keeper.borrow().section, "history", "{way}");
            let asks = fixture.has(AccessibleRole::Text, LOST);
            assert!(asks, "{way} {width}");
            let question = fixture.part(AccessibleRole::Text, LOST);
            let polite = Some(slint::language::AccessibleLiveness::Polite);
            assert_eq!(question.accessible_live_region(), polite);
            assert!(fixture.page().holds(area(&question)), "{way} {width}");
            let field = fixture.part(AccessibleRole::Spinbox, "Number of clips, clips");
            assert_eq!(field.accessible_value().unwrap(), "5");
            assert!(field.accessible_description().unwrap().ends_with(LOST));

            // No is a click away, and yes is too.
            fixture.click_on(AccessibleRole::Button, "Keep 5,000");
            assert_eq!(fixture.settings().max_clips, Some(5000), "{way}");
            assert!(!fixture.has(AccessibleRole::Text, LOST), "{way}");
            let field = fixture.part(AccessibleRole::Spinbox, "Number of clips, clips");
            assert_eq!(field.accessible_value().unwrap(), "5000");
            assert_eq!(fixture.focus().0, "max-clips");
            settle();
            fixture.enter("5");
            settle();
            fixture.click_on(AccessibleRole::Button, "Delete them");
            assert_eq!(fixture.settings().max_clips, Some(5), "{way}");
            assert!(!fixture.has(AccessibleRole::Text, LOST), "{way}");
        }
    }
}

#[test]
fn a_question_is_answered_by_keyboard_but_not_by_chance() {
    i_slint_backend_testing::init_no_event_loop();
    let fixture = hoarder();
    fixture.tab_to("max-clips", "");
    fixture.type_text("5");
    fixture.press(Key::Return);
    assert!(fixture.is_open());
    // Keys right after it were meant for something else.
    fixture.press(Key::Tab);
    fixture.press(Key::RightArrow);
    assert_eq!(fixture.kind(), SettingKind::Answer);
    fixture.press(Key::Return);
    fixture.press(" ");
    let delete = area(&fixture.part(AccessibleRole::Button, "Delete them"));
    fixture.click(delete.x + 10.0, delete.y + 10.0);
    assert_eq!(fixture.settings().max_clips, Some(5000));
    settle();
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().max_clips, Some(5));
    // The answer is gone, and the keyboard is where it was.
    assert_eq!(fixture.kind(), SettingKind::Number);
    assert_eq!(fixture.focus().0, "max-clips");
    assert!(!fixture.is_open());

    // The first one keeps the old value, and so does Esc from anywhere.
    let fixture = hoarder();
    let (left, right) = (Key::LeftArrow, Key::RightArrow);
    let ways: [&[Key]; 6] = [
        &[Key::Tab, Key::Return],
        &[Key::Tab, left, Key::Return],
        &[Key::Tab, right, right, left, Key::Return],
        &[Key::Tab, Key::Escape],
        &[Key::Tab, right, Key::Escape],
        &[Key::Escape],
    ];
    for way in ways {
        fixture.tab_to("max-clips", "");
        fixture.type_text("5");
        fixture.press(Key::Return);
        settle();
        for key in way {
            fixture.press(*key);
        }
        assert_eq!(fixture.settings().max_clips, Some(5000));
        assert!(!fixture.has(AccessibleRole::Text, LOST));
        assert_eq!(fixture.focus().0, "max-clips");
        assert_eq!(fixture.calls(), [""; 0]);
        settle();
    }
    // Only the next Esc leaves.
    fixture.press(Key::Escape);
    assert_eq!(fixture.calls(), ["escaped"]);

    // Another number asks again, and one that deletes nothing asks for nothing.
    fixture.enter("5");
    settle();
    fixture.enter("4999");
    fixture.part(AccessibleRole::Text, "1 clip would be deleted for good.");
    fixture.part(AccessibleRole::Button, "Delete it");
    settle();
    fixture.enter("6000");
    assert_eq!(fixture.settings().max_clips, Some(6000));
    assert!(!fixture.has(AccessibleRole::Button, "Delete it"));

    // The same for one of the kinds, and without a number while the history is locked.
    fixture.keeper.borrow_mut().clips = |_| None;
    settle();
    fixture.tab_to("kind-limits", "image");
    fixture.type_text("7");
    fixture.press(Key::Return);
    settle();
    fixture.part(AccessibleRole::Text, "Clips could be deleted for good.");
    assert_eq!(fixture.settings().kind_limits.image, None);
    fixture.click_on(AccessibleRole::Button, "Delete them");
    assert_eq!(fixture.settings().kind_limits.image, Some(7));
    assert_eq!(fixture.focus(), ("kind-limits".into(), "image".into()));
}

/// With 150 ms between the keys, as somebody types who does not look up.
#[test]
fn the_next_number_answers_no_question() {
    i_slint_backend_testing::init_no_event_loop();
    let type_on = |fixture: &Fixture, keys: &[&str]| {
        for key in keys {
            wait(150);
            fixture.press(*key);
        }
    };
    let (tab, back) = (
        SharedString::from(Key::Tab),
        SharedString::from(Key::Backtab),
    );

    // On to the next limit.
    let fixture = hoarder();
    fixture.tab_to("max-clips", "");
    type_on(&fixture, &["5", "0", "0", "\n", &tab, "2", "0", "0", "\n"]);
    assert_eq!(fixture.settings().max_clips, Some(5000));

    // On to the next field, where the question comes up, and back to put the slip right.
    let fixture = hoarder();
    fixture.tab_to("max-clips", "");
    type_on(&fixture, &["5", &tab, &back, "5", "0", "0", "\n"]);
    assert_eq!(fixture.settings().max_clips, Some(5000));

    // Tab and Shift+Tab pass over the one that deletes.
    settle();
    fixture.enter("5");
    settle();
    fixture.press(Key::Tab);
    assert_eq!(fixture.kind(), SettingKind::Answer);
    fixture.press(Key::Tab);
    assert_eq!(fixture.focus().0, "max-history-mb");
    fixture.press(Key::Backtab);
    fixture.press(Key::Backtab);
    assert_eq!(fixture.focus().0, "max-clips");
    assert_eq!(fixture.kind(), SettingKind::Number);
}

#[test]
fn a_screen_reader_can_give_both_answers() {
    i_slint_backend_testing::init_no_event_loop();
    for (answer, limit) in [("Keep 5,000", 5000), ("Delete them", 5)] {
        let fixture = hoarder();
        fixture.tab_to("max-clips", "");
        fixture.enter("5");
        settle();
        let answer = fixture.part(AccessibleRole::Button, answer);
        // It says what is answered, wherever somebody comes from.
        assert_eq!(answer.accessible_description().unwrap(), LOST);
        answer.invoke_accessible_default_action();
        wait(1);
        assert_eq!(fixture.settings().max_clips, Some(limit));
        assert!(!fixture.has(AccessibleRole::Text, LOST));
        assert_eq!(fixture.focus().0, "max-clips");
    }
}

#[test]
fn a_question_that_ends_by_itself_leaves_the_keyboard_in_its_field() {
    i_slint_backend_testing::init_no_event_loop();
    type Way = (&'static str, fn(&Fixture));
    let ways: [Way; 5] = [
        ("Tab after the old number", |f| {
            f.press(Key::Backspace);
            f.type_text("5000");
            f.press(Key::Tab);
        }),
        ("Keep after the old number", |f| {
            f.press(Key::Backspace);
            f.type_text("5000");
            f.click_on(AccessibleRole::Button, "Keep 5,000");
        }),
        ("Delete after the old number", |f| {
            f.press(Key::Backspace);
            f.type_text("5000");
            f.click_on(AccessibleRole::Button, "Delete them");
        }),
        ("a change from elsewhere", |f| {
            f.press(Key::Tab);
            f.keeper.borrow_mut().clips = |_| Some(0);
            f.set(|settings| settings.max_age_days = Some(900));
        }),
        ("a yes", |f| {
            f.press(Key::Tab);
            f.press(Key::RightArrow);
            f.press(Key::Return);
        }),
    ];
    for (way, end) in ways {
        let fixture = hoarder();
        fixture.tab_to("max-clips", "");
        fixture.enter("5");
        settle();
        end(&fixture);
        settle();
        assert!(!fixture.has(AccessibleRole::Text, LOST), "{way}");
        assert_eq!(fixture.kind(), SettingKind::Number, "{way}");
        assert_eq!(fixture.focus().0, "max-clips", "{way}");
        fixture.press(Key::Escape);
        assert_eq!(fixture.calls(), ["escaped"], "{way}");
    }
}

#[test]
fn a_yes_is_for_the_number_that_stands_there() {
    i_slint_backend_testing::init_no_event_loop();
    let fixture = hoarder();
    // The sentence is the same for every number then.
    fixture.keeper.borrow_mut().clips = |_| None;
    fixture.tab_to("max-clips", "");
    fixture.enter("500");
    settle();
    for _ in 0..3 {
        fixture.press(Key::Backspace);
    }
    fixture.type_text("5");
    fixture.press(Key::Tab);
    fixture.press(Key::RightArrow);
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().max_clips, Some(5000));
    settle();
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().max_clips, Some(5));
}

#[test]
fn a_number_that_comes_later_is_read_before_it_is_answered() {
    i_slint_backend_testing::init_no_event_loop();
    let fixture = hoarder();
    fixture.keeper.borrow_mut().is_slow = true;
    fixture.tab_to("max-clips", "");
    fixture.enter("5");
    let uncounted = "Clips could be deleted for good.";
    fixture.part(AccessibleRole::Text, uncounted);
    fixture.press(Key::Tab);
    fixture.press(Key::RightArrow);
    settle();
    fixture.arrive();
    fixture.part(AccessibleRole::Text, LOST);
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().max_clips, Some(5000));
    settle();
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().max_clips, Some(5));

    // It is answered without a number too.
    settle();
    fixture.enter("4");
    settle();
    fixture.press(Key::Tab);
    fixture.press(Key::RightArrow);
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().max_clips, Some(4));
    fixture.arrive();
    assert!(!fixture.has(AccessibleRole::Text, uncounted));

    // Nothing would be deleted, so nobody has to say yes.
    settle();
    fixture.keeper.borrow_mut().clips = |_| Some(0);
    fixture.enter("3");
    fixture.press(Key::Tab);
    assert_eq!(fixture.kind(), SettingKind::Answer);
    fixture.arrive();
    assert_eq!(fixture.settings().max_clips, Some(3));
    assert!(!fixture.has(AccessibleRole::Text, uncounted));
    assert_eq!(fixture.kind(), SettingKind::Number);

    // It finds nobody any more.
    settle();
    fixture.enter("2");
    fixture.leave();
    fixture.arrive();
    fixture.come_back("max-clips");
    assert_eq!(fixture.settings().max_clips, Some(3));
}

#[test]
fn a_changed_history_brings_a_new_number_and_a_new_pause() {
    i_slint_backend_testing::init_no_event_loop();
    let fixture = hoarder();
    fixture.keeper.borrow_mut().is_slow = true;
    let to_delete = |typed: &str| {
        fixture.enter(typed);
        fixture.arrive();
        settle();
        fixture.press(Key::Tab);
        fixture.press(Key::RightArrow);
    };
    fixture.tab_to("max-clips", "");
    to_delete("500");
    fixture.change_history(|_| Some(4600));
    fixture.part(
        AccessibleRole::Text,
        "4,500 clips would be deleted for good.",
    );
    fixture.arrive();
    fixture.part(
        AccessibleRole::Text,
        "4,600 clips would be deleted for good.",
    );
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().max_clips, Some(5000));
    settle();
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().max_clips, Some(500));

    // A copy that changes nothing about it holds nobody up.
    settle();
    to_delete("400");
    fixture.change_history(|_| Some(4600));
    fixture.arrive();
    fixture.press(Key::Return);
    assert_eq!(fixture.settings().max_clips, Some(400));
}

#[test]
fn fewer_backups_ask_like_a_limit() {
    i_slint_backend_testing::init_no_event_loop();
    let fixture = hoarder();
    fixture.keeper.borrow_mut().backups = 4;
    let kept = || fixture.settings().scheduled_backup.keep;
    fixture.tab_to("scheduled-backup", "keep");
    for (keys, want) in [
        (&[Key::Return][..], 5),
        (&[Key::RightArrow, Key::Return], 2),
    ] {
        fixture.enter("2");
        fixture.part(AccessibleRole::Text, "3 older backups would be deleted.");
        fixture.part(AccessibleRole::Button, "Keep 5");
        assert_eq!(kept(), 5);
        settle();
        fixture.press(Key::Tab);
        for key in keys {
            fixture.press(*key);
        }
        assert_eq!(kept(), want);
        assert!(!fixture.has(AccessibleRole::Button, "Keep 5"));
        settle();
    }
    // None would go.
    fixture.keeper.borrow_mut().backups = 0;
    fixture.enter("1");
    assert_eq!(kept(), 1);
}

#[test]
fn leaving_keeps_the_old_limit() {
    i_slint_backend_testing::init_no_event_loop();
    let fixture = hoarder();
    let number = || fixture.part(AccessibleRole::Spinbox, "Number of clips, clips");
    let is_old = || {
        assert_eq!(fixture.settings().max_clips, Some(5000));
        assert!(!fixture.has(AccessibleRole::Text, LOST));
        assert_eq!(number().accessible_value().unwrap(), "5000");
    };
    // Typed only, and already asked about.
    for enter in [false, true] {
        fixture.tab_to("max-clips", "");
        fixture.type_text("5");
        if enter {
            fixture.press(Key::Return);
            fixture.part(AccessibleRole::Text, LOST);
        }
        fixture.leave();
        assert_eq!(fixture.settings().max_clips, Some(5000));
        fixture.come_back("");
        is_old();
        // And it does not come back with the next key.
        fixture.press(Key::Tab);
        settle();
        is_old();
        fixture.frame.invoke_open();
        settle();
    }

    // Going to another section is no yes either.
    fixture.tab_to("max-clips", "");
    fixture.type_text("5");
    fixture.click_on(AccessibleRole::ListItem, "Privacy");
    fixture.click_on(AccessibleRole::ListItem, "Privacy");
    assert_eq!(fixture.keeper.borrow().section, "history");
    settle();
    fixture.click_on(AccessibleRole::ListItem, "Privacy");
    assert_eq!(fixture.keeper.borrow().section, "privacy");
    fixture.go_to("history");
    is_old();
}

#[test]
fn leaving_hands_over_what_is_finished() {
    i_slint_backend_testing::init_no_event_loop();
    let typed = |section: &str, id: &str, enter: bool, text: &str| {
        let fixture = Fixture::on_this_platform(stored::Settings::default(), "en");
        fixture.go_to(section);
        fixture.tab_to(id, "");
        if enter {
            fixture.press(Key::Return);
        }
        fixture.type_text(text);
        assert!(fixture.is_open());
        fixture.leave();
        assert_eq!(fixture.kind(), SettingKind::Nothing);
        let after = fixture.settings();
        // Nothing of it is left to be handed over later.
        fixture.come_back("");
        assert!(!fixture.is_open());
        for _ in 0..12 {
            fixture.press(Key::Tab);
            assert!(!fixture.is_open());
        }
        assert!(fixture.settings() == after, "{id}");
        after
    };
    let after = typed("privacy", "clear-clipboard-after", false, "30");
    assert_eq!(after.clear_clipboard_after, Some(30));
    let after = typed("privacy", "skip-apps", true, "KeePassXC.exe");
    assert_eq!(after.skip_apps, ["KeePassXC.exe"]);
    let after = typed("pasting", "timestamp-format", false, "x");
    assert!(after.timestamp_format.contains('x'));
    // These cannot be taken. The entry would stop all recording, and nobody would see it.
    let usual = stored::Settings::default();
    assert!(typed("privacy", "skip-apps", true, "a.exe -x") == usual);
    assert!(typed("look", "row-height", false, "99") == usual);
}

#[test]
fn the_screen_opens_at_a_setting_while_it_is_made() {
    let fixture = Fixture::new();
    for id in ["theme", "clear-on-quit", "import-settings", "theme"] {
        fixture.leave();
        fixture.come_back(id);
        assert_eq!(fixture.focus().0, id);
        assert!(fixture.page().holds(fixture.spot()), "{id}");
    }
    fixture.leave();
    fixture.come_back("");
    assert_eq!(fixture.kind(), SettingKind::Sections);
}

#[test]
fn an_entry_that_would_stop_recording_is_refused() {
    let fixture = Fixture::new();
    fixture.go_to("privacy");
    fixture.tab_to("skip-apps", "");
    fixture.press(Key::Return);
    fixture.type_text("a.exe -x");
    fixture.press(Key::Return);
    assert!(fixture.settings().skip_apps.is_empty());
    let why = "This never matches. Name only the program, with nothing after it.";
    fixture.part(AccessibleRole::Text, why);
    assert_eq!(fixture.frame.global::<Settings>().get_notice().text, "");
}

#[test]
fn paused_recording_is_said_above_the_rows() {
    let fixture = Fixture::with(stored::Settings {
        skip_apps: vec!["ok.exe".into(), "a.exe -x".into()],
        ..stored::Settings::default()
    });
    fixture.resize(480.0, 260.0);
    fixture.show();
    let bar = "Recording is paused because of \u{201c}Apps to leave out\u{201d}.";
    let notice = || fixture.part(AccessibleRole::Button, &format!("{bar} Change"));
    // It stays in sight, and its keys lead to the entry.
    let at = area(&notice());
    fixture.scroll(-9000.0);
    assert_eq!(area(&notice()), at);
    fixture.press(Key::Tab);
    assert_eq!(fixture.kind(), SettingKind::Notice);
    fixture.press(Key::Return);
    settle();
    assert_eq!(fixture.keeper.borrow().section, "privacy");
    assert_eq!(fixture.focus().0, "skip-apps");
    // The entry and the sentence together are higher than the small page.
    fixture.resize(720.0, 440.0);
    let why = "a.exe -x: This never matches. Name only the program, with nothing after it. Recording is paused until you correct it.";
    let said = fixture.part(AccessibleRole::Text, why);
    let polite = Some(slint::language::AccessibleLiveness::Polite);
    assert_eq!(said.accessible_live_region(), polite);
    let list = fixture.part(AccessibleRole::List, "Apps to leave out");
    assert!(list.accessible_description().unwrap().ends_with(why));

    // A text that was deleted says how the entry goes.
    settle();
    fixture.press(Key::DownArrow);
    fixture.press(Key::Return);
    for _ in 0..8 {
        fixture.press(Key::Backspace);
    }
    fixture.press(Key::Return);
    fixture.part(
        AccessibleRole::Text,
        "Press Esc and then Delete to remove it.",
    );
    fixture.press(Key::Escape);
    settle();
    fixture.press(Key::UpArrow);

    // Corrected, both are gone.
    fixture.press(Key::DownArrow);
    fixture.press(Key::DownArrow);
    fixture.press(Key::Delete);
    assert_eq!(fixture.settings().skip_apps, ["ok.exe"]);
    assert!(!fixture.has(AccessibleRole::Text, why));
    assert!(!fixture.has(AccessibleRole::Button, &format!("{bar} Change")));

    // A file that could not be read is a matter for the status screen.
    settle();
    fixture.keeper.borrow_mut().loaded.pause_recording = true;
    fixture.show();
    assert!(fixture.page().holds(fixture.spot()));
    let bar = "Recording is paused, because the settings could not be read whole. Details";
    fixture.click_on(AccessibleRole::Button, bar);
    assert_eq!(fixture.calls(), ["open status"]);

    // The focus does not go with a notice.
    fixture.keeper.borrow_mut().unsaved = UNSAVED;
    fixture.show();
    let saved = Unsaved::default();
    for (paused, unsaved) in [(false, UNSAVED), (true, saved), (false, saved)] {
        fixture.frame.invoke_open();
        settle();
        if fixture.keeper.borrow().loaded.pause_recording {
            fixture.press(Key::Tab);
            assert_eq!(fixture.kind(), SettingKind::Notice);
        }
        fixture.keeper.borrow_mut().loaded.pause_recording = paused;
        fixture.keeper.borrow_mut().unsaved = unsaved;
        fixture.keeper.borrow().show(&fixture.frame);
        // Whoever asks for a place first makes the notice go before it can say anything.
        fixture.page();
        settle();
        assert_eq!(fixture.kind(), SettingKind::Sections);
        fixture.press(Key::DownArrow);
        fixture.press(Key::UpArrow);
        assert_eq!(fixture.keeper.borrow().section, "privacy");
    }

    // Without a word it leads nowhere and takes no focus.
    fixture.keeper.borrow_mut().loaded.pause_recording = false;
    fixture.keeper.borrow_mut().unsaved = UNSAVED;
    fixture.go_to("history");
    let bar = "The settings could not be saved, so the last changes are lost when Hoardling quits.";
    fixture.part(AccessibleRole::Text, bar);
    fixture.press(Key::Tab);
    assert_eq!(fixture.focus().0, "max-age-days");
}

#[test]
fn a_notice_leaves_the_control_in_focus_in_view() {
    let fixture = Fixture::new();
    fixture.resize(480.0, 260.0);
    settle();
    fixture.tab_to("max-history-mb", "");
    let before = fixture.page().height;
    fixture.keeper.borrow_mut().loaded.pause_recording = true;
    fixture.show();
    let page = fixture.page();
    assert!(page.height < before - 20.0, "{page:?}");
    let field = area(&fixture.part(AccessibleRole::Spinbox, "Size of the history, MB"));
    assert!(page.holds(field), "{field:?} in {page:?}");
}

#[test]
fn a_switch_that_the_system_turned_off_says_so() {
    let fixture = Fixture::with(stored::Settings {
        autostart: true,
        ..stored::Settings::default()
    });
    let why = "Windows has turned it off.";
    fixture.keeper.borrow_mut().faults = vec![Fault {
        id: "autostart",
        on: Some(false),
        sentence: why.to_string(),
    }];
    fixture.go_to("system");
    let start = fixture.part(AccessibleRole::Switch, "Start at login");
    assert_eq!(start.accessible_checked(), Some(false));
    fixture.part(AccessibleRole::Text, why);

    // The history is not encrypted before there is a password.
    fixture.go_to("privacy");
    fixture.tab_to("encrypted-database", "");
    fixture.press(Key::Return);
    assert!(!fixture.settings().encrypted_database);
    assert_eq!(fixture.calls(), ["open encryption for encrypted-database"]);
}

#[test]
fn what_is_refused_keeps_the_page_and_moves_nothing_under_a_click() {
    let fixture = Fixture::new();
    // Beneath the last row there is room for the sentence only after the page has moved.
    fixture.tab_to("scheduled-backup", "keep");
    fixture.type_text("0");
    let said =
        "Backups to keep: the number of backups to keep must be a whole number from 1 to 100.";
    fixture.click_on(AccessibleRole::ListItem, "Privacy");
    fixture.click_on(AccessibleRole::ListItem, "Privacy");
    assert_eq!(fixture.keeper.borrow().section, "history");
    let why = area(&fixture.part(AccessibleRole::Text, said));
    assert!(fixture.page().holds(why), "{why:?}");
    settle();
    fixture.click_on(AccessibleRole::ListItem, "Privacy");
    assert_eq!(fixture.keeper.borrow().section, "privacy");

    // A double click on any place of the page. The sentence comes in between.
    fixture.go_to("look");
    let before = fixture.settings();
    let page = fixture.page();
    let mut moved = 0;
    for step in 0..(page.height / 6.0) as i32 {
        fixture.go_to("look");
        fixture.tab_to("row-height", "");
        // The sentence from the last round went away just now.
        settle();
        fixture.type_text("0");
        let y = page.y + 3.0 + step as f32 * 6.0;
        // In the middle of a description, where a click changes nothing.
        let at = |label: &str| area(&fixture.part(AccessibleRole::Spinbox, label)).y;
        let below = at("Preview size, %");
        fixture.click(page.x + 200.0, y);
        moved += usize::from(at("Preview size, %") != below);
        fixture.click(page.x + 60.0, y);
        let after = fixture.settings();
        assert!(after == before, "{y}");
        settle();
    }
    assert!(moved > 20, "{moved}");
}

#[test]
fn a_double_click_starts_a_command_once() {
    let fixture = Fixture::new();
    fixture.go_to("system");
    fixture.tab_to("export-settings", "");
    fixture.press(Key::Return);
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["run export-settings"]);
    settle();
    let button = area(&fixture.part(AccessibleRole::Button, "Export settings"));
    fixture.click(button.x + 20.0, button.y + 10.0);
    fixture.click(button.x + 20.0, button.y + 10.0);
    assert_eq!(fixture.calls(), ["run export-settings"]);
    settle();
    fixture.press(" ");
    assert_eq!(fixture.calls(), ["run export-settings"]);
}

#[test]
fn rows_that_move_up_wait_before_they_are_clicked() {
    i_slint_backend_testing::init_no_event_loop();
    let settings = stored::Settings {
        skip_pages: vec!["https://bank.example/*".into()],
        ..stored::Settings::default()
    };
    for down in [4.0, 10.0, 14.0, 20.0, 26.0] {
        let fixture = Fixture::on_this_platform(settings.clone(), "en");
        fixture.go_to("privacy");
        fixture.tab_to("skip-pages", "");
        fixture.press(Key::DownArrow);
        settle();
        // A double click. The list has one line less after the first.
        let remove = area(&fixture.part(AccessibleRole::Button, "Remove"));
        let (x, y) = (remove.x + remove.width - 12.0, remove.y + down);
        fixture.click(x, y);
        fixture.click(x, y);
        assert_eq!(fixture.calls(), [""; 0], "{down}");
        assert!(fixture.settings().skip_pages.is_empty() || down > remove.height);
    }
}

#[test]
fn rows_that_a_sentence_moves_wait_before_they_are_clicked() {
    let fixture = Fixture::new();
    fixture.resize(720.0, 1400.0);
    settle();
    let link = || area(&fixture.part(AccessibleRole::Button, "Group for new clips, none"));
    fixture.tab_to("scheduled-backup", "every");
    let before = link().y;
    fixture.press(Key::RightArrow);
    let after = link();
    assert!(after.y > before + 10.0);
    let (x, y) = (after.x + after.width - 14.0, after.y + 10.0);
    fixture.click(x, y);
    assert_eq!(fixture.calls(), [""; 0]);
    settle();
    fixture.click(x, y);
    assert_eq!(fixture.calls(), ["open groups for active-group"]);

    // The same for the notice above all rows.
    fixture.tab_to("file-rules", "");
    settle();
    fixture.keeper.borrow_mut().loaded.pause_recording = true;
    fixture.keeper.borrow().show(&fixture.frame);
    wait(1);
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), [""; 0]);
    settle();
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["open rules for file-rules"]);
}

#[test]
fn zero_stands_for_no_limit_and_keeps_no_page() {
    i_slint_backend_testing::init_no_event_loop();
    let fixture = hoarder();
    fixture.tab_to("max-clips", "");
    fixture.type_text("0");
    fixture.click_on(AccessibleRole::ListItem, "Privacy");
    assert_eq!(fixture.keeper.borrow().section, "privacy");
    assert_eq!(fixture.settings().max_clips, None);
}

#[test]
fn a_search_keeps_its_rows_and_the_focus() {
    let fixture = Fixture::new();
    fixture.search("translations");
    assert_eq!(fixture.shown_ids(), ["language"]);
    fixture.tab_to("language", "");
    fixture.keeper.borrow_mut().lang = Lang::new("de", &[]);
    fixture.set(|settings| settings.language = "de".into());
    // No German text has the word.
    assert_eq!(fixture.shown_ids(), ["language"]);
    assert_eq!(fixture.kind(), SettingKind::Choice);
    fixture.press(Key::LeftArrow);
    assert!(fixture.settings().language != "de");

    // The search ends elsewhere, and the row in focus goes away with it.
    fixture.frame.set_query("".into());
    fixture.frame.invoke_searched("".into());
    wait(100);
    settle();
    assert_eq!(fixture.kind(), SettingKind::Sections);
    assert_eq!(fixture.shown_ids()[0], "max-age-days");

    // Typed, and on to a field of the page before the hits are there. The keyboard is still somewhere.
    fixture.click(200.0, 24.0);
    fixture.frame.invoke_searched("teapot".into());
    fixture.frame.set_query("teapot".into());
    fixture.click(300.0, 120.0);
    assert_eq!(fixture.kind(), SettingKind::Number);
    wait(100);
    settle();
    assert_eq!(fixture.shown_ids(), [""; 0]);
    assert_eq!(fixture.kind(), SettingKind::Sections);
    // Whoever still types in the search field stays there.
    fixture.search("clip");
    assert_eq!(fixture.kind(), SettingKind::Nothing);
}

#[test]
fn a_search_shows_where_the_keys_are_and_what_it_found() {
    let fixture = Fixture::new();
    fixture.go_to("pasting");
    fixture.search("sync");
    let count = fixture.shown_ids().len();
    let said = fixture.part(AccessibleRole::Text, &format!("{count} settings match."));
    let polite = Some(slint::language::AccessibleLiveness::Polite);
    assert_eq!(said.accessible_live_region(), polite);
    let selected = || {
        let left = by_role(&fixture.frame, AccessibleRole::ListItem);
        let mut left = left.iter();
        let chosen = left.find(|e| e.accessible_item_selected() == Some(true));
        chosen.map(|e| String::from(e.accessible_label().unwrap()))
    };
    assert_eq!(selected(), None);
    fixture.press(Key::Tab);
    assert_eq!(fixture.kind(), SettingKind::Sections);
    assert_eq!(selected().unwrap(), "Pasting and editing");
    // Down passes over the sections without a hit.
    let found = fixture.keeper.borrow().left.clone();
    let found: Vec<_> = found.iter().collect();
    let next = found[3..].iter().find(|s| s.found).unwrap();
    assert!(next.id != found[3].id);
    fixture.press(Key::DownArrow);
    assert_eq!(
        fixture.keeper.borrow().section,
        String::from(next.id.clone())
    );
    assert_eq!(fixture.frame.get_query(), "");

    // Another word shows its hits from the top.
    fixture.search("clip");
    let top = || area(&fixture.by_id("SettingsScreen::rows")[0]).y;
    let start = top();
    fixture.scroll(-300.0);
    assert!(top() < start - 200.0);
    fixture.search("clips");
    assert_eq!(top(), start);

    fixture.search("teapot");
    let nothing = "No setting matches. Try another word.";
    let said = fixture.part(AccessibleRole::Text, nothing);
    assert_eq!(said.accessible_live_region(), polite);
    assert!(!fixture.has(AccessibleRole::Text, "0 settings match."));
}

#[test]
fn opening_at_a_setting_loses_nothing_that_was_typed() {
    i_slint_backend_testing::init_no_event_loop();
    let fixture = hoarder();
    fixture.go_to("privacy");
    fixture.tab_to("clear-clipboard-after", "");
    fixture.type_text("30");
    assert!(fixture.open_at("theme"));
    assert_eq!(fixture.settings().clear_clipboard_after, Some(30));
    assert_eq!(fixture.focus().0, "theme");
    // A question is not left alone.
    fixture.go_to("history");
    fixture.tab_to("max-clips", "");
    fixture.type_text("5");
    fixture.open_at("theme");
    assert_eq!(fixture.keeper.borrow().section, "history");
    let question = area(&fixture.part(AccessibleRole::Text, LOST));
    assert!(fixture.page().holds(question));
    assert_eq!(fixture.settings().max_clips, Some(5000));
}

#[test]
fn the_list_on_the_left_follows_the_arrow_keys() {
    let fixture = Fixture::new();
    fixture.resize(480.0, 260.0);
    settle();
    let list = area(&fixture.by_id("SettingsScreen::left")[0]);
    for (key, last) in [(Key::DownArrow, "System"), (Key::UpArrow, "History")] {
        for _ in 0..6 {
            fixture.press(key);
        }
        let row = area(&fixture.part(AccessibleRole::ListItem, last));
        assert!(list.holds(row), "{last}: {row:?} in {list:?}");
    }
}

#[test]
fn an_unknown_section_is_the_first_one() {
    let fixture = Fixture::new();
    fixture.keeper.borrow_mut().section = "appearance".into();
    fixture.show();
    assert_eq!(fixture.shown_ids()[0], "max-age-days");
    let left = by_role(&fixture.frame, AccessibleRole::ListItem);
    assert_eq!(left[0].accessible_item_selected(), Some(true));
}

#[test]
fn esc_belongs_to_a_control_that_is_open() {
    let fixture = Fixture::new();
    let escapes = |id: &str| {
        assert!(fixture.is_open(), "{id}");
        fixture.press(Key::Escape);
        assert!(!fixture.is_open(), "{id}");
        assert_eq!(fixture.calls(), [""; 0], "{id}");
        assert_eq!(fixture.focus().0, id);
        fixture.press(Key::Escape);
        assert_eq!(fixture.calls(), ["escaped"], "{id}");
    };
    fixture.tab_to("max-age-days", "");
    assert!(!fixture.is_open());
    fixture.type_text("50");
    escapes("max-age-days");
    fixture.go_to("pasting");
    fixture.tab_to("timestamp-format", "");
    assert!(!fixture.is_open());
    fixture.type_text("x");
    escapes("timestamp-format");
    fixture.go_to("privacy");
    fixture.tab_to("skip-apps", "");
    assert!(!fixture.is_open());
    fixture.press(Key::Return);
    escapes("skip-apps");
}

#[test]
fn a_hotkey_stands_in_its_pill() {
    let fixture = Fixture::with(stored::Settings {
        hotkey: "F9".into(),
        ..stored::Settings::default()
    });
    fixture.go_to("window");
    let pills = || ElementHandle::find_by_element_type_name(&fixture.frame, "Chord").collect();
    let shown: Vec<ElementHandle> = pills();
    assert_eq!(shown.len(), 1);
    let pill = area(&shown[0]);
    fixture.part(AccessibleRole::Button, "Hotkey for the window, F9");
    fixture.click(pill.x + 5.0, pill.y + 9.0);
    assert_eq!(fixture.calls(), ["open recorder for hotkey"]);
    assert_eq!(fixture.kind(), SettingKind::Key);
    // Between the label and the pill a click only takes the focus.
    settle();
    fixture.click(pill.x - 40.0, pill.y + 9.0);
    assert_eq!(fixture.calls(), [""; 0]);

    fixture.set(|settings| settings.hotkey.clear());
    let shown: Vec<ElementHandle> = pills();
    assert_eq!(shown.len(), 0);
    fixture.part(AccessibleRole::Button, "Hotkey for the window, no key");
}

#[test]
fn a_note_stands_beneath_its_switch() {
    let fixture = Fixture::new();
    fixture.resize(720.0, 3000.0);
    fixture.go_to("pasting");
    let notes = || ElementHandle::find_by_element_type_name(&fixture.frame, "Held").count();
    let height =
        || area(&fixture.part(AccessibleRole::Switch, "Use cleaned text everywhere")).height;
    let (before, tall) = (notes(), height());
    fixture.set(|settings| settings.clean_links = true);
    assert_eq!(notes(), before - 1);
    assert!(height() < tall - 10.0, "{} {tall}", height());
}

struct Screen(Rc<MinimalSoftwareWindow>);

impl Platform for Screen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }

    /// Without this, a pause would last as long as the real clock says.
    fn duration_since_start(&self) -> Duration {
        WAITED.get()
    }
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

fn screen() -> Rc<MinimalSoftwareWindow> {
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Screen(screen.clone()))).unwrap();
    screen
}

#[test]
fn the_colours_on_the_left_say_where_the_keys_and_the_hits_are() {
    let screen = screen();
    let fixture = Fixture::on_this_platform(stored::Settings::default(), "en");
    fixture
        .frame
        .global::<Theme>()
        .set_wanted(ColorScheme::Light);
    screen.set_size(PhysicalSize::new(720, 440));
    settle();
    let theme = fixture.frame.global::<Theme>();
    let ink = |color: slint::Color| (color.red(), color.green(), color.blue());
    let (accent, marked) = (ink(theme.get_accent()), ink(theme.get_marked()));
    // What is painted in the marked part of a row on the left.
    let painted = |index: usize| {
        let row = area(&fixture.by_id("Sections::marked")[index]);
        let pixels = draw(&screen);
        let line = |y: usize| {
            let from = y * 720 + row.x as usize;
            &pixels[from..from + row.width as usize]
        };
        let lines = (row.y as usize..(row.y + row.height) as usize).flat_map(line);
        lines.map(|p| (p.r, p.g, p.b)).collect::<Vec<_>>()
    };
    let count = |index: usize, ink| painted(index).iter().filter(|p| **p == ink).count();
    assert!(count(0, accent) > 1000 && count(0, marked) == 0);
    fixture.press(Key::Tab);
    assert!(count(0, accent) == 0 && count(0, marked) > 1000);

    fixture.search("sync");
    let quiet = ink(theme.get_quiet());
    let light = |ink: (u8, u8, u8)| u32::from(ink.0) + u32::from(ink.1) + u32::from(ink.2);
    let darkest = |index: usize| painted(index).into_iter().map(light).min().unwrap();
    let found = fixture.keeper.borrow().left.clone();
    for (index, section) in found.iter().enumerate() {
        let is_quiet = darkest(index) >= light(quiet) - 20;
        assert_eq!(is_quiet, !section.found, "{}", section.label);
    }
    // In a search there is a ring instead, and only while the keys are there.
    assert_eq!(count(0, accent), 0);
    fixture.press(Key::Tab);
    assert_eq!(fixture.kind(), SettingKind::Sections);
    let ring = count(0, accent);
    assert!(ring > 200 && ring < 1000, "{ring}");
}

fn save(screen: &MinimalSoftwareWindow, path: std::path::PathBuf) {
    let size = screen.size();
    let pixels = draw(screen);
    let bytes: Vec<u8> = pixels.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    let file = std::fs::File::create(path).unwrap();
    let mut picture = png::Encoder::new(file, size.width, size.height);
    picture.set_color(png::ColorType::Rgb);
    let mut picture = picture.write_header().unwrap();
    picture.write_image_data(&bytes).unwrap();
}

fn footer(fixture: &Fixture, keys: &[(&str, &str)]) {
    let keys: Vec<FooterKey> = keys
        .iter()
        .map(|(key, action)| FooterKey {
            key: (*key).into(),
            action: (*action).into(),
        })
        .collect();
    fixture.frame.set_keys(ModelRc::new(VecModel::from(keys)));
}

/// The settings of somebody who has used the app for a while.
fn used() -> stored::Settings {
    let rule = |pattern: &str| stored::PatternRule {
        pattern: pattern.into(),
        app: None,
    };
    let mut settings = stored::Settings {
        max_age_days: Some(50),
        max_clips: Some(5000),
        max_history_mb: Some(500),
        active_group: vec!["Work".into(), "Invoices".into()],
        skip_apps: vec!["KeePassXC.exe".into(), "mstsc.exe".into()],
        skip_pages: vec!["https://bank.example/*".into()],
        skip_patterns: vec![
            rule("4[0-9]{15}"),
            rule("^sk-"),
            rule(concat!("BEGIN ", "PRIVATE KEY")),
        ],
        clear_clipboard_after: Some(45),
        paste_separator: " / ".into(),
        clean_links: true,
        ocr: true,
        ..stored::Settings::default()
    };
    settings.kind_limits.image = Some(90);
    settings.scheduled_backup.every = stored::Every::Week;
    settings.scheduled_backup.folder = "/Users/mira/Backup".into();
    settings.outside_editor.text = Some("C:\\Program Files\\Notepad++\\notepad++.exe".into());
    settings
}

/// PICTURES=<folder> cargo test -p hoardling --test settings_screen -- --ignored
#[test]
#[ignore = "draws pictures for a person to look at"]
fn pictures() {
    let folder = std::path::PathBuf::from(std::env::var_os("PICTURES").expect("PICTURES is set"));
    let only = std::env::var("ONLY").unwrap_or_default();
    let screen = screen();

    let ask = |f: &Fixture| {
        f.keeper.borrow_mut().clips = |_| Some(4995);
        f.tab_to("max-clips", "");
        f.enter("5");
        settle();
        f.press(Key::Tab);
    };
    let ask_backups = |f: &Fixture| {
        f.keeper.borrow_mut().backups = 4;
        f.tab_to("scheduled-backup", "keep");
        f.enter("2");
        settle();
        f.press(Key::Tab);
    };
    let pause = |f: &Fixture| {
        f.set(|settings| settings.skip_apps.push("tools/a.exe".into()));
        f.go_to("privacy");
    };
    let search_left = |f: &Fixture, typed: &str| {
        f.go_to("pasting");
        f.search(typed);
        f.press(Key::Tab);
    };

    type Set<'a> = &'a dyn Fn(&Fixture);
    let states: [(&str, &str, (u32, u32), Set); 30] = [
        ("question", "en", (720, 440), &ask),
        ("question-german", "de", (720, 440), &ask),
        ("question-small", "de", (480, 260), &ask),
        ("question-backups", "en", (720, 440), &ask_backups),
        ("question-backups-german", "de", (720, 440), &ask_backups),
        ("paused", "en", (720, 440), &pause),
        ("paused-german", "de", (720, 440), &pause),
        ("paused-small", "de", (480, 260), &pause),
        ("search-left", "en", (720, 440), &|f| search_left(f, "sync")),
        ("search-left-german", "de", (720, 440), &|f| {
            search_left(f, "sync")
        }),
        ("history-end-german", "de", (720, 440), &|f| {
            f.scroll(-9000.0)
        }),
        ("history", "en", (720, 440), &|_| ()),
        ("history-end", "en", (720, 440), &|f| f.scroll(-9000.0)),
        ("history-whole", "en", (720, 1100), &|_| ()),
        ("privacy", "en", (720, 440), &|f| {
            f.go_to("privacy");
            f.tab_to("skip-apps", "");
            f.press(Key::DownArrow);
        }),
        ("privacy-whole", "en", (720, 1200), &|f| f.go_to("privacy")),
        ("pasting", "en", (720, 440), &|f| f.go_to("pasting")),
        ("pasting-whole", "en", (720, 1300), &|f| f.go_to("pasting")),
        ("look", "en", (720, 440), &|f| {
            f.go_to("look");
            f.tab_to("theme", "");
        }),
        ("window-whole", "en", (720, 1300), &|f| f.go_to("window")),
        ("sync", "en", (720, 440), &|f| f.go_to("sync")),
        ("system-whole", "en", (720, 1100), &|f| f.go_to("system")),
        ("search", "en", (720, 440), &|f| f.search("images")),
        ("search-limits", "en", (720, 440), &|f| f.search("size")),
        ("no-hits", "en", (720, 440), &|f| f.search("teapot")),
        ("number", "en", (720, 440), &|f| {
            f.tab_to("max-age-days", "");
            f.type_text("365");
        }),
        ("refused", "en", (720, 440), &|f| {
            f.go_to("look");
            f.tab_to("row-height", "");
            f.type_text("99");
            f.press(Key::Return);
        }),
        ("history-german", "de", (720, 440), &|_| ()),
        ("german", "de", (720, 440), &|f| f.go_to("pasting")),
        ("small", "de", (480, 260), &|_| ()),
    ];
    for (theme, scheme) in [("light", ColorScheme::Light), ("dark", ColorScheme::Dark)] {
        for scale in [1, 2] {
            for (name, lang, (width, height), set) in states {
                if !name.starts_with(&only) {
                    continue;
                }
                let fixture = Fixture::on_this_platform(used(), lang);
                let scale_factor = scale as f32;
                send(
                    &fixture.frame,
                    WindowEvent::ScaleFactorChanged { scale_factor },
                );
                screen.set_size(PhysicalSize::new(width * scale, height * scale));
                let german = lang == "de";
                let hint = if german {
                    "Einstellungen durchsuchen"
                } else {
                    "Search settings"
                };
                fixture.frame.set_hint(hint.into());
                fixture.frame.global::<Theme>().set_wanted(scheme);
                // The new size counts as a change of the page, which holds back the first Enter.
                settle();
                set(&fixture);
                let move_on = if german { "weiter" } else { "next setting" };
                let back = match (fixture.is_open(), german) {
                    (true, true) => "nicht \u{e4}ndern",
                    (true, false) => "do not change",
                    (false, true) => "zur\u{fc}ck",
                    (false, false) => "back",
                };
                let keys: &[(&str, &str)] = match fixture.kind() {
                    SettingKind::Switch => &[("Space", "turn on or off")],
                    SettingKind::Number => {
                        &[("\u{2191}\u{2193}", "one step"), ("Enter", "take it")]
                    }
                    SettingKind::Choice => &[("\u{2190}\u{2192}", "choose")],
                    SettingKind::List => &[("Enter", "change"), ("Delete", "remove")],
                    SettingKind::Answer if german => &[
                        ("\u{2190}\u{2192}", "w\u{e4}hlen"),
                        ("Enter", "\u{fc}bernehmen"),
                    ],
                    SettingKind::Answer => &[("\u{2190}\u{2192}", "choose"), ("Enter", "take it")],
                    SettingKind::Sections if german => &[("\u{2191}\u{2193}", "Bereich")],
                    SettingKind::Sections => &[("\u{2191}\u{2193}", "section")],
                    _ => &[],
                };
                let keys = [keys, &[("Tab", move_on), ("Esc", back)]].concat();
                footer(&fixture, &keys);
                save(
                    &screen,
                    folder.join(format!("{name}-{theme}-{scale}00.png")),
                );
            }
        }
    }
}

/// A click as a person makes it, with time between down and up.
fn slow_click(fixture: &Fixture, label: &str) {
    let at = area(&fixture.part(AccessibleRole::Button, label));
    let position = LogicalPosition::new(at.x + 30.0, at.y + 12.0);
    let button = PointerEventButton::Left;
    send(&fixture.frame, WindowEvent::PointerMoved { position });
    send(
        &fixture.frame,
        WindowEvent::PointerPressed { position, button },
    );
    wait(80);
    send(
        &fixture.frame,
        WindowEvent::PointerReleased { position, button },
    );
    wait(2);
}

#[test]
fn a_click_on_delete_says_no_yes_to_a_number_that_was_not_read() {
    i_slint_backend_testing::init_no_event_loop();
    let fixture = hoarder();
    fixture.tab_to("max-clips", "");
    fixture.enter("500");
    settle();
    // Typed over, not handed over yet, and then the click on the answer to 500.
    for _ in 0..3 {
        fixture.press(Key::Backspace);
    }
    fixture.type_text("5");
    slow_click(&fixture, "Delete them");
    assert_ne!(fixture.settings().max_clips, Some(5));
}

#[test]
fn a_limit_changed_elsewhere_ends_a_question_that_would_only_loosen_it() {
    i_slint_backend_testing::init_no_event_loop();
    for elsewhere in [100, 500] {
        let fixture = hoarder();
        fixture.tab_to("max-clips", "");
        fixture.enter("500");
        settle();
        fixture.set(|settings| settings.max_clips = Some(elsewhere));
        settle();
        assert!(
            !fixture.has(AccessibleRole::Button, "Delete them"),
            "limit is {elsewhere} now, and the screen still asks"
        );
    }
}
