// The app is built without an edition of the Slint language, and so are its parts here. Slint warns
// about that with a deprecated constant.
#![allow(deprecated)]

use std::cell::{Ref, RefCell};
use std::rc::Rc;
use std::time::Duration;

use hoardling::help;
use hoardling::lang::Lang;
use i_slint_backend_testing::{
    AccessibleLiveness, AccessibleRole, ElementHandle, ElementQuery, mock_elapsed_time,
};
use slint::language::ColorScheme;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Key, Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{
    ComponentHandle, LogicalPosition, LogicalSize, Model, ModelRc, PhysicalSize, PlatformError,
    Rgb8Pixel, SharedString, VecModel,
};

slint::slint! {
    import { Theme } from "../ui/theme.slint";
    import { Describe, Descriptions, Help } from "../ui/describe.slint";
    import { QuietLabel } from "../ui/parts.slint";
    import { Hit, PickRow } from "../ui/commands.slint";
    import { GroupAction, Groups, GroupsScreen, GroupStep } from "../ui/groups.slint";

    export { Describe, GroupAction, Groups, GroupStep, Help, Hit, PickRow, Theme }

    export struct KeyHint {
        key: string,
        action: string,
    }

    component Magnifier inherits Rectangle {
        property <length> stroke: floor(1.1px / 1phx) * 1phx;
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

    // As much of the window as the screen needs around it, with the sizes of main.slint.
    export component Frame inherits Window {
        in property <bool> open;
        in-out property <string> query <=> input.text;
        in property <string> hint;
        in property <string> count;
        in property <[KeyHint]> keys;
        out property <bool> searching: input.has-focus;
        callback search(query: string);
        callback escaped();

        pure function command(key: string) -> string {
            return key == Key.UpArrow ? "up" : key == Key.DownArrow ? "down" : key == Key.PageUp ? "page-up" : key == Key.PageDown ? "page-down" : key == Key.Home ? "first" : key == Key.End ? "last" : key == Key.Return ? "paste" : key == Key.Delete ? "delete" : key == Key.F2 ? "rename-group" : key == Key.F7 ? "scroll-up" : key == Key.F8 ? "scroll-down" : "";
        }

        title: "Hoardling";
        preferred-width: 720px;
        preferred-height: 440px;
        min-width: 480px;
        min-height: 260px;
        no-frame: true;
        background: Theme.surface;
        default-font-size: Theme.body;
        forward-focus: input;

        Descriptions {
            FocusScope {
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
                    Rectangle {
                        height: 48px;

                        Magnifier { x: Theme.edge - 10px - self.width; }

                        count := QuietLabel {
                            x: parent.width - self.width - 2 * Theme.gap;
                            width: self.preferred-width;
                            text: root.count;
                        }

                        hint := QuietLabel {
                            x: Theme.edge;
                            text: root.hint;
                            font-size: 15px;
                            visible: root.query.is-empty;
                            accessible-role: none;
                        }

                        input := TextInput {
                            x: hint.visible ? Theme.edge - 4px : Theme.edge;
                            width: count.x - 2 * Theme.gap - self.x;
                            color: Theme.text;
                            font-size: 15px;
                            text-cursor-width: 2px;
                            vertical-alignment: center;
                            accessible-label: root.hint;
                            edited => { root.search(self.text); }
                            key-pressed(event) => {
                                let command = root.command(event.text);
                                return !command.is-empty && Groups.run(command, event.repeat) ? accept : reject;
                            }
                        }
                    }

                    Rectangle {
                        height: 1px;
                        background: Theme.line;
                    }

                    Rectangle {
                        vertical-stretch: 1;

                        if root.open: GroupsScreen {
                            search => { input.focus(); }
                            init => { self.open(); }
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

/// The sentences of `groups_view::TEXTS` that stand on this screen, in English and German.
const TEXTS: &[(&str, &str, &str)] = &[
    ("title-open", "Open a group", "Eine Gruppe öffnen"),
    (
        "title-new-parent",
        "Where should the new group go?",
        "Wohin soll die neue Gruppe?",
    ),
    ("title-move-into", "Move “{}” into", "„{}“ verschieben nach"),
    (
        "title-move-clips",
        "Move {} clips to a group",
        "{} Clips in eine Gruppe verschieben",
    ),
    (
        "title-name",
        "Name of the new group",
        "Name der neuen Gruppe",
    ),
    ("title-new-name", "New name for “{}”", "Neuer Name für „{}“"),
    ("all-clips", "All clips", "Alle Clips"),
    ("top", "Top level", "Oberste Ebene"),
    ("new", "New group “{}”", "Neue Gruppe „{}“"),
    (
        "name-taken",
        "There is already a group called “{}” in that place. Choose another name.",
        "An dieser Stelle gibt es schon eine Gruppe „{}“. Wählen Sie einen anderen Namen.",
    ),
    (
        "delete-ask",
        "Delete the group “{}”? Press Esc to keep it.",
        "Die Gruppe „{}“ löschen? Mit Esc bleibt sie erhalten.",
    ),
    (
        "delete-inside",
        "The {} groups inside it are deleted too.",
        "Ihre {} Untergruppen werden mitgelöscht.",
    ),
    (
        "delete-clips",
        "Should its {} clips be deleted too?",
        "Sollen auch ihre {} Clips gelöscht werden?",
    ),
    (
        "delete-no",
        "“No” keeps the clips and marks them Keep. This cannot be undone.",
        "„Nein“ behält die Clips und markiert sie als „Behalten“. Das lässt sich nicht rückgängig machen.",
    ),
    (
        "delete-yes",
        "“Yes” deletes the clips too, and you can undo all of it for 10 minutes or until Hoardling quits.",
        "„Ja“ löscht auch die Clips. Sie können alles 10 Minuten lang oder bis zum Beenden von Hoardling rückgängig machen.",
    ),
];

/// A row of `Store::groups`: every group stands right before those inside it.
#[derive(Clone)]
struct Group {
    id: i64,
    parent: Option<i64>,
    name: String,
    clips: u64,
}

fn group(id: i64, parent: i64, name: &str, clips: u64) -> Group {
    Group {
        id,
        parent: (parent > 0).then_some(parent),
        name: name.into(),
        clips,
    }
}

fn some_groups() -> Vec<Group> {
    vec![
        group(13, 0, "Addresses", 7),
        group(9, 0, "Recipes", 12),
        group(10, 9, "Weekdays", 6),
        group(8, 0, "Replies", 31),
        group(12, 0, "Trip to Lisbon", 24),
        group(1, 0, "Work", 3),
        group(2, 1, "Clients", 0),
        group(3, 2, "Hofmann & Söhne", 14),
        group(4, 3, "Lease 2027", 9),
        group(5, 4, "Signed", 2),
        group(6, 5, "Attachments", 11),
        group(7, 1, "Invoices", 1204),
        group(11, 0, "משפחה", 9),
    ]
}

/// The part of `groups_view::Pick` that the tests go through.
#[derive(Clone, Copy, PartialEq)]
enum Pick {
    Open,
    MoveClips(u64),
    MoveInto(i64),
    NewParent,
}

/// `groups_view::Named`.
#[derive(Clone, Copy, PartialEq)]
enum Named {
    New(Option<i64>),
    Rename(i64),
}

/// Stands in for `groups_view::Groups` and for what the app holds while the screen is open.
struct State {
    lang: Lang,
    groups: Vec<Group>,
    pick: Pick,
    then: Named,
    typed: String,
    open: Option<i64>,
    collects: Option<i64>,
    /// The group to start from.
    start: Option<i64>,
    rows: Rc<VecModel<PickRow>>,
    actions: Rc<VecModel<GroupAction>>,
    calls: Vec<String>,
}

/// How `direction::is_rtl` of the window finds out, for the scripts used here.
fn is_rtl(text: &str) -> bool {
    let first = text.chars().find(|c| c.is_alphabetic());
    first.is_some_and(|c| ('\u{590}'..='\u{8ff}').contains(&c))
}

/// Keeps a name in one piece between others that run the other way.
fn isolated(name: &str) -> String {
    format!("\u{2068}{name}\u{2069}")
}

impl State {
    fn new(language: &str) -> State {
        State {
            lang: Lang::new(language, &[]),
            groups: some_groups(),
            pick: Pick::Open,
            then: Named::New(None),
            typed: String::new(),
            open: None,
            collects: Some(7),
            start: None,
            rows: Rc::default(),
            actions: Rc::default(),
            calls: Vec::new(),
        }
    }

    fn text(&self, key: &str, value: &str) -> String {
        let (_, english, german) = TEXTS.iter().find(|(other, ..)| *other == key).unwrap();
        let german_wanted = self.lang.code() == "de";
        let text = if german_wanted { german } else { english };
        text.replace("{}", value)
    }

    fn say(&self, key: &str) -> String {
        self.lang.say(&format!("groups.{key}"), &[])
    }

    fn group(&self, id: i64) -> &Group {
        self.groups.iter().find(|group| group.id == id).unwrap()
    }

    /// The groups around this one, from the top, and the group itself.
    fn line(&self, id: i64) -> Vec<&Group> {
        let mut line = vec![self.group(id)];
        while let Some(parent) = line[0].parent {
            line.insert(0, self.group(parent));
        }
        line
    }

    fn path(&self, id: i64) -> String {
        let names: Vec<_> = self.line(id).iter().map(|g| isolated(&g.name)).collect();
        names.join(" \u{203a} ")
    }

    fn inside(&self, id: i64) -> Vec<&Group> {
        let mut inside: Vec<_> = self.groups.iter().collect();
        inside.retain(|group| self.line(group.id).iter().any(|above| above.id == id));
        inside
    }

    fn clips(&self, id: i64) -> u64 {
        self.inside(id).iter().map(|group| group.clips).sum()
    }

    fn special(&self, id: &str, label: String) -> PickRow {
        PickRow {
            id: id.into(),
            spoken: label.as_str().into(),
            label: label.into(),
            ..Default::default()
        }
    }

    fn group_row(&self, id: i64) -> PickRow {
        let line = self.line(id);
        let (group, depth) = (self.group(id), line.len() - 1);
        let (clips, inside) = (self.clips(id), self.inside(id).len() as u64 - 1);
        let searching = !self.typed.trim().is_empty();
        let word = self.typed.trim().to_lowercase();
        let hit = group.name.to_lowercase().find(&word).filter(|_| searching);
        let hits: Vec<_> = hit
            .map(|at| Hit {
                upto: group.name[..at + word.len()].into(),
                text: group.name[at..at + word.len()].into(),
            })
            .into_iter()
            .collect();
        let note = match (self.open == Some(id), self.collects == Some(id)) {
            (true, true) => self.say("open-and-new-clips"),
            (true, _) => self.say("open"),
            (_, true) => self.say("new-clips"),
            _ => String::new(),
        };
        let counted = self.lang.count("clips", clips, &[]);
        let mut spoken = format!("{}, {counted}", group.name);
        if !note.is_empty() {
            spoken = format!("{spoken}, {note}");
        }
        let mut text = counted;
        if inside > 0 {
            text = format!("{text}, {}", self.lang.count("groups.inside", inside, &[]));
        }
        if self.collects == Some(id) {
            text = format!("{text}\n{}", self.say("collects"));
        }
        PickRow {
            id: id.to_string().into(),
            number: clips.to_string().into(),
            depth: if searching { 0 } else { depth as i32 },
            label: group.name.as_str().into(),
            rtl: is_rtl(&group.name),
            hits: ModelRc::new(VecModel::from(hits)),
            beside: match group.parent.filter(|_| searching) {
                Some(parent) => self.path(parent).into(),
                None => SharedString::new(),
            },
            note: note.into(),
            spoken: spoken.into(),
            text: text.into(),
            aside: if depth > 0 {
                self.path(id).into()
            } else {
                SharedString::new()
            },
            ..Default::default()
        }
    }

    /// `Groups::choices`, with the line for a new group moved to the top, and the row to mark if
    /// there is no reason for another.
    fn choices(&self) -> (Vec<PickRow>, usize) {
        let word = self.typed.trim().to_lowercase();
        let mut found: Vec<&Group> = self.groups.iter().collect();
        if let Pick::MoveInto(moved) = self.pick {
            let inside = self.inside(moved);
            found.retain(|group| inside.iter().all(|other| other.id != group.id));
        }
        found.retain(|group| self.path(group.id).to_lowercase().contains(&word));
        if !word.is_empty() {
            found.sort_by_key(|group| !group.name.to_lowercase().contains(&word));
        }
        let mut rows = Vec::new();
        let makes = matches!(self.pick, Pick::Open | Pick::MoveClips(_));
        let new = |group: &Group| group.name.to_lowercase() != word;
        if word.is_empty() {
            match self.pick {
                Pick::Open if self.open.is_some() => {
                    rows.push(self.special("nowhere", self.text("all-clips", "")));
                }
                Pick::NewParent | Pick::MoveInto(_) => {
                    rows.push(self.special("nowhere", self.text("top", "")));
                }
                _ => {}
            }
        } else if makes && self.groups.iter().all(new) {
            let mut row = self.special("new", self.text("new", &isolated(self.typed.trim())));
            row.text = self.lang.text(help::entry("new-group").unwrap()).into();
            rows.push(row);
        }
        let first = rows.len();
        rows.extend(found.iter().map(|group| self.group_row(group.id)));
        if first > 0 && rows.len() > first {
            rows[first].line_above = true;
        }
        let start = self.start.or(self.open).map(|id| id.to_string());
        let started = rows
            .iter()
            .position(|row| start.as_deref() == Some(&*row.id));
        let best = if word.is_empty() {
            started.unwrap_or(0)
        } else {
            first.min(rows.len().saturating_sub(1))
        };
        (rows, best)
    }

    fn title(&self) -> String {
        match self.pick {
            Pick::Open => self.text("title-open", ""),
            Pick::MoveClips(count) => self.text("title-move-clips", &count.to_string()),
            Pick::MoveInto(id) => self.text("title-move-into", &self.path(id)),
            Pick::NewParent => self.text("title-new-parent", ""),
        }
    }

    /// What can be done with a row: what Enter does, and on the screen of all groups the rest.
    fn actions(&self, id: &str) -> Vec<GroupAction> {
        let action = |of: &str, label: Option<String>, key: &str| {
            let entry = help::entry(of).unwrap();
            GroupAction {
                id: of.into(),
                help: Help {
                    label: label.unwrap_or(self.lang.label(entry).into()).into(),
                    description: self.lang.text(entry).into(),
                    cost: "".into(),
                },
                key: key.into(),
            }
        };
        if id.is_empty() {
            return Vec::new();
        }
        let enter = match self.pick {
            Pick::Open => ("open-group", self.say("do.open")),
            Pick::MoveClips(count) => {
                let label = self.lang.count("groups.do.clips", count, &[]);
                ("move-to-group", label)
            }
            Pick::MoveInto(_) => ("move-group", self.say("do.into")),
            Pick::NewParent => ("new-group", self.say("do.inside")),
        };
        let mut actions = vec![action(enter.0, Some(enter.1), "Enter")];
        if self.pick == Pick::Open && id.parse::<i64>().is_ok() {
            actions.push(action("new-group", None, ""));
            actions.push(action("rename-group", None, "F2"));
            actions.push(action("move-group", None, ""));
            actions.push(action("delete-group", None, "Delete"));
        }
        actions
    }

    /// Only the keys that do something for the marked row.
    fn footer(&self, step: GroupStep, id: &str) -> Vec<KeyHint> {
        let mut hints = Vec::new();
        match step {
            GroupStep::Pick if !id.is_empty() => {
                let enter = match self.pick {
                    Pick::Open => "key.open",
                    Pick::NewParent => "key.choose",
                    _ => "key.move",
                };
                hints.push(("Enter", enter));
                if self.actions(id).len() > 1 {
                    hints.extend([("F2", "key.rename"), ("Delete", "key.delete")]);
                }
            }
            GroupStep::Name => {
                let renames = matches!(self.then, Named::Rename(_));
                hints.push(("Enter", if renames { "key.rename" } else { "key.make" }));
            }
            _ => {}
        }
        let hints = hints.into_iter().chain([("Esc", "key.back")]);
        hints
            .map(|(key, does)| KeyHint {
                key: key.into(),
                action: self.say(does).into(),
            })
            .collect()
    }
}

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows))
}

/// Belongs after every change of the groups, of the pick and of what is typed. `state` is not
/// borrowed any more when the screen says where the mark went.
fn settle(frame: &Frame, state: &RefCell<State>, typing: bool, opening: bool) {
    let screen = frame.global::<Groups>();
    let (rows, best) = state.borrow().choices();
    let kept = screen.get_marked_id();
    let row = rows.iter().position(|row| row.id == kept);
    let row = row.filter(|_| !opening).map_or(-1, |row| row as i32);
    let deepest = rows.iter().map(|row| row.depth).max().unwrap_or(0);
    let nothing = if state.borrow().groups.is_empty() {
        "empty"
    } else {
        "nothing"
    };
    screen.set_deepest(deepest);
    screen.set_title(state.borrow().title().into());
    screen.set_nothing(state.borrow().say(nothing).into());
    frame.set_count(rows.len().to_string().into());
    let list = state.borrow().rows.clone();
    list.set_vec(rows);
    screen.invoke_settle(row, best as i32, typing);
}

/// Another list of groups to pick from. The search starts anew.
fn show(frame: &Frame, state: &RefCell<State>, pick: Pick, start: Option<i64>) {
    let mut changed = state.borrow_mut();
    changed.pick = pick;
    changed.start = start;
    changed.typed.clear();
    drop(changed);
    frame.set_query("".into());
    go_to(frame, state, GroupStep::Pick);
    settle(frame, state, false, true);
}

fn go_to(frame: &Frame, state: &RefCell<State>, step: GroupStep) {
    let screen = frame.global::<Groups>();
    let hints = state.borrow().footer(step, &screen.get_marked_id());
    frame.set_keys(model(hints));
    screen.set_step(step);
}

fn ask_for_name(frame: &Frame, state: &RefCell<State>, then: Named) {
    state.borrow_mut().then = then;
    let screen = frame.global::<Groups>();
    let (title, old) = match then {
        Named::New(_) => (state.borrow().text("title-name", ""), String::new()),
        Named::Rename(id) => {
            let state = state.borrow();
            let old = state.group(id).name.clone();
            (state.text("title-new-name", &state.path(id)), old)
        }
    };
    let done = if old.is_empty() { "make" } else { "rename" };
    screen.set_done(Help {
        label: state.borrow().say(done).into(),
        ..Default::default()
    });
    screen.set_title(title.into());
    screen.set_old_name(old.into());
    go_to(frame, state, GroupStep::Name);
}

fn ask_to_delete(frame: &Frame, state: &RefCell<State>, id: i64) {
    let screen = frame.global::<Groups>();
    let now = state.borrow();
    let inside = now.inside(id).len() - 1;
    let mut question = vec![now.text("delete-ask", &now.path(id))];
    if inside > 0 {
        question.push(now.text("delete-inside", &inside.to_string()));
    }
    question.push(now.text("delete-clips", &now.clips(id).to_string()));
    let question: Vec<SharedString> = question.into_iter().map(SharedString::from).collect();
    screen.set_question(model(question));
    let answer = |label: &str, text: &str| Help {
        label: now.say(label).into(),
        description: now.text(text, "").into(),
        cost: "".into(),
    };
    screen.set_no(answer("no", "delete-no"));
    screen.set_yes(answer("yes", "delete-yes"));
    let title = now.lang.label(help::entry("delete-group").unwrap());
    screen.set_title(title.into());
    drop(now);
    go_to(frame, state, GroupStep::Ask);
}

/// `Groups::picked`, as far as the tests go.
fn picked(frame: &Frame, state: &RefCell<State>, id: &str) {
    let pick = state.borrow().pick;
    let group = id.parse::<i64>().ok();
    let call = match pick {
        Pick::NewParent => return ask_for_name(frame, state, Named::New(group)),
        Pick::Open => "open",
        Pick::MoveClips(_) => "clips into",
        Pick::MoveInto(_) => "group into",
    };
    let typed = state.borrow().typed.clone();
    let id = if id == "new" {
        format!("new {typed}")
    } else {
        id.into()
    };
    state.borrow_mut().calls.push(format!("{call} {id}"));
}

fn connect(frame: &Frame, state: &Rc<RefCell<State>>) {
    let screen = frame.global::<Groups>();
    let hold = || (frame.as_weak(), state.clone());

    let (weak, now) = hold();
    frame.on_search(move |query| {
        now.borrow_mut().typed = query.into();
        settle(&weak.unwrap(), &now, true, false);
    });
    let back = |frame: &Frame, state: &RefCell<State>| {
        if frame.global::<Groups>().get_step() == GroupStep::Pick {
            state.borrow_mut().calls.push("closed".into());
        } else {
            go_to(frame, state, GroupStep::Pick);
            settle(frame, state, false, false);
        }
    };
    let (weak, now) = hold();
    frame.on_escaped(move || back(&weak.unwrap(), &now));
    let (weak, now) = hold();
    screen.on_left(move || back(&weak.unwrap(), &now));
    let (weak, now) = hold();
    screen.on_moved(move |id: SharedString| {
        let hints = now.borrow().footer(GroupStep::Pick, &id);
        weak.unwrap().set_keys(model(hints));
        let wanted = now.borrow().actions(&id);
        let actions = now.borrow().actions.clone();
        // Only what is another one, or a line in focus would lose it.
        if actions.iter().ne(wanted.iter().cloned()) {
            actions.set_vec(wanted);
        }
    });
    let (weak, now) = hold();
    screen.on_chosen(move |id: SharedString| picked(&weak.unwrap(), &now, &id));
    let (weak, now) = hold();
    screen.on_act(move |action: SharedString, id: SharedString| {
        let frame = weak.unwrap();
        let offered = now.borrow().actions(&id);
        let Some(at) = offered.iter().position(|offer| offer.id == action) else {
            return;
        };
        if at == 0 {
            return picked(&frame, &now, &id);
        }
        let group = id.parse().unwrap();
        match &*action {
            "new-group" => show(&frame, &now, Pick::NewParent, Some(group)),
            "rename-group" => ask_for_name(&frame, &now, Named::Rename(group)),
            "move-group" => show(&frame, &now, Pick::MoveInto(group), None),
            _ => ask_to_delete(&frame, &now, group),
        }
    });
    let (weak, now) = hold();
    screen.on_named(move |name| {
        let frame = weak.unwrap();
        let name = name.trim().to_string();
        let mut changed = now.borrow_mut();
        if changed.groups.iter().any(|group| group.name == name) {
            let refusal = changed.text("name-taken", &isolated(&name));
            frame.global::<Groups>().set_refusal(refusal.into());
            return false;
        }
        match changed.then {
            Named::New(parent) => {
                let at = changed.groups.iter().position(|g| Some(g.id) == parent);
                let made = group(99, parent.unwrap_or(0), &name, 0);
                changed.groups.insert(at.map_or(0, |at| at + 1), made);
                changed.calls.push(format!("made {name} in {parent:?}"));
                drop(changed);
                show(&frame, &now, Pick::Open, Some(99));
            }
            Named::Rename(id) => {
                let at = changed.groups.iter().position(|g| g.id == id).unwrap();
                changed.groups[at].name = name.clone();
                changed.calls.push(format!("renamed {id} to {name}"));
                drop(changed);
                go_to(&frame, &now, GroupStep::Pick);
                settle(&frame, &now, false, false);
            }
        }
        true
    });
    let (weak, now) = hold();
    screen.on_name_kept(move || {
        let frame = weak.unwrap();
        now.borrow_mut().calls.push("kept".into());
        go_to(&frame, &now, GroupStep::Pick);
        settle(&frame, &now, false, false);
    });
    let (weak, now) = hold();
    screen.on_answered(move |with_clips| {
        let frame = weak.unwrap();
        let id = frame.global::<Groups>().get_marked_id();
        let mut changed = now.borrow_mut();
        changed
            .calls
            .push(format!("deleted {id}, clips {with_clips}"));
        let gone: Vec<i64> = changed
            .inside(id.parse().unwrap())
            .iter()
            .map(|group| group.id)
            .collect();
        changed.groups.retain(|group| !gone.contains(&group.id));
        drop(changed);
        go_to(&frame, &now, GroupStep::Pick);
        settle(&frame, &now, false, false);
    });
}

struct Fixture {
    frame: Frame,
    state: Rc<RefCell<State>>,
}

impl Fixture {
    fn new() -> Self {
        Self::with(|_| ())
    }

    fn with(set: impl Fn(&mut State)) -> Self {
        i_slint_backend_testing::init_no_event_loop();
        Self::on_this_platform("en", set)
    }

    fn on_this_platform(language: &str, set: impl Fn(&mut State)) -> Self {
        let frame = Frame::new().unwrap();
        let mut state = State::new(language);
        set(&mut state);
        let state = Rc::new(RefCell::new(state));
        connect(&frame, &state);
        let screen = frame.global::<Groups>();
        {
            let now = state.borrow();
            screen.set_rows(now.rows.clone().into());
            screen.set_actions(now.actions.clone().into());
            screen.set_name(now.say("name").into());
            screen.set_hint(now.say("hint").into());
            screen.set_field(Help {
                label: now.say("field").into(),
                description: now.lang.say("groups.field-text", &[("max", "100")]).into(),
                cost: "".into(),
            });
            screen.set_back(Help {
                label: now.say("back").into(),
                description: now.say("back-text").into(),
                cost: "".into(),
            });
            frame.set_hint(now.say("find").into());
        }
        let (pick, start) = (state.borrow().pick, state.borrow().start);
        show(&frame, &state, pick, start);
        frame.set_open(true);
        frame.show().unwrap();
        let fixture = Self { frame, state };
        fixture.send(WindowEvent::WindowActiveChanged(true));
        fixture
    }

    fn screen(&self) -> Groups<'_> {
        self.frame.global::<Groups>()
    }

    fn now(&self) -> Ref<'_, State> {
        self.state.borrow()
    }

    fn send(&self, event: WindowEvent) {
        self.frame.window().dispatch_event(event);
        wait(1);
    }

    fn press(&self, key: impl Into<SharedString>) {
        let text = key.into();
        self.send(WindowEvent::KeyPressed { text: text.clone() });
        self.send(WindowEvent::KeyReleased { text });
    }

    fn type_text(&self, text: &str) {
        for letter in text.chars() {
            self.press(letter);
        }
    }

    /// Writes over all of what stands in the field.
    fn write(&self, text: &str) {
        let held: SharedString = Key::Control.into();
        self.send(WindowEvent::KeyPressed { text: held.clone() });
        self.press("a");
        self.send(WindowEvent::KeyReleased { text: held });
        self.type_text(text);
    }

    fn resize(&self, width: f32, height: f32) {
        self.send(WindowEvent::Resized {
            size: LogicalSize::new(width, height),
        });
    }

    fn click(&self, element: &ElementHandle) {
        let at = area_of(element);
        let position = LogicalPosition::new(at.x + 40.0, at.y + at.height / 2.0);
        let button = PointerEventButton::Left;
        self.send(WindowEvent::PointerMoved { position });
        self.send(WindowEvent::PointerPressed { position, button });
        self.send(WindowEvent::PointerReleased { position, button });
        // A press acts in a later turn.
        wait(10);
    }

    fn marked(&self) -> String {
        self.screen().get_marked_id().into()
    }

    /// The marks go to that group by hand.
    fn go_to(&self, id: i64) {
        let rows = self.now().rows.clone();
        let row = rows.iter().position(|row| row.id == id.to_string());
        self.screen().invoke_go_to(row.unwrap() as i32);
        wait(1);
    }

    fn rows(&self) -> Vec<PickRow> {
        self.now().rows.iter().collect()
    }

    fn row(&self, id: i64) -> PickRow {
        let mut rows = self.rows();
        rows.retain(|row| row.id == id.to_string());
        rows.remove(0)
    }

    fn part(&self, role: AccessibleRole, label: &str) -> ElementHandle {
        let mut found = ElementQuery::from_root(&self.frame)
            .match_accessible_role(role)
            .find_all();
        found.retain(|part| part.accessible_label().is_some_and(|name| name == label));
        assert_eq!(found.len(), 1, "{role:?} {label}");
        found.remove(0)
    }

    fn button(&self, label: &str) -> ElementHandle {
        self.part(AccessibleRole::Button, label)
    }

    fn built(&self) -> Vec<ElementHandle> {
        ElementQuery::from_root(&self.frame)
            .match_accessible_role(AccessibleRole::ListItem)
            .find_all()
    }

    fn selected(&self) -> ElementHandle {
        let mut rows = self.built();
        rows.retain(|row| row.accessible_item_selected() == Some(true));
        assert_eq!(rows.len(), 1);
        rows.remove(0)
    }

    fn by_id(&self, id: &str) -> Vec<ElementHandle> {
        ElementHandle::find_by_element_id(&self.frame, id).collect()
    }

    /// The control that got the focus last.
    fn described(&self) -> String {
        let subject = self.frame.global::<Describe>().get_subject();
        subject.help.label.into()
    }

    /// The groups are others from now on, without anybody doing it here.
    fn change(&self, change: impl Fn(&mut Vec<Group>)) {
        change(&mut self.state.borrow_mut().groups);
        settle(&self.frame, &self.state, false, false);
        wait(1);
    }

    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut self.state.borrow_mut().calls)
    }
}

fn wait(millis: u64) {
    mock_elapsed_time(Duration::from_millis(millis));
}

#[derive(Clone, Copy, Debug)]
struct Area {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

fn area_of(element: &ElementHandle) -> Area {
    let (at, size) = (element.absolute_position(), element.size());
    Area {
        x: at.x,
        y: at.y,
        width: size.width,
        height: size.height,
    }
}

#[test]
fn groups_stand_as_a_tree_with_their_clips() {
    let fixture = Fixture::new();
    fixture.resize(720.0, 600.0);
    let labels: Vec<_> = fixture.by_id("Entry::label").iter().map(area_of).collect();
    let rows = fixture.rows();
    assert_eq!(labels.len(), rows.len());
    for (label, row) in labels.iter().zip(&rows) {
        // A top group starts where a clip does.
        assert_eq!(label.x, 56.0 + row.depth as f32 * 14.0, "{}", row.label);
    }
    assert_eq!(rows.iter().map(|row| row.depth).max(), Some(5));
    // The number is of the group and of all inside it, in the place of the age of a clip.
    assert_eq!(fixture.row(1).number, "1243");
    let number = ElementHandle::find_by_accessible_label(&fixture.frame, "1243").next();
    let number = area_of(&number.unwrap());
    assert_eq!(number.x + number.width, 46.0);
}

#[test]
fn every_group_is_opened_by_key() {
    let fixture = Fixture::new();
    for row in fixture.rows() {
        assert_eq!(row.id, *fixture.marked());
        fixture.press(Key::Return);
        assert_eq!(fixture.calls(), [format!("open {}", row.id)]);
        fixture.press(Key::DownArrow);
    }
    fixture.press(Key::Home);
    assert_eq!(fixture.marked(), "13");
    fixture.press(Key::Escape);
    assert_eq!(fixture.calls(), ["closed"]);
}

#[test]
fn clips_move_with_a_part_of_the_name_and_enter() {
    let fixture = Fixture::with(|state| state.pick = Pick::MoveClips(3));
    assert_eq!(fixture.screen().get_title(), "Move 3 clips to a group");
    fixture.type_text("cli");

    // The first line makes a new group, and Enter still goes to the one that is there.
    let rows = fixture.rows();
    assert_eq!(rows[0].id, "new");
    assert!(rows[0].label.starts_with("New group “"));
    assert!(rows[1].line_above);
    assert_eq!(rows[1].label, "Clients");
    assert_eq!(fixture.marked(), "2");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["clips into 2"]);

    // One key up from there is the new one. It stays marked while its name gets longer.
    fixture.press(Key::UpArrow);
    fixture.type_text("e");
    assert_eq!(fixture.rows().len(), 6);
    assert_eq!(fixture.marked(), "new");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["clips into new clie"]);
}

#[test]
fn a_name_that_no_group_has_makes_one_at_once() {
    let fixture = Fixture::with(|state| state.pick = Pick::MoveClips(1));
    fixture.type_text("Garden");
    assert_eq!(fixture.rows().len(), 1);
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["clips into new Garden"]);
}

#[test]
fn a_search_shows_where_each_group_is() {
    let fixture = Fixture::new();
    fixture.type_text("signed");
    let row = fixture.row(5);
    assert_eq!(row.depth, 0);
    let around = ["Work", "Clients", "Hofmann & Söhne", "Lease 2027"].map(isolated);
    assert_eq!(row.beside, around.join(" \u{203a} "));
    // The group inside it is found by its path, and stands after it.
    assert_eq!(fixture.rows()[1].id, "6");
    assert_eq!(fixture.by_id("Entry::mark").len(), 1);
}

#[test]
fn groups_are_changed_with_the_mouse() {
    let fixture = Fixture::new();
    fixture.resize(720.0, 600.0);
    let rows = fixture.built();
    let at = fixture.rows().iter().position(|row| row.id == "9").unwrap();
    fixture.click(&rows[at]);
    assert_eq!(fixture.marked(), "9");

    fixture.click(&fixture.button("Rename group, F2"));
    assert_eq!(fixture.screen().get_step(), GroupStep::Name);
    fixture.write("Cooking");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["renamed 9 to Cooking"]);
    assert_eq!(fixture.marked(), "9");

    fixture.click(&fixture.button("Move group"));
    assert_eq!(
        fixture.screen().get_title(),
        format!("Move “{}” into", isolated("Cooking"))
    );
    // A group has no place in itself.
    assert!(
        fixture
            .rows()
            .iter()
            .all(|row| row.id != "9" && row.id != "10")
    );
    fixture.click(&fixture.built()[2]);
    fixture.click(&fixture.button("Move it here, Enter"));
    assert_eq!(fixture.calls(), ["group into 8"]);

    fixture.press(Key::Home);
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["group into nowhere"]);
}

#[test]
fn a_name_is_written_and_given_up_with_the_mouse() {
    let fixture = Fixture::new();
    fixture.go_to(12);
    fixture.click(&fixture.button("Rename group, F2"));
    fixture.write("Lisbon in May");
    fixture.click(&fixture.button("Back"));
    assert_eq!(fixture.screen().get_step(), GroupStep::Pick);
    assert!(fixture.calls().is_empty());
    assert_eq!(fixture.row(12).label, "Trip to Lisbon");

    fixture.click(&fixture.button("Rename group, F2"));
    fixture.write("Recipes");
    fixture.click(&fixture.button("Rename"));
    assert_eq!(fixture.screen().get_step(), GroupStep::Name);
    fixture.part(AccessibleRole::Text, &fixture.screen().get_refusal());
    fixture.click(&fixture.part(AccessibleRole::TextInput, "Name"));
    fixture.write("Lisbon in May");
    fixture.click(&fixture.button("Rename"));
    assert_eq!(fixture.calls(), ["renamed 12 to Lisbon in May"]);

    // Nothing was written, so there is nothing to rename.
    fixture.click(&fixture.button("Rename group, F2"));
    fixture.click(&fixture.button("Rename"));
    assert_eq!(fixture.calls(), ["kept"]);

    fixture.click(&fixture.button("Delete group, Delete"));
    fixture.click(&fixture.button("Back"));
    assert_eq!(fixture.screen().get_step(), GroupStep::Pick);
    assert!(fixture.calls().is_empty());
    assert!(fixture.frame.get_searching());
}

#[test]
fn a_new_group_goes_where_the_person_says() {
    let fixture = Fixture::new();
    fixture.go_to(9);
    fixture.click(&fixture.button("New group"));
    // Starts on the group that was marked, so that a second Enter is enough.
    assert_eq!(fixture.marked(), "9");
    assert_eq!(fixture.rows()[0].label, "Top level");
    fixture.press(Key::Return);
    assert_eq!(fixture.screen().get_step(), GroupStep::Name);
    assert_eq!(fixture.screen().get_title(), "Name of the new group");

    // Without a name nothing happens.
    fixture.press(Key::Return);
    assert!(fixture.calls().is_empty());
    assert_eq!(fixture.screen().get_step(), GroupStep::Name);
    fixture.type_text("Baking");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["made Baking in Some(9)"]);
    assert_eq!(fixture.marked(), "99");
    assert!(fixture.frame.get_searching());
}

#[test]
fn the_actions_are_reached_by_key() {
    let fixture = Fixture::new();
    fixture.go_to(12);
    let mut reached = Vec::new();
    for _ in 0..5 {
        fixture.press(Key::Tab);
        reached.push(fixture.described());
    }
    assert_eq!(
        reached,
        [
            "Open",
            "New group",
            "Rename group",
            "Move group",
            "Delete group"
        ]
    );
    // Deleting is the last one, and only asks.
    fixture.press(Key::Return);
    assert_eq!(fixture.screen().get_step(), GroupStep::Ask);
    assert!(fixture.calls().is_empty());
}

#[test]
fn a_name_is_changed_and_can_be_refused() {
    let fixture = Fixture::new();
    fixture.go_to(12);
    fixture.press(Key::F2);
    let field = || fixture.part(AccessibleRole::TextInput, "Name");
    assert_eq!(field().accessible_value().unwrap(), "Trip to Lisbon");
    assert!(!fixture.frame.get_searching());

    // Enter on the old name is no change.
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["kept"]);
    assert!(fixture.frame.get_searching());

    fixture.press(Key::F2);
    fixture.write("Recipes");
    fixture.press(Key::Return);
    let refusal = fixture.screen().get_refusal();
    assert!(refusal.starts_with("There is already a group called"));
    fixture.part(AccessibleRole::Text, &refusal);
    assert_eq!(field().accessible_value().unwrap(), "Recipes");

    // Esc first puts the old name back and then leaves the step.
    fixture.press(Key::Escape);
    assert_eq!(field().accessible_value().unwrap(), "Trip to Lisbon");
    fixture.press(Key::Escape);
    assert_eq!(fixture.screen().get_step(), GroupStep::Pick);
    assert!(fixture.calls().is_empty());

    fixture.press(Key::F2);
    fixture.write("Lisbon in May");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["renamed 12 to Lisbon in May"]);
    assert_eq!(fixture.marked(), "12");
    // The keys are for the list again.
    fixture.type_text("work");
    assert_eq!(fixture.frame.get_query(), "work");
}

#[test]
fn deleting_asks_about_the_clips_and_starts_on_no() {
    let fixture = Fixture::new();
    fixture.go_to(2);
    fixture.press(Key::Delete);
    let question: Vec<String> = fixture
        .screen()
        .get_question()
        .iter()
        .map(String::from)
        .collect();
    let path = format!("{} \u{203a} {}", isolated("Work"), isolated("Clients"));
    assert_eq!(
        question,
        [
            format!("Delete the group “{path}”? Press Esc to keep it."),
            "The 4 groups inside it are deleted too.".into(),
            "Should its 36 clips be deleted too?".into(),
        ]
    );
    for sentence in &question {
        fixture.part(AccessibleRole::Text, sentence);
    }
    let no = fixture.button("No");
    assert_eq!(
        no.accessible_description().unwrap(),
        "“No” keeps the clips and marks them Keep. This cannot be undone."
    );
    assert_eq!(fixture.described(), "No");
    // What it says stands beside it, so no box repeats it.
    assert!(fixture.by_id("Descriptions::box").is_empty());

    // Nothing else can be marked under the question.
    fixture.click(&fixture.built()[0]);
    assert_eq!(fixture.marked(), "2");
    fixture.press(Key::Escape);
    assert!(fixture.calls().is_empty());
    assert!(fixture.frame.get_searching());

    fixture.press(Key::Delete);
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["deleted 2, clips false"]);
    assert!(fixture.frame.get_searching());

    fixture.go_to(8);
    fixture.press(Key::Delete);
    fixture.press(Key::Tab);
    assert_eq!(fixture.described(), "Yes");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["deleted 8, clips true"]);
}

#[test]
fn a_held_key_acts_once() {
    let fixture = Fixture::new();
    let hold = |key: Key| {
        let text: SharedString = key.into();
        fixture.send(WindowEvent::KeyPressed { text: text.clone() });
        for _ in 0..3 {
            fixture.send(WindowEvent::KeyPressRepeated { text: text.clone() });
        }
        fixture.send(WindowEvent::KeyReleased { text });
    };
    fixture.go_to(2);
    hold(Key::Return);
    assert_eq!(fixture.calls(), ["open 2"]);
    // It opens the question, and does not answer it as well.
    for _ in 0..5 {
        fixture.press(Key::Tab);
    }
    hold(Key::Return);
    assert_eq!(fixture.screen().get_step(), GroupStep::Ask);
    assert!(fixture.calls().is_empty());
}

#[test]
fn an_action_is_for_the_group_and_not_for_its_row() {
    let fixture = Fixture::new();
    fixture.go_to(8);
    // Another computer sent a group that stands above it.
    fixture.change(|groups| groups.insert(0, group(50, 0, "Aquarium", 2)));
    assert_eq!(fixture.marked(), "8");
    assert_eq!(
        fixture.selected().accessible_label().unwrap(),
        "Replies, 31 clips"
    );
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["open 8"]);

    // The same while a line on the right has the focus, which keeps it.
    fixture.press(Key::Tab);
    fixture.press(Key::Tab);
    fixture.press(Key::Tab);
    fixture.change(|groups| groups.insert(0, group(51, 0, "Allotment", 1)));
    assert_eq!(fixture.described(), "Rename group");
    fixture.press(Key::Return);
    assert_eq!(fixture.screen().get_old_name(), "Replies");

    // And while the name is being written.
    fixture.write("Answers");
    fixture.change(|groups| groups.retain(|group| group.id != 50));
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["renamed 8 to Answers"]);

    // The group itself is gone, so the first one is marked and nothing is done to it.
    fixture.change(|groups| groups.retain(|group| group.id != 8));
    assert_eq!(fixture.marked(), "51");
    assert!(fixture.calls().is_empty());
}

#[test]
fn the_group_for_new_clips_is_marked_in_words() {
    let fixture = Fixture::with(|state| state.open = Some(2));
    fixture.resize(720.0, 600.0);
    assert_eq!(fixture.marked(), "2");
    let notes: Vec<_> = fixture
        .by_id("Entry::note")
        .iter()
        .filter_map(|note| note.accessible_label())
        .collect();
    assert_eq!(notes, ["open", "new clips"]);
    assert_eq!(fixture.row(7).spoken, "Invoices, 1204 clips, new clips");
    fixture.go_to(7);
    fixture.part(
        AccessibleRole::Text,
        "1204 clips\nNew clips go into this group.",
    );
    // With a group open, the first line leads back to all clips.
    assert_eq!(fixture.rows()[0].label, "All clips");
    fixture.press(Key::Home);
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["open nowhere"]);
    // Such a line can only be opened, and the footer offers nothing else.
    let keys = fixture.frame.get_keys();
    assert_eq!(
        keys.iter().map(|hint| hint.key).collect::<Vec<_>>(),
        ["Enter", "Esc"]
    );
    fixture.press(Key::Delete);
    assert_eq!(fixture.screen().get_step(), GroupStep::Pick);
    assert_eq!(fixture.now().actions.row_count(), 1);
}

#[test]
fn a_screen_reader_is_told_all_of_it() {
    let fixture = Fixture::new();
    let list = fixture.part(AccessibleRole::List, "Groups");
    assert_eq!(list.accessible_item_count(), Some(13));
    fixture.go_to(4);
    let row = fixture.selected();
    assert_eq!(row.accessible_label().unwrap(), "Lease 2027, 22 clips");
    assert_eq!(row.accessible_item_index(), Some(8));
    let about = row.accessible_description().unwrap();
    assert!(about.starts_with("22 clips, 2 groups inside"), "{about}");
    assert!(about.contains("Hofmann"));
    let news = &fixture.by_id("PickList::news")[0];
    assert_eq!(
        news.accessible_live_region(),
        Some(AccessibleLiveness::Polite)
    );
    assert_eq!(
        news.accessible_label().unwrap(),
        "Lease 2027, 22 clips. 22 clips, 2 groups inside"
    );
    let rename = fixture.button("Rename group, F2");
    let text = help::entry("rename-group").unwrap().text;
    assert_eq!(rename.accessible_description().unwrap(), text);
    row.invoke_accessible_default_action();
    assert_eq!(fixture.calls(), ["open 4"]);
}

fn many_groups() -> Vec<Group> {
    (1..=300)
        .map(|id| {
            let parent = if id % 10 == 1 { 0 } else { id - 1 };
            let parent = if id % 10 > 6 {
                id - id % 10 + 1
            } else {
                parent
            };
            group(id, parent.max(0), &format!("Project {id}"), id as u64)
        })
        .collect()
}

#[test]
fn only_the_groups_in_view_are_built() {
    let fixture = Fixture::with(|state| state.groups = many_groups());
    assert_eq!(fixture.rows().len(), 300);
    assert!((8..20).contains(&fixture.built().len()));
    fixture.press(Key::End);
    assert_eq!(fixture.marked(), "300");
    assert!((8..20).contains(&fixture.built().len()));
    let last = area_of(&fixture.selected());
    assert!(last.y > 300.0 && last.y + last.height < 408.0, "{last:?}");
    fixture.type_text("project 129");
    assert_eq!(fixture.marked(), "129");
    let first = area_of(&fixture.selected());
    assert!(first.y < 120.0, "{first:?}");
}

#[test]
fn no_groups_yet_says_how_to_begin() {
    let fixture = Fixture::with(|state| state.groups.clear());
    let nothing = "Groups keep clips together. Type a name to make the first one.";
    let shown = ElementHandle::find_by_accessible_label(&fixture.frame, nothing).count();
    assert_eq!(shown, 2);
    assert_eq!(fixture.frame.get_keys().row_count(), 1);
    fixture.press(Key::Return);
    fixture.press(Key::Delete);
    assert!(fixture.calls().is_empty());
    fixture.type_text("Work");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["open new Work"]);
}

/// Every name of a group of six levels has 200 letters.
fn long_names(state: &mut State) {
    let name = "Correspondence with the landlord about the roof and the heating ".repeat(4);
    for group in &mut state.groups {
        if [1, 2, 3, 4, 5, 6].contains(&group.id) {
            group.name = name[..200].trim().into();
        }
    }
}

#[test]
fn names_of_any_length_leave_room_for_the_rest() {
    let fixture = Fixture::with(long_names);
    for (width, height) in [(720.0, 440.0), (480.0, 260.0)] {
        fixture.resize(width, height);
        fixture.go_to(6);
        let list = (width * 0.4_f32).round();
        for label in fixture.by_id("Entry::label") {
            let label = area_of(&label);
            assert!(label.x + label.width <= list - 22.0, "{label:?}");
            // Six levels in, there is still something to read.
            assert!(label.width > 40.0, "{label:?}");
        }
        for text in ElementHandle::find_by_element_type_name(&fixture.frame, "Paragraph") {
            let text = area_of(&text);
            assert!(text.x + text.width <= width, "{text:?}");
            assert!(text.height < 80.0, "{text:?}");
        }
    }
    fixture.resize(720.0, 440.0);
    let last = area_of(&fixture.button("Delete group, Delete"));
    assert!(last.y + last.height < 408.0, "{last:?}");
    fixture.press(Key::Delete);
    let yes = area_of(&fixture.button("Yes"));
    assert!(yes.y + yes.height < 408.0, "{yes:?}");
}

#[test]
fn a_small_window_shows_the_answer_in_focus() {
    let fixture = Fixture::with(long_names);
    fixture.resize(480.0, 260.0);
    fixture.go_to(2);
    fixture.press(Key::Delete);
    wait(10);
    let no = area_of(&fixture.button("No"));
    assert!(no.y > 49.0 && no.y + 28.0 <= 260.0 - 33.0, "{no:?}");
    // The next step starts at its top again.
    fixture.press(Key::Escape);
    assert_eq!(fixture.screen().get_text_y(), 0.0);
}

#[test]
fn the_focus_brings_a_control_into_view() {
    let fixture = Fixture::new();
    fixture.resize(480.0, 260.0);
    fixture.go_to(7);
    let end = 260.0 - 33.0;
    for _ in 0..5 {
        fixture.press(Key::Tab);
    }
    assert_eq!(fixture.described(), "Delete group");
    let last = area_of(&fixture.button("Delete group, Delete"));
    assert!(last.y > 49.0 && last.y + last.height <= end, "{last:?}");
    // Beside the scroll mark, not under it.
    assert_eq!(last.x + last.width, 480.0 - 12.0);

    fixture.go_to(2);
    fixture.press(Key::Return);
    for answer in ["No", "Yes", "Back"] {
        assert_eq!(fixture.described(), answer);
        let button = area_of(&fixture.button(answer));
        assert!(button.y > 49.0 && button.y + 28.0 <= end, "{button:?}");
        fixture.press(Key::Tab);
    }
}

struct Screen(Rc<MinimalSoftwareWindow>);

impl Platform for Screen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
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

/// Whether the last thing to see in a stretch of a line is the mark for a text that goes on. All of
/// its ink is near the foot of the letters.
fn ends_with_dots(picture: &[Rgb8Pixel], width: usize, area: Area) -> bool {
    let (left, right) = (area.x as usize, (area.x + area.width) as usize);
    let rows = area.y as usize + 2..(area.y + area.height) as usize - 2;
    let paper = picture[rows.start * width + left];
    let inked: Vec<(usize, usize)> = (left..right)
        .flat_map(|x| rows.clone().map(move |y| (x, y)))
        .filter(|(x, y)| picture[y * width + x] != paper)
        .collect();
    let last = inked.iter().map(|(x, _)| *x).max().unwrap();
    let foot = inked.iter().map(|(_, y)| *y).max().unwrap();
    let mut end = inked.iter().filter(|(x, _)| x + 8 > last);
    end.all(|(_, y)| y + 7 > foot)
}

#[test]
fn a_name_that_is_too_long_ends_with_a_mark() {
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Screen(screen.clone()))).unwrap();
    let fixture = Fixture::on_this_platform("en", long_names);
    screen.set_size(PhysicalSize::new(720, 440));
    let theme = fixture.frame.global::<Theme>();
    theme.set_wanted(ColorScheme::Light);
    wait(1);
    let picture = draw(&screen);
    let labels = fixture.by_id("Entry::label");
    for (label, row) in labels.iter().zip(fixture.rows()).skip(1) {
        let cut = row.label.len() > 100;
        let area = area_of(label);
        if area.y + area.height < 390.0 {
            assert_eq!(ends_with_dots(&picture, 720, area), cut, "{}", row.label);
        }
    }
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

/// PICTURES=<folder> cargo test -p hoardling --test groups_screen -- --ignored
#[test]
#[ignore = "draws pictures for a person to look at"]
fn pictures() {
    let folder = std::path::PathBuf::from(std::env::var_os("PICTURES").expect("PICTURES is set"));
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Screen(screen.clone()))).unwrap();

    let nothing = |_: &mut State| ();
    let moving = |state: &mut State| state.pick = Pick::MoveClips(3);
    let german = |state: &mut State| {
        let names = [
            (1, "Arbeit"),
            (2, "Kundinnen und Kunden"),
            (4, "Mietvertrag 2027"),
            (5, "Unterschrieben"),
            (6, "Anhänge"),
            (7, "Rechnungen"),
            (8, "Antworten"),
            (9, "Rezepte"),
            (10, "Unter der Woche"),
            (12, "Reise nach Lissabon"),
            (13, "Adressen"),
        ];
        for (id, name) in names {
            let group = state.groups.iter_mut().find(|group| group.id == id);
            group.unwrap().name = name.into();
        }
    };
    let hebrew = |state: &mut State| {
        for (id, name) in [(1, "עבודה"), (2, "לקוחות"), (4, "חוזה 2027")] {
            let group = state.groups.iter_mut().find(|group| group.id == id);
            group.unwrap().name = name.into();
        }
    };
    let many = |state: &mut State| {
        let clients = [
            "Hofmann & Söhne",
            "Brightwater",
            "Atelier Nord",
            "Kestrel",
            "Ostwind",
        ];
        state.groups = (0..300)
            .map(|at: i64| match at % 5 {
                0 => {
                    let name = format!("{} {}", clients[(at / 5 % 5) as usize], 2027 - at / 25);
                    group(at + 1, 0, &name, 4)
                }
                1 => group(at + 1, at, "Offers", 12 + at as u64 % 7),
                2 => group(at + 1, at - 1, "Invoices", 30 + at as u64 % 11),
                3 => group(at + 1, at, "Reminders", 2),
                _ => group(at + 1, at - 3, "Plans", at as u64 % 23),
            })
            .collect();
        state.collects = Some(153);
    };
    type Before<'a> = &'a dyn Fn(&mut State);
    type Set<'a> = &'a dyn Fn(&Fixture);
    type Picture<'a> = (&'a str, &'a str, (u32, u32), Before<'a>, Set<'a>);
    let states: [Picture; 18] = [
        ("tree", "en", (720, 440), &nothing, &|fixture| {
            fixture.go_to(2)
        }),
        ("deep", "en", (720, 440), &nothing, &|fixture| {
            fixture.go_to(6)
        }),
        ("active", "en", (720, 440), &nothing, &|fixture| {
            fixture.go_to(7)
        }),
        ("move-clips", "en", (720, 440), &moving, &|fixture| {
            fixture.type_text("in")
        }),
        ("move-clips-new", "en", (720, 440), &moving, &|fixture| {
            fixture.type_text("Garden")
        }),
        ("move-into", "en", (720, 440), &nothing, &|fixture| {
            fixture.go_to(3);
            fixture.click(&fixture.button("Move group"));
            fixture.go_to(8);
        }),
        ("rename", "en", (720, 440), &nothing, &|fixture| {
            fixture.go_to(12);
            fixture.press(Key::F2);
        }),
        ("rename-refused", "en", (720, 440), &nothing, &|fixture| {
            fixture.go_to(12);
            fixture.press(Key::F2);
            fixture.write("Recipes");
            fixture.press(Key::Return);
        }),
        ("delete", "en", (720, 440), &nothing, &|fixture| {
            fixture.go_to(2);
            fixture.press(Key::Delete);
        }),
        ("focus", "en", (720, 440), &nothing, &|fixture| {
            fixture.go_to(12);
            for _ in 0..4 {
                fixture.press(Key::Tab);
            }
        }),
        ("many", "en", (720, 440), &many, &|fixture| {
            fixture.go_to(153)
        }),
        (
            "empty",
            "en",
            (720, 440),
            &|state| state.groups.clear(),
            &|_| (),
        ),
        ("long", "en", (720, 440), &long_names, &|fixture| {
            fixture.go_to(4)
        }),
        ("right-to-left", "en", (720, 440), &hebrew, &|fixture| {
            fixture.go_to(4)
        }),
        ("german", "de", (720, 440), &german, &|fixture| {
            fixture.go_to(7)
        }),
        ("german-delete", "de", (720, 440), &german, &|fixture| {
            fixture.go_to(2);
            fixture.press(Key::Delete);
        }),
        ("small", "de", (480, 260), &german, &|fixture| {
            fixture.go_to(6)
        }),
        ("small-delete", "de", (480, 260), &german, &|fixture| {
            fixture.go_to(2);
            fixture.press(Key::Delete);
        }),
    ];
    for (theme, scheme) in [("light", ColorScheme::Light), ("dark", ColorScheme::Dark)] {
        for scale in [1, 2] {
            for (name, language, (width, height), before, set) in states {
                let fixture = Fixture::on_this_platform(language, before);
                fixture.send(WindowEvent::ScaleFactorChanged {
                    scale_factor: scale as f32,
                });
                screen.set_size(PhysicalSize::new(width * scale, height * scale));
                fixture.frame.global::<Theme>().set_wanted(scheme);
                wait(1);
                // One pass lays the lists out, so that they can bring a row into view.
                draw(&screen);
                set(&fixture);
                draw(&screen);
                wait(10);
                let file = format!("{name}-{theme}-{scale}00.png");
                save(&screen, folder.join(file));
            }
        }
    }
}
