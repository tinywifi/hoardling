// The app is built without an edition of the Slint language, and so are its parts here. Slint warns
// about that with a deprecated constant.
#![allow(deprecated)]

use std::cell::{Ref, RefCell};
use std::collections::HashSet;
use std::ops::Range;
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
    import { Theme } from "../../ui/ui/theme.slint";
    import { Describe, Descriptions, Help } from "../../ui/ui/describe.slint";
    import { QuietLabel } from "../../ui/ui/parts.slint";
    import { Hit, PickRow } from "../../ui/ui/commands.slint";
    import { GroupAction, Groups, GroupsScreen, GroupStep } from "../../ui/ui/groups.slint";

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

                        // A click into the field leaves a name or a question first.
                        if Groups.step != GroupStep.pick: TouchArea {
                            x: input.x;
                            width: input.width;
                            mouse-cursor: text;
                            clicked => { Groups.left(); }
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
    (
        "title-rename",
        "Rename which group?",
        "Welche Gruppe umbenennen?",
    ),
    (
        "title-move",
        "Move which group?",
        "Welche Gruppe verschieben?",
    ),
    ("title-move-into", "Move “{}” into", "„{}“ verschieben nach"),
    (
        "title-delete",
        "Delete which group?",
        "Welche Gruppe löschen?",
    ),
    (
        "title-delete-ask",
        "Delete group “{}”",
        "Gruppe „{}“ löschen",
    ),
    (
        "title-move-clips.one",
        "Move {} clip to a group",
        "{} Clip in eine Gruppe verschieben",
    ),
    (
        "title-move-clips.other",
        "Move {} clips to a group",
        "{} Clips in eine Gruppe verschieben",
    ),
    (
        "title-active",
        "Which group should new clips go into?",
        "In welche Gruppe sollen neue Clips kommen?",
    ),
    (
        "title-name",
        "Name of the new group",
        "Name der neuen Gruppe",
    ),
    ("title-new-name", "New name for “{}”", "Neuer Name für „{}“"),
    ("all-clips", "All clips", "Alle Clips"),
    ("top", "Top level", "Oberste Ebene"),
    ("none", "No group", "Keine Gruppe"),
    ("new", "New group “{}”", "Neue Gruppe „{}“"),
    ("no-name", "(no name)", "(ohne Namen)"),
    (
        "none-yet",
        "There is no group yet. Make a group first.",
        "Es gibt noch keine Gruppe. Legen Sie zuerst eine an.",
    ),
    (
        "nowhere",
        "There is nowhere to move “{}” to. Make a new group, or rename the one with the same name.",
        "„{}“ lässt sich nirgendwohin verschieben. Legen Sie eine neue Gruppe an oder benennen Sie die gleichnamige um.",
    ),
    (
        "gone",
        "That group is not there any more. Choose another one.",
        "Diese Gruppe gibt es nicht mehr. Wählen Sie eine andere.",
    ),
    (
        "name-empty",
        "A group needs a name. Type one.",
        "Eine Gruppe braucht einen Namen. Geben Sie einen ein.",
    ),
    (
        "name-long",
        "That name is too long. Use at most {} characters.",
        "Dieser Name ist zu lang. Verwenden Sie höchstens {} Zeichen.",
    ),
    (
        "name-taken",
        "There is already a group called “{}” in that place. Choose another name.",
        "An dieser Stelle gibt es schon eine Gruppe „{}“. Wählen Sie einen anderen Namen.",
    ),
    (
        "delete-ask",
        "Delete the group “{}”?",
        "Die Gruppe „{}“ löschen?",
    ),
    (
        "delete-clips.one",
        "It holds {} clip.",
        "Sie enthält {} Clip.",
    ),
    (
        "delete-clips.other",
        "It holds {} clips.",
        "Sie enthält {} Clips.",
    ),
    (
        "delete-inside.one",
        "The group inside it is deleted too.",
        "Ihre Untergruppe wird mitgelöscht.",
    ),
    (
        "delete-inside.other",
        "The {} groups inside it are deleted too.",
        "Ihre {} Untergruppen werden mitgelöscht.",
    ),
    (
        "delete-keep.one",
        "It is marked Keep, and the group is gone for good.",
        "Er wird als „Behalten“ markiert, und die Gruppe wird endgültig gelöscht.",
    ),
    (
        "delete-keep.other",
        "They are marked Keep, and the group is gone for good.",
        "Sie werden als „Behalten“ markiert, und die Gruppe wird endgültig gelöscht.",
    ),
    (
        "delete-keep-inside.one",
        "It is marked Keep, and the groups are gone for good.",
        "Er wird als „Behalten“ markiert, und die Gruppen werden endgültig gelöscht.",
    ),
    (
        "delete-keep-inside.other",
        "They are marked Keep, and the groups are gone for good.",
        "Sie werden als „Behalten“ markiert, und die Gruppen werden endgültig gelöscht.",
    ),
    (
        "delete-all",
        "You can undo all of it for 10 minutes or until Hoardling quits.",
        "Sie können alles 10 Minuten lang oder bis zum Beenden von Hoardling rückgängig machen.",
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

/// `groups_view::Pick`. Of the clips only their number counts here.
#[derive(Clone, Copy, PartialEq)]
enum Pick {
    Open,
    NewParent,
    Rename,
    MoveWhich,
    MoveInto(i64),
    Delete,
    MoveClips(u64),
    Active,
}

/// `groups_view::Target`.
#[derive(Clone, Default, PartialEq)]
enum Target {
    #[default]
    Nowhere,
    Group(i64),
    New(String),
}

/// `groups_view::Named`.
#[derive(Clone, Copy, PartialEq)]
enum Named {
    New(Option<i64>),
    Rename(i64),
}

/// `groups_view::Step`. The last two sentences of a question are for its two answers.
enum Step {
    Pick(Pick),
    Name(Named),
    Ask(i64, Vec<String>),
    Do(Change),
}

/// `groups_view::Change`. What does not change the groups is only written down.
enum Change {
    Add(Option<i64>, String),
    Rename(i64, String),
    Move(i64, Option<i64>),
    Delete(i64, bool),
    Other(String),
}

/// `groups_view::Choice`, with what the screen needs besides.
#[derive(Clone, Default)]
struct Choice {
    target: Target,
    /// The name that is shown, or a sentence.
    label: String,
    /// The path of the group around it.
    around: String,
    depth: usize,
    inside: u64,
    /// The parts of the name that were typed, counted in characters as in `palette::Hit`.
    marks: Vec<Range<usize>>,
    clips: u64,
    open: bool,
    collects: bool,
}

struct Node {
    id: i64,
    parent: Option<i64>,
    raw: String,
    /// The names that are shown, from the top down, with that of the group itself at the end.
    line: Vec<String>,
    /// The same without numbers and in small letters.
    parts: Vec<String>,
    /// Where the groups inside it end.
    end: usize,
    /// With those of the groups inside it.
    clips: u64,
}

const BETWEEN: &str = " \u{203a} ";
const MAX_NAME: usize = 100;
/// A title has no room for more letters of a path than this.
const MAX_SHOWN: usize = 60;

/// Keeps a name in one piece between others that run the other way.
fn isolated(name: &str) -> String {
    format!("\u{2068}{name}\u{2069}")
}

fn path(line: &[String]) -> String {
    let names: Vec<_> = line.iter().map(|name| isolated(name)).collect();
    names.join(BETWEEN)
}

/// For a title or a question: the group itself, and of those around it the nearest ones.
fn short_path(line: &[String]) -> String {
    let (name, around) = line.split_last().unwrap();
    let mut shown = short_name(name);
    let mut length = name.chars().count();
    for name in around.iter().rev() {
        length += BETWEEN.chars().count() + name.chars().count();
        if length > MAX_SHOWN {
            return format!("\u{2026}{BETWEEN}{shown}");
        }
        shown = format!("{}{BETWEEN}{shown}", isolated(name));
    }
    shown
}

/// Two names often differ only at the end, so the middle is what goes.
fn short_name(name: &str) -> String {
    let letters: Vec<char> = name.chars().collect();
    if letters.len() <= MAX_SHOWN {
        return isolated(name);
    }
    let half = MAX_SHOWN / 2;
    let start: String = letters[..half].iter().collect();
    let end: String = letters[letters.len() - half..].iter().collect();
    isolated(&format!("{}\u{2026}{}", start.trim_end(), end.trim_start()))
}

/// `groups_view::one_line`.
fn one_line(text: &str) -> String {
    let words = text.split(|c: char| c.is_whitespace() || c.is_control());
    words
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn starts_a_word(name: &str, at: usize) -> bool {
    !name[..at].ends_with(char::is_alphanumeric)
}

/// `groups_view::rank`: how well the worst placed word fits, 0 being best.
fn rank(parts: &[String], whole: &str, words: &[&str]) -> Option<u8> {
    let (name, around) = parts.split_last()?;
    if name == whole {
        return Some(0);
    }
    words.iter().try_fold(1, |worst: u8, word| {
        let mut found = name.match_indices(word);
        let rank = if name.starts_with(word) {
            1
        } else if found.any(|(at, _)| starts_a_word(name, at)) {
            2
        } else if name.contains(word) {
            3
        } else if around.iter().any(|part| part.contains(word)) {
            4
        } else {
            return None;
        };
        Some(worst.max(rank))
    })
}

/// Where the typed words are in a name. The letters of the tests are as long in small as in large.
fn marks(name: &str, words: &[&str]) -> Vec<Range<usize>> {
    let small = name.to_lowercase();
    let mut marks: Vec<Range<usize>> = words
        .iter()
        .filter_map(|word| {
            let mut found = small.match_indices(word).map(|(at, _)| at);
            let word_start = found.clone().find(|at| starts_a_word(&small, *at));
            let from = small[..word_start.or(found.next())?].chars().count();
            Some(from..from + word.chars().count())
        })
        .collect();
    marks.sort_by_key(|mark| mark.start);
    marks.dedup_by(|next, mark| {
        let same = next.start <= mark.end;
        mark.end = if same {
            mark.end.max(next.end)
        } else {
            mark.end
        };
        same
    });
    marks
}

/// The letters of a name that were typed, as the screen takes them.
fn hits(label: &str, marks: &[Range<usize>]) -> ModelRc<Hit> {
    let part =
        |from: usize, to: usize| label.chars().skip(from).take(to - from).collect::<String>();
    let hits = marks.iter().map(|mark| Hit {
        upto: part(0, mark.end).into(),
        text: part(mark.start, mark.end).into(),
    });
    model(hits.collect())
}

/// How `direction::is_rtl` of the window finds out, for the scripts used here.
fn is_rtl(text: &str) -> bool {
    let first = text.chars().find(|c| c.is_alphabetic());
    first.is_some_and(|c| ('\u{590}'..='\u{8ff}').contains(&c))
}

/// `groups_view::Groups`.
struct Tree {
    nodes: Vec<Node>,
}

impl Tree {
    fn new(groups: &[Group], no_name: &str) -> Tree {
        let mut nodes: Vec<Node> = Vec::new();
        let mut shown = HashSet::new();
        for (at, group) in groups.iter().enumerate() {
            let around = nodes.iter().find(|node| Some(node.id) == group.parent);
            let (mut line, mut parts) = around
                .map(|node| (node.line.clone(), node.parts.clone()))
                .unwrap_or_default();
            let mut name = one_line(&group.name);
            if name.is_empty() {
                name = no_name.into();
            }
            parts.push(name.to_lowercase());
            line.push(name.clone());
            let mut number = 1;
            while !shown.insert(line.join(BETWEEN)) {
                number += 1;
                line.pop();
                line.push(format!("{name} ({number})"));
            }
            nodes.push(Node {
                id: group.id,
                parent: group.parent,
                raw: group.name.clone(),
                line,
                parts,
                end: at + 1,
                clips: group.clips,
            });
        }
        // Backwards, so that a group is complete before it is added to the one around it.
        for at in (0..nodes.len()).rev() {
            let (parent, end, clips) = (nodes[at].parent, nodes[at].end, nodes[at].clips);
            if let Some(around) = nodes.iter_mut().find(|node| Some(node.id) == parent) {
                around.end = around.end.max(end);
                around.clips += clips;
            }
        }
        Tree { nodes }
    }

    fn at(&self, id: i64) -> Option<usize> {
        self.nodes.iter().position(|node| node.id == id)
    }

    fn node(&self, id: i64) -> Option<&Node> {
        self.at(id).map(|at| &self.nodes[at])
    }

    fn inside(&self, id: i64) -> usize {
        self.at(id).map_or(0, |at| self.nodes[at].end - at - 1)
    }

    fn taken(&self, parent: Option<i64>, name: &str, but: Option<i64>) -> bool {
        let same = |node: &&Node| node.parts.last().unwrap() == name && Some(node.id) != but;
        self.nodes.iter().any(|n| n.parent == parent && same(&n))
    }

    fn may_move(&self, id: i64, parent: Option<i64>) -> bool {
        let Some(at) = self.at(id) else {
            return false;
        };
        let node = &self.nodes[at];
        let into_itself = parent
            .and_then(|id| self.at(id))
            .is_some_and(|parent| (at..node.end).contains(&parent));
        let name = node.parts.last().unwrap();
        node.parent != parent && !into_itself && !self.taken(parent, name, Some(id))
    }
}

/// What the app holds while the screen is open, with the methods of `groups_view::Groups`.
struct State {
    lang: Lang,
    groups: Vec<Group>,
    pick: Pick,
    /// What the name that is asked for is for.
    then: Named,
    /// The group and the question that was shown for it.
    asked: (i64, Vec<String>),
    typed: String,
    open: Option<i64>,
    collects: Option<i64>,
    /// The group to start from.
    start: Option<i64>,
    rows: Rc<VecModel<PickRow>>,
    actions: Rc<VecModel<GroupAction>>,
    calls: Vec<String>,
    /// What the store was asked and has not answered yet. Without it the store answers at once.
    jobs: Option<Vec<Box<dyn FnOnce()>>>,
}

impl State {
    fn new(language: &str) -> State {
        State {
            lang: Lang::new(language, &[]),
            groups: some_groups(),
            pick: Pick::Open,
            then: Named::New(None),
            asked: Default::default(),
            typed: String::new(),
            open: None,
            collects: Some(7),
            start: None,
            rows: Rc::default(),
            actions: Rc::default(),
            calls: Vec::new(),
            jobs: None,
        }
    }

    fn text(&self, key: &str, value: &str) -> String {
        let (_, english, german) = TEXTS.iter().find(|(other, ..)| *other == key).unwrap();
        let german_wanted = self.lang.code() == "de";
        let text = if german_wanted { german } else { english };
        text.replace("{}", value)
    }

    fn count(&self, key: &str, count: u64) -> String {
        let form = if count == 1 { "one" } else { "other" };
        self.text(&format!("{key}.{form}"), &count.to_string())
    }

    fn say(&self, key: &str) -> String {
        self.lang.say(&format!("groups.{key}"), &[])
    }

    fn tree(&self) -> Tree {
        Tree::new(&self.groups, &self.text("no-name", ""))
    }

    /// `Groups::start`.
    fn begin(&self) -> Result<Step, String> {
        match self.pick {
            Pick::NewParent if self.groups.is_empty() => Ok(Step::Name(Named::New(None))),
            Pick::Rename | Pick::MoveWhich | Pick::Delete if self.groups.is_empty() => {
                Err(self.text("none-yet", ""))
            }
            pick => Ok(Step::Pick(pick)),
        }
    }

    fn makes(&self) -> bool {
        matches!(self.pick, Pick::Open | Pick::MoveClips(_) | Pick::Active)
    }

    /// `Groups::choices`, with the line for a new group at the top.
    fn choices(&self) -> Vec<Choice> {
        let tree = self.tree();
        let typed = one_line(&self.typed);
        let whole = typed.to_lowercase();
        let words: Vec<&str> = whole
            .split([' ', '/', '\u{203a}'])
            .filter(|word| !word.is_empty())
            .collect();
        let mut found: Vec<(u8, &Node)> = tree
            .nodes
            .iter()
            .filter(|node| match self.pick {
                Pick::MoveInto(id) => tree.may_move(id, Some(node.id)),
                _ => true,
            })
            .filter_map(|node| Some((rank(&node.parts, &whole, &words)?, node)))
            .collect();
        found.sort_by_key(|(rank, _)| *rank);

        let nowhere = match self.pick {
            _ if !whole.is_empty() => None,
            Pick::Open => self.open.map(|_| "all-clips"),
            Pick::NewParent => Some("top"),
            Pick::MoveInto(id) => tree.may_move(id, None).then_some("top"),
            Pick::Active => self.collects.map(|_| "none"),
            _ => None,
        };
        let special = |target, label| Choice {
            target,
            label,
            ..Default::default()
        };
        let mut choices = Vec::new();
        choices.extend(nowhere.map(|key| special(Target::Nowhere, self.text(key, ""))));
        let is_new = |node: &Node| node.parts.last() != Some(&whole);
        if self.makes() && !whole.is_empty() && tree.nodes.iter().all(is_new) {
            let label = self.text("new", &isolated(&typed));
            choices.push(special(Target::New(typed), label));
        }
        choices.extend(found.into_iter().map(|(_, node)| {
            let (name, around) = node.line.split_last().unwrap();
            Choice {
                target: Target::Group(node.id),
                label: name.clone(),
                around: path(around),
                depth: around.len(),
                inside: tree.inside(node.id) as u64,
                marks: marks(name, &words),
                clips: node.clips,
                open: self.open == Some(node.id),
                collects: self.collects == Some(node.id),
            }
        }));
        choices
    }

    /// The feature task can take this as it is.
    fn row(&self, choice: &Choice) -> PickRow {
        let label = choice.label.as_str();
        let id = match &choice.target {
            Target::Group(id) => id,
            other => {
                let about = help::entry("new-group").unwrap();
                let new = *other != Target::Nowhere;
                return PickRow {
                    id: if new { "new" } else { "nowhere" }.into(),
                    label: label.into(),
                    spoken: label.into(),
                    text: if new { self.lang.text(about) } else { "" }.into(),
                    ..Default::default()
                };
            }
        };
        let searching = !self.typed.trim().is_empty();
        let place = match choice.depth {
            0 => String::new(),
            _ => {
                let path = [("path", choice.around.as_str())];
                self.lang.say("groups.place", &path)
            }
        };
        let mut text = self.lang.count("clips", choice.clips, &[]);
        if choice.inside > 0 {
            let inside = self.lang.count("groups.inside", choice.inside, &[]);
            text = format!("{text}, {inside}");
        }
        if choice.collects {
            text = format!("{text}\n{}", self.say("collects"));
        }
        let note = match (choice.open, choice.collects) {
            (true, true) => self.say("open-and-new-clips"),
            (true, _) => self.say("open"),
            (_, true) => self.say("new-clips"),
            _ => String::new(),
        };
        // The text on the right is read out too, so what it says is left out here.
        let open = if choice.open {
            self.say("open")
        } else {
            String::new()
        };
        let mut spoken = vec![label, &place, &open];
        spoken.retain(|part| !part.is_empty());
        PickRow {
            id: id.to_string().into(),
            number: choice.clips.to_string().into(),
            depth: if searching { 0 } else { choice.depth as i32 },
            label: label.into(),
            rtl: is_rtl(label),
            hits: hits(label, &choice.marks),
            beside: if searching { &choice.around } else { "" }.into(),
            note: note.into(),
            spoken: spoken.join(", ").into(),
            text: text.into(),
            place: place.into(),
            ..Default::default()
        }
    }

    /// The row to mark if there is no reason for another.
    fn best(&self, choices: &[Choice]) -> usize {
        let is = |target: &Target| choices.iter().position(|choice| choice.target == *target);
        if self.typed.trim().is_empty() {
            let start = self.start.or(self.open).map(Target::Group);
            return start.and_then(|start| is(&start)).unwrap_or(0);
        }
        let group = |choice: &Choice| matches!(choice.target, Target::Group(_));
        choices.iter().position(group).unwrap_or(0)
    }

    /// `Groups::title`.
    fn title(&self) -> String {
        match self.pick {
            Pick::Open => self.text("title-open", ""),
            Pick::NewParent => self.text("title-new-parent", ""),
            Pick::Rename => self.text("title-rename", ""),
            Pick::MoveWhich => self.text("title-move", ""),
            Pick::MoveInto(id) => self.text("title-move-into", &self.short_path(id)),
            Pick::Delete => self.text("title-delete", ""),
            Pick::MoveClips(count) => self.count("title-move-clips", count),
            Pick::Active => self.text("title-active", ""),
        }
    }

    fn short_path(&self, id: i64) -> String {
        let tree = self.tree();
        tree.node(id)
            .map_or(String::new(), |node| short_path(&node.line))
    }

    /// `Groups::picked`.
    fn picked(&self, pick: Pick, target: &Target) -> Result<Step, String> {
        let tree = self.tree();
        let gone = || Err(self.text("gone", ""));
        let group = match target {
            Target::Group(id) if tree.node(*id).is_none() => return gone(),
            Target::Group(id) => Some(*id),
            _ => None,
        };
        let other = |does: &str| {
            Ok(Step::Do(Change::Other(match target {
                Target::Nowhere => format!("{does} nowhere"),
                Target::Group(id) => format!("{does} {id}"),
                Target::New(typed) => format!("{does} new {}", self.checked(typed, None, None)?),
            })))
        };
        match (pick, group) {
            (Pick::Open, _) => other("open"),
            (Pick::MoveClips(_), _) => other("clips into"),
            (Pick::Active, _) => other("new clips into"),
            (Pick::NewParent, parent) => Ok(Step::Name(Named::New(parent))),
            (Pick::Rename, Some(id)) => Ok(Step::Name(Named::Rename(id))),
            (Pick::MoveWhich, Some(id)) => {
                let mut places = tree.nodes.iter().map(|n| Some(n.id)).chain([None]);
                if places.any(|place| tree.may_move(id, place)) {
                    Ok(Step::Pick(Pick::MoveInto(id)))
                } else {
                    Err(self.text("nowhere", &self.short_path(id)))
                }
            }
            (Pick::MoveInto(id), parent) if tree.may_move(id, parent) => {
                Ok(Step::Do(Change::Move(id, parent)))
            }
            (Pick::Delete, Some(id)) => Ok(self.delete(id)),
            _ => gone(),
        }
    }

    /// `Groups::delete`. Without clips there is nothing to ask, and it can be undone.
    fn delete(&self, id: i64) -> Step {
        let tree = self.tree();
        let node = tree.node(id).unwrap();
        if node.clips == 0 {
            return Step::Do(Change::Delete(id, true));
        }
        let inside = tree.inside(id) as u64;
        let mut question = vec![
            self.text("delete-ask", &short_path(&node.line)),
            self.count("delete-clips", node.clips),
        ];
        let keep = if inside > 0 {
            question.push(self.count("delete-inside", inside));
            "delete-keep-inside"
        } else {
            "delete-keep"
        };
        question.push(self.count(keep, node.clips));
        question.push(self.text("delete-all", ""));
        Step::Ask(id, question)
    }

    /// `Groups::answered`.
    fn answered(&self, id: i64, with_clips: bool) -> Result<Step, String> {
        if self.tree().node(id).is_none() {
            return Err(self.text("gone", ""));
        }
        Ok(match self.delete(id) {
            Step::Ask(id, question) if self.asked == (id, question.clone()) => {
                Step::Do(Change::Delete(id, with_clips))
            }
            other => other,
        })
    }

    /// `Groups::checked`.
    fn checked(
        &self,
        typed: &str,
        parent: Option<i64>,
        but: Option<i64>,
    ) -> Result<String, String> {
        let name = one_line(typed);
        if name.is_empty() {
            Err(self.text("name-empty", ""))
        } else if name.chars().count() > MAX_NAME {
            Err(self.text("name-long", &MAX_NAME.to_string()))
        } else if self.tree().taken(parent, &name.to_lowercase(), but) {
            Err(self.text("name-taken", &isolated(&name)))
        } else {
            Ok(name)
        }
    }

    /// `Groups::named`.
    fn named(&self, typed: &str) -> Result<Change, String> {
        let id = match self.then {
            Named::New(parent) => {
                return Ok(Change::Add(parent, self.checked(typed, parent, None)?));
            }
            Named::Rename(id) => id,
        };
        let tree = self.tree();
        let node = tree.node(id).ok_or_else(|| self.text("gone", ""))?;
        let name = one_line(typed);
        if !name.is_empty() && name == one_line(&node.raw) {
            return Ok(Change::Rename(id, name));
        }
        Ok(Change::Rename(
            id,
            self.checked(typed, node.parent, Some(id))?,
        ))
    }

    /// `Change::apply`. Returns `Chosen::group` of `groups_view::after`, the group to mark next.
    fn apply(&mut self, change: Change) -> Option<i64> {
        let before = self.tree();
        let mut cut = |id: i64| {
            let at = before.at(id).unwrap();
            self.groups.drain(at..before.nodes[at].end).collect()
        };
        let (call, block, parent, marked): (_, Vec<Group>, _, _) = match change {
            Change::Other(call) => (call, vec![], None, None),
            Change::Rename(id, name) => {
                let call = format!("renamed {id} to {name}");
                self.groups[before.at(id).unwrap()].name = name;
                (call, vec![], None, Some(id))
            }
            Change::Add(parent, name) => {
                let id = 1 + before.nodes.iter().map(|node| node.id).max().unwrap_or(0);
                let made = group(id, parent.unwrap_or(0), &name, 0);
                let call = format!("made {name} in {parent:?}");
                (call, vec![made], parent, Some(id))
            }
            Change::Move(id, parent) => {
                let mut block: Vec<Group> = cut(id);
                block[0].parent = parent;
                let into = parent.map_or("nowhere".into(), |id| id.to_string());
                (format!("group {id} into {into}"), block, parent, Some(id))
            }
            Change::Delete(id, with_clips) => {
                cut(id);
                let at = before.at(id).unwrap();
                let top = |node: &&Node| node.parent.is_none();
                let later = before.nodes[before.nodes[at].end..].iter().find(top);
                let last = || before.nodes[..at].iter().rev().find(top);
                let beside = later.or_else(last).map(|node| node.id);
                let call = format!("deleted {id}, clips {with_clips}");
                (call, vec![], None, before.nodes[at].parent.or(beside))
            }
        };
        let after = self.groups.iter().position(|g| Some(g.id) == parent);
        let at = after.map_or(0, |at| at + 1);
        self.groups.splice(at..at, block);
        self.calls.push(call);
        marked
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
            Pick::NewParent => ("new-group", self.say("do.inside")),
            Pick::Rename => ("rename-group", self.say("do.rename")),
            Pick::MoveWhich => ("move-group", self.say("do.move")),
            Pick::MoveInto(_) => ("move-group", self.say("do.into")),
            Pick::Delete => ("delete-group", self.say("do.delete")),
            Pick::MoveClips(count) => {
                let label = self.lang.count("groups.do.clips", count, &[]);
                ("move-to-group", label)
            }
            Pick::Active if id == "nowhere" => ("active-group", self.say("do.collect-nowhere")),
            Pick::Active => ("active-group", self.say("do.collect")),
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
                    Pick::MoveInto(_) | Pick::MoveClips(_) => "key.move",
                    _ => "key.choose",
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

/// Belongs after every change of the groups, of the pick and of what is typed. `wanted` is the group
/// to mark: the one that is, or after a change of the person's own `Chosen::group`, or none when a
/// list opens. `state` is not borrowed any more when the screen says where the mark went.
fn settle(frame: &Frame, state: &RefCell<State>, wanted: &str, typing: bool) {
    let screen = frame.global::<Groups>();
    let now = state.borrow();
    let choices = now.choices();
    let best = now.best(&choices);
    let mut rows: Vec<PickRow> = choices.iter().map(|choice| now.row(choice)).collect();
    // The groups themselves, below what is only a way out or a new one.
    if let Some(at) = rows
        .iter()
        .position(|row| !row.number.is_empty())
        .filter(|at| *at > 0)
    {
        rows[at].line_above = true;
    }
    let row = rows.iter().position(|row| row.id == wanted);
    let empty = now.groups.is_empty() && now.makes();
    screen.set_deepest(rows.iter().map(|row| row.depth).max().unwrap_or(0));
    screen.set_nothing(now.say(if empty { "empty" } else { "nothing" }).into());
    if screen.get_step() == GroupStep::Pick {
        screen.set_title(now.title().into());
    }
    frame.set_count(rows.len().to_string().into());
    let list = now.rows.clone();
    drop(now);
    list.set_vec(rows);
    screen.invoke_settle(row.map_or(-1, |row| row as i32), best as i32, typing);
}

/// Another list of groups to pick from. The search starts anew.
fn show(frame: &Frame, state: &RefCell<State>, pick: Pick, start: Option<i64>) {
    let mut changed = state.borrow_mut();
    changed.pick = pick;
    changed.start = start;
    changed.typed.clear();
    let hint = changed.say(if changed.makes() { "find" } else { "find-only" });
    drop(changed);
    frame.set_hint(hint.into());
    frame.set_query("".into());
    go_to(frame, state, GroupStep::Pick);
    settle(frame, state, "", false);
}

fn go_to(frame: &Frame, state: &RefCell<State>, step: GroupStep) {
    let screen = frame.global::<Groups>();
    let hints = state.borrow().footer(step, &screen.get_marked_id());
    frame.set_keys(model(hints));
    screen.set_step(step);
}

/// Out of a name or a question, back to the list.
fn leave(frame: &Frame, state: &RefCell<State>) {
    go_to(frame, state, GroupStep::Pick);
    let marked = frame.global::<Groups>().get_marked_id();
    settle(frame, state, &marked, false);
}

fn ask_for_name(frame: &Frame, state: &RefCell<State>, then: Named) {
    state.borrow_mut().then = then;
    let screen = frame.global::<Groups>();
    let now = state.borrow();
    let (title, old) = match then {
        Named::New(_) => (now.text("title-name", ""), String::new()),
        Named::Rename(id) => {
            let old = now.tree().node(id).map(|node| one_line(&node.raw));
            let title = now.text("title-new-name", &now.short_path(id));
            (title, old.unwrap_or_default())
        }
    };
    let renames = matches!(then, Named::Rename(_));
    screen.set_done(Help {
        label: now.say(if renames { "rename" } else { "make" }).into(),
        ..Default::default()
    });
    screen.set_title(title.into());
    screen.set_old_name(old.into());
    drop(now);
    go_to(frame, state, GroupStep::Name);
}

fn ask_to_delete(frame: &Frame, state: &RefCell<State>, id: i64, question: Vec<String>) {
    let screen = frame.global::<Groups>();
    state.borrow_mut().asked = (id, question.clone());
    let now = state.borrow();
    let tree = now.tree();
    let node = tree.node(id).unwrap();
    let (sentences, answers) = question.split_at(question.len() - 2);
    let answer = |key: &str, text: &str| Help {
        label: now.lang.count(key, node.clips, &[]).into(),
        description: text.into(),
        cost: "".into(),
    };
    screen.set_keep_clips(answer("groups.keep-clips", &answers[0]));
    screen.set_delete_clips(answer("groups.delete-clips", &answers[1]));
    screen.set_question(model(sentences.iter().map(|text| text.into()).collect()));
    let name = short_name(node.line.last().unwrap());
    screen.set_title(now.text("title-delete-ask", &name).into());
    screen.set_asked_id(id.to_string().into());
    screen.set_asked(screen.get_asked() + 1);
    drop(now);
    go_to(frame, state, GroupStep::Ask);
}

/// The next step of a command, or why there is none.
fn go_on(frame: &Frame, state: &RefCell<State>, step: Result<Step, String>) {
    match step {
        Ok(Step::Pick(pick)) => show(frame, state, pick, None),
        Ok(Step::Name(then)) => ask_for_name(frame, state, then),
        Ok(Step::Ask(id, question)) => ask_to_delete(frame, state, id, question),
        Ok(Step::Do(change)) => make(frame, state, change),
        Err(why) => frame.global::<Groups>().set_notice(why.into()),
    }
}

fn make(frame: &Frame, state: &RefCell<State>, change: Change) {
    let stays = matches!(change, Change::Other(_));
    let marked = state.borrow_mut().apply(change);
    // The app closes the screen now.
    if stays {
        return;
    }
    let mut changed = state.borrow_mut();
    if matches!(changed.pick, Pick::NewParent | Pick::MoveInto(_)) {
        changed.pick = Pick::Open;
        changed.typed.clear();
        frame.set_query("".into());
        frame.set_hint(changed.say("find").into());
    }
    drop(changed);
    go_to(frame, state, GroupStep::Pick);
    let marked = marked.map_or(String::new(), |id| id.to_string());
    settle(frame, state, &marked, false);
}

/// The groups are others, without anybody having changed them on this screen.
fn refresh(frame: &Frame, state: &RefCell<State>) {
    let screen = frame.global::<Groups>();
    let now = state.borrow();
    let about = match (screen.get_step(), now.pick, now.then) {
        (GroupStep::Ask, ..) => Some(now.asked.0),
        (GroupStep::Name, _, Named::Rename(id)) => Some(id),
        (GroupStep::Name, _, Named::New(parent)) => parent,
        (GroupStep::Pick, Pick::MoveInto(id), _) => Some(id),
        _ => None,
    };
    let gone = about.is_some_and(|id| now.tree().node(id).is_none());
    let (pick, why) = (now.pick, now.text("gone", ""));
    drop(now);
    if gone && matches!(pick, Pick::MoveInto(_)) {
        show(frame, state, Pick::Open, None);
    } else if gone {
        leave(frame, state);
    } else {
        settle(frame, state, &screen.get_marked_id(), false);
    }
    if gone {
        screen.set_notice(why.into());
    }
}

/// The store has a thread of its own. Until it answers, nothing on the screen changes.
fn ask_store(state: &RefCell<State>, job: impl FnOnce() + 'static) {
    if let Some(jobs) = &mut state.borrow_mut().jobs {
        jobs.push(Box::new(job));
        return;
    }
    job();
}

fn connect(frame: &Frame, state: &Rc<RefCell<State>>) {
    let screen = frame.global::<Groups>();
    let hold = || (frame.as_weak(), state.clone());
    let target = |now: &RefCell<State>, id: &str| match id {
        "nowhere" => Target::Nowhere,
        "new" => Target::New(one_line(&now.borrow().typed)),
        id => Target::Group(id.parse().unwrap()),
    };

    let (weak, now) = hold();
    frame.on_search(move |query| {
        let frame = weak.unwrap();
        // Whoever types here has left the name or the question.
        if frame.global::<Groups>().get_step() != GroupStep::Pick {
            go_to(&frame, &now, GroupStep::Pick);
        }
        now.borrow_mut().typed = query.into();
        let marked = frame.global::<Groups>().get_marked_id();
        settle(&frame, &now, &marked, true);
    });
    let back = |frame: &Frame, state: &RefCell<State>| {
        if frame.global::<Groups>().get_step() == GroupStep::Pick {
            state.borrow_mut().calls.push("closed".into());
        } else {
            leave(frame, state);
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
    screen.on_chosen(move |id: SharedString| {
        let (pick, target) = (now.borrow().pick, target(&now, &id));
        let (frame, state) = (weak.unwrap(), now.clone());
        ask_store(&now, move || {
            let step = state.borrow().picked(pick, &target);
            go_on(&frame, &state, step);
        });
    });
    let (weak, now) = hold();
    screen.on_act(move |action: SharedString, id: SharedString| {
        let frame = weak.unwrap();
        let offered = now.borrow().actions(&id);
        let Some(at) = offered.iter().position(|offer| offer.id == action) else {
            return;
        };
        let pick = match (at, &*action) {
            (0, _) => now.borrow().pick,
            (_, "new-group") => {
                return show(&frame, &now, Pick::NewParent, id.parse().ok());
            }
            (_, "rename-group") => Pick::Rename,
            (_, "move-group") => Pick::MoveWhich,
            _ => Pick::Delete,
        };
        let (target, state) = (target(&now, &id), now.clone());
        ask_store(&now, move || {
            let step = state.borrow().picked(pick, &target);
            go_on(&frame, &state, step);
        });
    });
    let (weak, now) = hold();
    screen.on_named(move |name| {
        let frame = weak.unwrap();
        let named = now.borrow().named(&name);
        match named {
            Ok(change) => {
                make(&frame, &now, change);
                true
            }
            Err(why) => {
                frame.global::<Groups>().set_refusal(why.into());
                false
            }
        }
    });
    let (weak, now) = hold();
    screen.on_name_kept(move || {
        now.borrow_mut().calls.push("kept".into());
        leave(&weak.unwrap(), &now);
    });
    let (weak, now) = hold();
    screen.on_answered(move |id: SharedString, with_clips| {
        let (frame, state) = (weak.unwrap(), now.clone());
        ask_store(&now, move || {
            let step = state.borrow().answered(id.parse().unwrap(), with_clips);
            if step.is_err() {
                leave(&frame, &state);
            }
            go_on(&frame, &state, step);
        });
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
        }
        let (first, start) = (state.borrow().begin(), state.borrow().start);
        match first {
            Ok(Step::Pick(pick)) => show(&frame, &state, pick, start),
            other => {
                show(&frame, &state, Pick::Open, start);
                go_on(&frame, &state, other);
            }
        }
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

    /// Does it as a person who looks at the screen first.
    fn press(&self, key: impl Into<SharedString>) {
        wait(PAUSE);
        self.press_at_once(key);
    }

    fn press_at_once(&self, key: impl Into<SharedString>) {
        let text = key.into();
        self.send(WindowEvent::KeyPressed { text: text.clone() });
        self.send(WindowEvent::KeyReleased { text });
    }

    fn tab_to(&self, label: &str) {
        for _ in 0..9 {
            if self.described() == label && !self.frame.get_searching() {
                return;
            }
            self.press(Key::Tab);
        }
        panic!("Tab does not get to {label}");
    }

    fn type_text(&self, text: &str) {
        for letter in text.chars() {
            self.press_at_once(letter);
        }
    }

    /// Writes over all of what stands in the field.
    fn write(&self, text: &str) {
        let held: SharedString = Key::Control.into();
        self.send(WindowEvent::KeyPressed { text: held.clone() });
        self.press_at_once("a");
        self.send(WindowEvent::KeyReleased { text: held });
        self.type_text(text);
    }

    fn resize(&self, width: f32, height: f32) {
        self.send(WindowEvent::Resized {
            size: LogicalSize::new(width, height),
        });
    }

    /// A place on the words of a line or a button.
    fn point_on(&self, element: &ElementHandle) -> LogicalPosition {
        let at = area_of(element);
        LogicalPosition::new(at.x + 40.0, at.y + at.height / 2.0)
    }

    fn click(&self, element: &ElementHandle) {
        let position = self.point_on(element);
        wait(PAUSE);
        self.click_at(position);
    }

    fn click_at(&self, position: LogicalPosition) {
        let button = PointerEventButton::Left;
        self.send(WindowEvent::PointerMoved { position });
        self.send(WindowEvent::PointerPressed { position, button });
        self.send(WindowEvent::PointerReleased { position, button });
        // A press acts in a later turn.
        wait(10);
    }

    /// All rows have to be in view.
    fn click_row(&self, id: &str) {
        let at = self.rows().iter().position(|row| row.id == id).unwrap();
        self.click(&self.built()[at]);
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

    fn question(&self) -> Vec<String> {
        let question = self.screen().get_question();
        question.iter().map(String::from).collect()
    }

    /// What stands in the field for a name.
    fn typed_name(&self) -> String {
        let field = self.part(AccessibleRole::TextInput, "Name");
        field.accessible_value().unwrap().into()
    }

    /// The groups are others from now on, without anybody doing it here.
    fn change(&self, change: impl Fn(&mut Vec<Group>)) {
        change(&mut self.state.borrow_mut().groups);
        refresh(&self.frame, &self.state);
        wait(1);
    }

    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut self.state.borrow_mut().calls)
    }

    /// The store answers all that it was asked. Returns how much that was.
    fn store_answers(&self) -> usize {
        let jobs = self.state.borrow_mut().jobs.replace(Vec::new()).unwrap();
        let asked = jobs.len();
        for job in jobs {
            job();
        }
        wait(1);
        asked
    }
}

/// A little more than a second click or Enter is ignored for.
const PAUSE: u64 = 510;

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
fn a_name_that_no_group_has_makes_one_at_once() {
    let fixture = Fixture::with(|state| state.pick = Pick::MoveClips(1));
    fixture.type_text("Garden");
    assert_eq!(fixture.rows().len(), 1);
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["clips into new Garden"]);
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
fn typing_marks_the_best_group_wherever_the_mark_was() {
    let fixture = Fixture::with(|state| state.pick = Pick::MoveClips(3));
    fixture.press(Key::DownArrow);
    fixture.press(Key::DownArrow);
    assert_eq!(fixture.marked(), "10");
    // "re" is in "Recipes" around it too, so it is still in the list.
    fixture.type_text("re");
    fixture.row(10);
    assert_eq!(fixture.marked(), "9");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["clips into 9"]);

    // The line for a new group was only the best one while there was no other.
    fixture.type_text("x");
    assert_eq!(fixture.marked(), "new");
    fixture.press(Key::Backspace);
    assert_eq!(fixture.marked(), "9");
}

#[test]
fn the_best_match_stands_first() {
    let fixture = Fixture::with(|state| {
        state.pick = Pick::Rename;
        state.groups = vec![
            group(1, 0, "Homework", 1),
            group(2, 0, "Old work", 1),
            group(3, 0, "Work", 1),
            group(4, 3, "Invoices", 1),
            group(5, 0, "Workshop", 1),
        ];
    });
    let typed = |text: &str| {
        fixture.frame.set_query(text.into());
        fixture.frame.invoke_search(text.into());
        let rows = fixture.rows();
        rows.iter()
            .map(|row| row.id.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(typed("WORK"), ["3", "5", "2", "1", "4"]);
    assert_eq!(typed("work inv"), ["4"]);
    assert_eq!(typed("work/inv"), ["4"]);
    assert!(typed("work zebra").is_empty());
    // Nothing is made in a list of groups to rename.
    assert!(typed("Garden").is_empty());
}

#[test]
fn a_search_shows_where_each_group_is() {
    let fixture = Fixture::new();
    fixture.type_text("signed");
    let row = fixture.row(5);
    assert_eq!(row.depth, 0);
    let around = ["Work", "Clients", "Hofmann & Söhne", "Lease 2027"].map(isolated);
    let around = around.join(" \u{203a} ");
    assert_eq!(row.beside, around);
    assert_eq!(row.spoken, format!("Signed, in {around}"));
    // The group inside it is found by its path, and stands after it.
    assert_eq!(fixture.rows()[1].id, "6");
    assert_eq!(fixture.by_id("Entry::mark").len(), 1);
}

#[test]
fn groups_with_the_same_name_are_told_apart() {
    let fixture = Fixture::with(|state| {
        state.groups = vec![
            group(1, 0, "Work", 5),
            group(2, 0, "Work", 5),
            group(3, 2, "Bills", 1),
            group(4, 0, "\u{1}", 2),
        ];
    });
    let labels: Vec<_> = fixture.rows().iter().map(|row| row.label.clone()).collect();
    assert_eq!(labels, ["Work", "Work (2)", "Bills", "(no name)"]);
    assert_eq!(fixture.row(2).spoken, "Work (2)");
    let place = format!("in {}", isolated("Work (2)"));
    assert_eq!(fixture.row(3).place, place);
    fixture.go_to(3);
    fixture.part(AccessibleRole::Text, &place);
    fixture.go_to(2);
    fixture.press(Key::Delete);
    let title = format!("Delete group “{}”", isolated("Work (2)"));
    assert_eq!(fixture.screen().get_title(), title);
    fixture.press(Key::Escape);

    // The word for a name with nothing to see does not get into the field.
    fixture.go_to(4);
    fixture.press(Key::F2);
    assert_eq!(fixture.screen().get_old_name(), "");
}

#[test]
fn every_list_says_what_it_is_for() {
    i_slint_backend_testing::init_no_event_loop();
    let (make, find) = ("Find or make a group", "Find a group");
    let first = isolated("Addresses");
    let into = format!(
        "Move “{}{BETWEEN}{}” into",
        isolated("Work"),
        isolated("Invoices")
    );
    for (pick, title, hint, enter, then) in [
        (
            Pick::Open,
            "Open a group",
            make,
            "Open",
            "open 13".to_string(),
        ),
        (
            Pick::NewParent,
            "Where should the new group go?",
            find,
            "Make it in here",
            "Name of the new group".into(),
        ),
        (
            Pick::Rename,
            "Rename which group?",
            find,
            "Rename it",
            format!("New name for “{first}”"),
        ),
        (
            Pick::MoveWhich,
            "Move which group?",
            find,
            "Move it",
            format!("Move “{first}” into"),
        ),
        (
            Pick::MoveInto(7),
            &into,
            find,
            "Move it here",
            "group 7 into nowhere".into(),
        ),
        (
            Pick::Delete,
            "Delete which group?",
            find,
            "Delete it",
            format!("Delete group “{first}”"),
        ),
        (
            Pick::MoveClips(1),
            "Move 1 clip to a group",
            make,
            "Move the clip here",
            "clips into 13".into(),
        ),
        (
            Pick::Active,
            "Which group should new clips go into?",
            make,
            "Put new clips in no group",
            "new clips into nowhere".into(),
        ),
    ] {
        let fixture = Fixture::on_this_platform("en", |state| state.pick = pick);
        assert_eq!(fixture.screen().get_title(), title);
        assert_eq!(fixture.frame.get_hint(), hint);
        fixture.button(&format!("{enter}, Enter"));
        fixture.press(Key::Return);
        // Either the next step, or what the app was asked for.
        let calls = fixture.calls().join("");
        let after = fixture.screen().get_title();
        assert_eq!(if calls.is_empty() { &after } else { &*calls }, then);
    }
}

#[test]
fn a_group_only_goes_where_it_may() {
    i_slint_backend_testing::init_no_event_loop();
    for (moved, places) in [
        (1, &["D", "E", "b"][..]),
        // Not where it is, and not beside one of the same name.
        (2, &["Top level", "D", "b"]),
    ] {
        let fixture = Fixture::on_this_platform("en", |state| {
            state.pick = Pick::MoveInto(moved);
            state.groups = vec![
                group(1, 0, "A", 1),
                group(2, 1, "B", 1),
                group(3, 2, "C", 1),
                group(4, 0, "D", 1),
                group(5, 0, "E", 1),
                group(6, 5, "b", 1),
            ];
        });
        let rows = fixture.rows();
        let labels: Vec<_> = rows.iter().map(|row| row.label.as_str()).collect();
        assert_eq!(labels, places);
    }
}

#[test]
fn groups_are_changed_with_the_mouse() {
    let fixture = Fixture::new();
    fixture.resize(720.0, 600.0);
    fixture.click_row("9");
    assert_eq!(fixture.marked(), "9");

    fixture.click(&fixture.button("Rename group, F2"));
    assert_eq!(fixture.screen().get_step(), GroupStep::Name);
    fixture.write("Cooking");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["renamed 9 to Cooking"]);
    assert_eq!(fixture.marked(), "9");

    fixture.click(&fixture.button("Move group"));
    let title = format!("Move “{}” into", isolated("Cooking"));
    assert_eq!(fixture.screen().get_title(), title);
    // A group has no place in itself.
    let ids: Vec<_> = fixture.rows().iter().map(|row| row.id.clone()).collect();
    assert!(!ids.contains(&"9".into()) && !ids.contains(&"10".into()));
    fixture.click_row("8");
    fixture.click(&fixture.button("Move it here, Enter"));
    assert_eq!(fixture.calls(), ["group 9 into 8"]);
    assert_eq!(fixture.screen().get_title(), "Open a group");
    assert_eq!((fixture.marked(), fixture.row(9).depth), ("9".into(), 1));

    fixture.click(&fixture.button("Move group"));
    fixture.press(Key::Home);
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["group 9 into nowhere"]);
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

    // What was refused stays, and the field has the focus again to put it right.
    fixture.click(&fixture.button("Rename group, F2"));
    fixture.write("recipes");
    fixture.click(&fixture.button("Rename"));
    assert_eq!(fixture.screen().get_step(), GroupStep::Name);
    let refusal = fixture.part(AccessibleRole::Text, &fixture.screen().get_refusal());
    let live = refusal.accessible_live_region();
    assert_eq!(live, Some(AccessibleLiveness::Polite));
    assert_eq!(fixture.typed_name(), "recipes");
    assert_eq!(fixture.described(), "Name");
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
    // Starts on the group that was marked, so that Enter is enough.
    assert_eq!(fixture.marked(), "9");
    assert_eq!(fixture.rows()[0].label, "Top level");
    fixture.press(Key::Return);
    assert_eq!(fixture.screen().get_step(), GroupStep::Name);
    assert_eq!(fixture.screen().get_title(), "Name of the new group");

    // Without a name nothing happens, and the screen says why.
    fixture.press(Key::Return);
    assert!(fixture.calls().is_empty());
    assert_eq!(fixture.screen().get_step(), GroupStep::Name);
    fixture.part(AccessibleRole::Text, "A group needs a name. Type one.");
    fixture.type_text("Baking");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["made Baking in Some(9)"]);
    assert_eq!(fixture.marked(), "14");
    assert!(fixture.frame.get_searching());
}

#[test]
fn the_first_group_goes_straight_to_its_name() {
    let fixture = Fixture::with(|state| {
        state.groups.clear();
        state.pick = Pick::NewParent;
    });
    assert_eq!(fixture.screen().get_step(), GroupStep::Name);
    assert_eq!(fixture.described(), "Name");
    fixture.type_text("Work");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["made Work in None"]);
    assert_eq!(fixture.marked(), "1");
    assert!(fixture.frame.get_searching());
}

#[test]
fn a_name_is_changed_and_can_be_refused() {
    let fixture = Fixture::new();
    fixture.go_to(12);
    fixture.press(Key::F2);
    assert_eq!(fixture.typed_name(), "Trip to Lisbon");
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
    assert_eq!(fixture.typed_name(), "Recipes");
    // Every Enter gets an answer, also after Esc took the refusal away.
    fixture.press(Key::Escape);
    fixture.press(Key::Return);
    fixture.part(AccessibleRole::Text, &refusal);
    assert_eq!(fixture.screen().get_step(), GroupStep::Name);
    fixture.press(Key::Escape);
    assert_eq!(fixture.screen().get_step(), GroupStep::Pick);
    assert!(fixture.calls().is_empty());
    assert_eq!(fixture.row(12).label, "Trip to Lisbon");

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
fn a_name_is_only_taken_with_enter_or_the_button() {
    let fixture = Fixture::new();
    fixture.go_to(12);
    fixture.press(Key::F2);
    fixture.write("Lisbon in May");
    for button in ["Back", "Rename"] {
        fixture.press(Key::Tab);
        assert_eq!(fixture.described(), button);
        assert_eq!(fixture.screen().get_step(), GroupStep::Name);
        assert!(fixture.calls().is_empty());
        assert_eq!(fixture.typed_name(), "Lisbon in May");
    }
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["renamed 12 to Lisbon in May"]);

    fixture.press(Key::F2);
    fixture.write("Porto");
    fixture.press(Key::Tab);
    fixture.press(Key::Return);
    assert_eq!(fixture.screen().get_step(), GroupStep::Pick);
    assert!(fixture.calls().is_empty());
    assert_eq!(fixture.row(12).label, "Lisbon in May");

    // Half of a name makes no group, and Enter in the field still takes it.
    fixture.tab_to("New group");
    fixture.press(Key::Return);
    fixture.press(Key::Return);
    fixture.type_text("Bak");
    fixture.press(Key::Tab);
    assert!(fixture.calls().is_empty());
    assert_eq!(fixture.typed_name(), "Bak");
    fixture.press(Key::Backtab);
    assert_eq!(fixture.described(), "Name");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["made Bak in Some(12)"]);
}

#[test]
fn deleting_asks_about_the_clips_and_keeps_them_first() {
    let fixture = Fixture::new();
    fixture.go_to(2);
    fixture.press(Key::Delete);
    let title = format!("Delete group “{}”", isolated("Clients"));
    assert_eq!(fixture.screen().get_title(), title);
    let path = format!("{}{BETWEEN}{}", isolated("Work"), isolated("Clients"));
    let question = fixture.question();
    assert_eq!(
        question,
        [
            format!("Delete the group “{path}”?"),
            "It holds 36 clips.".into(),
            "The 4 groups inside it are deleted too.".into(),
        ]
    );
    // The focus is on an answer, so this is how the question itself is read out.
    for sentence in &question {
        let shown = fixture.part(AccessibleRole::Text, sentence);
        let live = shown.accessible_live_region();
        assert_eq!(live, Some(AccessibleLiveness::Polite));
    }
    let does = |button: &str| fixture.button(button).accessible_description().unwrap();
    assert_eq!(
        does("Keep the clips"),
        "They are marked Keep, and the groups are gone for good."
    );
    assert_eq!(
        does("Delete the clips too"),
        "You can undo all of it for 10 minutes or until Hoardling quits."
    );
    assert_eq!(fixture.described(), "Keep the clips");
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
    // The group around it is marked now, and after one at the top the next one there.
    assert_eq!(fixture.marked(), "1");
    fixture.go_to(8);
    fixture.press(Key::Delete);
    fixture.press(Key::Tab);
    assert_eq!(fixture.described(), "Delete the clips too");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["deleted 8, clips true"]);
    assert_eq!(fixture.marked(), "12");
}

#[test]
fn one_clip_and_one_group_are_asked_about_in_the_singular() {
    let fixture = Fixture::with(|state| {
        state.groups = vec![
            group(1, 0, "Work", 0),
            group(2, 1, "Bills", 1),
            group(3, 0, "Trips", 5),
        ];
    });
    fixture.press(Key::Delete);
    let question = fixture.question();
    assert_eq!(
        question[1..],
        ["It holds 1 clip.", "The group inside it is deleted too."]
    );
    fixture.button("Delete the clip too");
    let keep = fixture.button("Keep the clip");
    assert_eq!(
        keep.accessible_description().unwrap(),
        "It is marked Keep, and the groups are gone for good."
    );
    fixture.press(Key::Escape);
    fixture.go_to(3);
    fixture.press(Key::Delete);
    assert_eq!(fixture.question().len(), 2);
    let keep = fixture.button("Keep the clips");
    assert_eq!(
        keep.accessible_description().unwrap(),
        "They are marked Keep, and the group is gone for good."
    );
}

#[test]
fn a_group_without_clips_is_deleted_at_once() {
    let fixture = Fixture::with(|state| {
        state.groups = vec![
            group(1, 0, "Old", 0),
            group(2, 1, "Older", 0),
            group(3, 0, "Unused", 0),
            group(4, 0, "Trips", 5),
        ];
    });
    fixture.press(Key::Delete);
    // Deleted with its clips, of which it has none, because only that can be undone.
    assert_eq!(fixture.calls(), ["deleted 1, clips true"]);
    assert_eq!(fixture.screen().get_step(), GroupStep::Pick);
    // The next one took its place. Nobody has read yet that it did.
    assert_eq!(fixture.marked(), "3");
    fixture.press_at_once(Key::Delete);
    fixture.press_at_once(Key::Return);
    assert!(fixture.calls().is_empty());
    fixture.press(Key::Delete);
    assert_eq!(fixture.calls(), ["deleted 3, clips true"]);
}

/// Goes through the places where the second click of a double click on "Delete group" can land.
fn double_click_on_delete(language: &str, widths: &[f32], ids: &[i64]) {
    let twice = |fixture: &Fixture, width: f32| {
        fixture.resize(width, 440.0);
        let delete = help::entry("delete-group").unwrap();
        let line = format!("{}, Delete", fixture.now().lang.label(delete));
        for &id in ids {
            fixture.go_to(id);
            let line = fixture.button(&line);
            let end = area_of(&line).y + area_of(&line).height;
            assert!(end < 408.0, "{id} at {width}: {end}");
            let at = fixture.point_on(&line);
            wait(PAUSE);
            fixture.click_at(at);
            assert_eq!(fixture.screen().get_step(), GroupStep::Ask);
            fixture.click_at(at);
            assert_eq!(fixture.calls(), [""; 0], "{id} at {width}");
            assert_eq!(fixture.screen().get_step(), GroupStep::Ask);
            // Nor does it get ready to answer when the pause is over.
            let keep = fixture.screen().get_keep_clips().label.to_string();
            assert_eq!(fixture.described(), keep, "{id} at {width}");
            fixture.press_at_once(Key::Escape);
            assert_eq!(fixture.screen().get_step(), GroupStep::Pick);
        }
    };
    let fixture = Fixture::on_this_platform(language, |_| ());
    for width in widths {
        twice(&fixture, *width);
    }
    let longer = |state: &mut State| {
        for group in &mut state.groups {
            group.name = format!("{} about the roof and the heating", group.name);
        }
    };
    twice(&Fixture::on_this_platform(language, longer), 720.0);
}

#[test]
fn a_double_click_on_delete_only_asks() {
    i_slint_backend_testing::init_no_event_loop();
    for language in ["en", "de"] {
        double_click_on_delete(language, &[480.0, 580.0, 680.0], &[13, 2, 6]);
    }
}

#[test]
#[ignore = "takes minutes, and only shows more places of the same"]
fn a_double_click_on_delete_only_asks_at_every_width() {
    i_slint_backend_testing::init_no_event_loop();
    let widths: Vec<f32> = (480..=960).step_by(20).map(|width| width as f32).collect();
    let ids: Vec<i64> = some_groups().iter().map(|group| group.id).collect();
    for language in ["en", "de"] {
        double_click_on_delete(language, &widths, &ids);
    }
}

/// Does everything that leads to another step, and does it twice.
fn nothing_reaches_the_next_step(twice: &dyn Fn(&Fixture, &str)) {
    let fixture = Fixture::new();
    let is_at = |step: GroupStep, title: &str, calls: &[&str]| {
        assert_eq!(fixture.calls(), calls, "{title}");
        assert!(fixture.screen().get_step() == step, "{title}");
        let shown = fixture.screen().get_title();
        assert!(shown.starts_with(title), "{shown}, not {title}");
    };
    let start = || {
        show(&fixture.frame, &fixture.state, Pick::Open, Some(12));
        wait(1);
    };
    start();
    twice(&fixture, "New group");
    is_at(GroupStep::Pick, "Where should the new", &[]);
    fixture.press(Key::Return);
    fixture.type_text("Porto");
    twice(&fixture, "Make the group");
    is_at(GroupStep::Pick, "Open a group", &["made Porto in Some(12)"]);

    start();
    twice(&fixture, "Move group");
    is_at(GroupStep::Pick, "Move “", &[]);
    fixture.go_to(9);
    twice(&fixture, "Move it here, Enter");
    is_at(GroupStep::Pick, "Open a group", &["group 12 into 9"]);

    start();
    twice(&fixture, "Rename group, F2");
    is_at(GroupStep::Name, "New name", &[]);
    fixture.write("Lisbon");
    twice(&fixture, "Back");
    is_at(GroupStep::Pick, "Open a group", &[]);
    fixture.press(Key::F2);
    fixture.write("Lisbon");
    twice(&fixture, "Rename");
    is_at(GroupStep::Pick, "Open a group", &["renamed 12 to Lisbon"]);

    twice(&fixture, "Delete group, Delete");
    is_at(GroupStep::Ask, "Delete group", &[]);
    twice(&fixture, "Back");
    is_at(GroupStep::Pick, "Open a group", &[]);
    fixture.press(Key::Delete);
    twice(&fixture, "Keep the clips");
    is_at(
        GroupStep::Pick,
        "Open a group",
        &["deleted 12, clips false"],
    );
    fixture.go_to(9);
    fixture.press(Key::Delete);
    twice(&fixture, "Delete the clips too");
    is_at(GroupStep::Pick, "Open a group", &["deleted 9, clips true"]);
}

#[test]
fn a_second_click_does_nothing_in_the_step_after_it() {
    nothing_reaches_the_next_step(&|fixture, label| {
        let at = fixture.point_on(&fixture.button(label));
        wait(PAUSE);
        fixture.click_at(at);
        fixture.click_at(at);
    });
}

#[test]
fn a_second_enter_does_nothing_in_the_step_after_it() {
    nothing_reaches_the_next_step(&|fixture, label| {
        fixture.tab_to(label.split(", ").next().unwrap());
        fixture.press(Key::Return);
        fixture.press_at_once(Key::Return);
    });
}

#[test]
fn a_second_space_does_nothing_in_the_step_after_it() {
    nothing_reaches_the_next_step(&|fixture, label| {
        fixture.tab_to(label.split(", ").next().unwrap());
        fixture.press(" ");
        fixture.press_at_once(" ");
        // In the search field it is only a letter.
        if fixture.frame.get_searching() {
            fixture.press_at_once(Key::Backspace);
        }
    });
}

#[test]
fn the_screen_does_nothing_for_half_a_second_after_it_opens() {
    // The Enter may still be for the list of commands that it was opened from.
    let fixture = Fixture::with(|state| state.pick = Pick::MoveClips(3));
    fixture.press_at_once(Key::Return);
    assert!(fixture.calls().is_empty());
    wait(PAUSE);
    fixture.press_at_once(Key::Return);
    assert_eq!(fixture.calls(), ["clips into 13"]);
}

#[test]
fn a_screen_reader_acts_like_a_key() {
    let fixture = Fixture::new();
    fixture.go_to(8);
    let act = |label: &str| {
        fixture.button(label).invoke_accessible_default_action();
        wait(1);
    };
    // The focus stays in the field for it.
    fixture.press(Key::F2);
    fixture.write("Answers");
    act("Rename");
    assert_eq!(fixture.calls(), ["renamed 8 to Answers"]);
    wait(PAUSE);
    act("Delete group, Delete");
    act("Keep the clips");
    act("Delete the clips too");
    assert!(fixture.calls().is_empty());
    wait(PAUSE);
    act("Keep the clips");
    assert_eq!(fixture.calls(), ["deleted 8, clips false"]);
}

#[test]
fn only_what_acts_waits_in_the_pause() {
    let fixture = Fixture::new();
    fixture.go_to(9);
    fixture.tab_to("Move group");
    fixture.press(Key::Return);
    fixture.press_at_once(Key::DownArrow);
    assert_eq!(fixture.marked(), "8");
    fixture.type_text("wo");
    assert_eq!(fixture.marked(), "1");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["group 9 into 1"]);

    fixture.press(Key::Delete);
    // Nothing looks as if it could not be used.
    let answer = |label: &str| fixture.button(label).accessible_enabled();
    assert_eq!(answer("Keep the clips"), Some(true));
    assert_eq!(answer("Delete the clips too"), Some(true));
    fixture.press_at_once(Key::Tab);
    assert_eq!(fixture.described(), "Delete the clips too");
    fixture.press_at_once(Key::Escape);
    assert_eq!(fixture.screen().get_step(), GroupStep::Pick);

    fixture.press(Key::Delete);
    wait(480);
    fixture.press_at_once(Key::Return);
    assert!(fixture.calls().is_empty());
    wait(20);
    fixture.press_at_once(Key::Return);
    assert_eq!(fixture.calls(), ["deleted 9, clips false"]);

    // A space in a name is a letter.
    fixture.press(Key::F2);
    fixture.type_text(" 2");
    assert!(fixture.typed_name().ends_with(" 2"));
}

/// Typing and the arrow keys only make sense for what stands there now. None of these takes as long as
/// the pause.
#[test]
fn whoever_goes_on_with_the_new_step_does_not_wait() {
    // Clips go into a group by a part of its name.
    let fixture = Fixture::with(|state| state.pick = Pick::MoveClips(3));
    fixture.type_text("cli");
    fixture.press_at_once(Key::Return);
    assert_eq!(fixture.calls(), ["clips into 2"]);

    show(&fixture.frame, &fixture.state, Pick::Open, Some(8));
    wait(1);
    fixture.press(Key::F2);
    fixture.type_text(" 2");
    fixture.press_at_once(Key::Return);
    assert_eq!(fixture.calls(), ["renamed 8 to Replies 2"]);

    // Out of a question and on to the next group.
    fixture.press(Key::Delete);
    fixture.press_at_once(Key::Escape);
    fixture.press_at_once(Key::DownArrow);
    fixture.press_at_once(Key::Return);
    assert_eq!(fixture.calls(), ["open 12"]);

    // One name after the other. What is typed for the second one is not to become a new group.
    fixture.press(Key::F2);
    fixture.write("Lisbon");
    fixture.press_at_once(Key::Return);
    fixture.press_at_once(Key::DownArrow);
    fixture.press_at_once(Key::F2);
    fixture.write("Porto 2027");
    fixture.press_at_once(Key::Return);
    let renamed = ["renamed 12 to Lisbon", "renamed 1 to Porto 2027"];
    assert_eq!(fixture.calls(), renamed);
    assert_eq!(fixture.frame.get_query(), "");
}

#[test]
fn a_held_key_or_tab_does_not_end_the_pause() {
    let fixture = Fixture::new();
    fixture.go_to(9);
    fixture.tab_to("Move group");
    fixture.press(Key::Return);
    // It was held down since the step before.
    let text: SharedString = Key::DownArrow.into();
    fixture.send(WindowEvent::KeyPressRepeated { text });
    assert_eq!(fixture.marked(), "8");
    fixture.press_at_once(Key::Return);
    assert!(fixture.calls().is_empty());

    fixture.press(Key::Escape);
    show(&fixture.frame, &fixture.state, Pick::Open, Some(9));
    wait(1);
    fixture.press(Key::F2);
    let text: SharedString = Key::F2.into();
    fixture.send(WindowEvent::KeyPressRepeated { text });
    fixture.press_at_once(Key::Tab);
    assert_eq!(fixture.described(), "Back");
    fixture.press_at_once(Key::Return);
    assert_eq!(fixture.screen().get_step(), GroupStep::Name);
}

/// Every step has the whole pause, also one that comes in the middle of another pause.
#[test]
fn the_pause_starts_anew_with_every_step() {
    let fixture = Fixture::new();
    fixture.go_to(8);
    fixture.press(Key::Delete);
    wait(300);
    fixture.press_at_once(Key::Escape);
    wait(300);
    fixture.press_at_once(Key::Return);
    assert!(fixture.calls().is_empty());
    wait(200);
    fixture.press_at_once(Key::Return);
    assert_eq!(fixture.calls(), ["open 8"]);
}

#[test]
fn the_pause_is_as_long_as_a_double_click_may_take() {
    let fixture = Fixture::new();
    fixture.screen().set_pause(900);
    wait(900);
    fixture.go_to(8);
    fixture.press_at_once(Key::Delete);
    let at = fixture.point_on(&fixture.button("Delete the clips too"));
    wait(600);
    fixture.click_at(at);
    assert!(fixture.calls().is_empty());
    wait(300);
    fixture.click_at(at);
    assert_eq!(fixture.calls(), ["deleted 8, clips true"]);
}

/// The step has not changed yet when the second one comes.
#[test]
fn a_second_click_or_enter_asks_a_slow_store_nothing() {
    let fixture = Fixture::with(|state| state.jobs = Some(Vec::new()));
    let enter_twice = || {
        fixture.press(Key::Return);
        wait(100);
        fixture.press_at_once(Key::Return);
        assert_eq!(fixture.store_answers(), 1);
    };
    let click_twice = |label: &str| {
        let at = fixture.point_on(&fixture.button(label));
        wait(PAUSE);
        fixture.click_at(at);
        wait(100);
        fixture.click_at(at);
        assert_eq!(fixture.store_answers(), 1, "{label}");
    };
    fixture.go_to(8);
    fixture.tab_to("Delete group");
    enter_twice();
    assert_eq!(fixture.screen().get_step(), GroupStep::Ask);
    assert!(fixture.calls().is_empty());
    click_twice("Keep the clips");
    assert_eq!(fixture.calls(), ["deleted 8, clips false"]);
    // Nothing says that the group is gone, which the second answer would have found.
    assert_eq!(fixture.screen().get_notice(), "");

    fixture.go_to(9);
    click_twice("Move group");
    fixture.go_to(1);
    enter_twice();
    assert_eq!(fixture.calls(), ["group 9 into 1"]);
    assert_eq!(fixture.screen().get_notice(), "");
}

#[test]
fn a_click_that_began_in_the_pause_does_nothing_after_it() {
    let fixture = Fixture::new();
    let button = PointerEventButton::Left;
    let slow_click = |position: LogicalPosition| {
        fixture.send(WindowEvent::PointerMoved { position });
        fixture.send(WindowEvent::PointerPressed { position, button });
        wait(PAUSE);
        // No hand keeps still for so long.
        let position = LogicalPosition::new(position.x + 1.0, position.y);
        fixture.send(WindowEvent::PointerMoved { position });
        fixture.send(WindowEvent::PointerReleased { position, button });
        wait(10);
    };
    fixture.go_to(8);
    fixture.press(Key::Delete);
    let position = fixture.point_on(&fixture.button("Delete the clips too"));
    slow_click(position);
    assert!(fixture.calls().is_empty());
    assert_eq!(fixture.described(), "Keep the clips");
    fixture.press(Key::Escape);

    // The lines begin a little further left than the answers.
    let line = area_of(&fixture.button("New group"));
    slow_click(LogicalPosition::new(line.x + 2.0, line.y + 14.0));
    assert_eq!(fixture.screen().get_title(), "Open a group");

    fixture.press(Key::Delete);
    fixture.click(&fixture.button("Delete the clips too"));
    assert_eq!(fixture.calls(), ["deleted 8, clips true"]);
}

#[test]
fn a_question_that_does_not_hold_any_more_is_asked_again() {
    let fixture = Fixture::new();
    fixture.resize(480.0, 260.0);
    fixture.go_to(8);
    fixture.press(Key::Delete);
    fixture.press(Key::Tab);
    // Another computer put a clip into it.
    fixture.change(|groups| groups[3].clips += 1);
    fixture.press(Key::Return);
    assert!(fixture.calls().is_empty());
    assert_eq!(fixture.question()[1], "It holds 32 clips.");
    assert_eq!(fixture.described(), "Keep the clips");
    wait(10);
    let keep = area_of(&fixture.button("Keep the clips"));
    assert!(keep.y > 49.0 && keep.y + 28.0 <= 260.0 - 33.0, "{keep:?}");
    // The second Enter was still for the first question.
    fixture.press_at_once(Key::Return);
    assert!(fixture.calls().is_empty());
    fixture.press(Key::Tab);
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["deleted 8, clips true"]);
}

#[test]
fn an_answer_is_for_the_group_that_the_question_names() {
    let fixture = Fixture::new();
    fixture.go_to(12);
    fixture.press(Key::Delete);
    fixture.go_to(8);
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["deleted 12, clips false"]);
}

#[test]
fn a_click_into_the_search_field_leaves_a_name_and_a_question() {
    let fixture = Fixture::new();
    for key in [Key::Delete, Key::F2] {
        fixture.go_to(12);
        fixture.press(key);
        assert!(fixture.screen().get_step() != GroupStep::Pick);
        fixture.click(&fixture.by_id("Frame::input")[0]);
        assert_eq!(fixture.screen().get_step(), GroupStep::Pick);
        assert!(fixture.frame.get_searching());
        fixture.type_text("inv");
        assert_eq!(fixture.marked(), "7");
        assert_eq!(fixture.screen().get_title(), "Open a group");
        fixture.press(Key::Return);
        assert_eq!(fixture.calls(), ["open 7"]);
        for _ in 0..3 {
            fixture.press(Key::Backspace);
        }
    }
    // Tab gets there too. The question ends with the first letter.
    fixture.go_to(12);
    fixture.press(Key::Delete);
    while !fixture.frame.get_searching() {
        fixture.press(Key::Tab);
    }
    assert_eq!(fixture.screen().get_step(), GroupStep::Ask);
    fixture.type_text("i");
    assert_eq!(fixture.screen().get_step(), GroupStep::Pick);
    assert_eq!(fixture.screen().get_title(), "Open a group");
}

#[test]
fn a_step_ends_when_its_group_is_gone() {
    let fixture = Fixture::new();
    let gone = "That group is not there any more. Choose another one.";
    for (id, key) in [(12, Key::Delete), (8, Key::F2)] {
        fixture.go_to(id);
        fixture.press(key);
        fixture.change(|groups| groups.retain(|group| group.id != id));
        assert_eq!(fixture.screen().get_step(), GroupStep::Pick);
        fixture.part(AccessibleRole::Text, gone);
        fixture.press_at_once(Key::Return);
        assert!(fixture.calls().is_empty());
        assert!(fixture.frame.get_searching());
    }
    // It was only found out with the answer.
    fixture.go_to(9);
    fixture.press(Key::Delete);
    fixture.state.borrow_mut().groups.drain(1..3);
    fixture.press(Key::Return);
    assert!(fixture.calls().is_empty());
    assert_eq!(fixture.screen().get_step(), GroupStep::Pick);
    fixture.part(AccessibleRole::Text, gone);

    // So does a list of places for a group.
    fixture.go_to(13);
    fixture.tab_to("Move group");
    fixture.press(Key::Return);
    fixture.change(|groups| groups.retain(|group| group.id != 13));
    assert_eq!(fixture.screen().get_title(), "Open a group");
    fixture.part(AccessibleRole::Text, gone);
}

#[test]
fn a_refusal_stands_above_the_list_until_the_next_key() {
    let fixture = Fixture::with(|state| {
        state.groups = vec![group(1, 0, "Only", 3)];
        state.pick = Pick::MoveWhich;
    });
    let before = area_of(&fixture.selected());
    fixture.press(Key::Return);
    assert_eq!(fixture.screen().get_title(), "Move which group?");
    let why = format!(
        "There is nowhere to move “{}” to. Make a new group, or rename the one with the same name.",
        isolated("Only")
    );
    let shown = fixture.part(AccessibleRole::Text, &why);
    let live = shown.accessible_live_region();
    assert_eq!(live, Some(AccessibleLiveness::Polite));
    // Where the names stand, and nothing lies under it.
    let place = area_of(&shown);
    assert_eq!(place.x, 56.0);
    let list = area_of(&fixture.selected());
    assert!(list.y > before.y && list.y >= place.y + place.height);
    let title = fixture.part(AccessibleRole::Text, "Move which group?");
    assert!(area_of(&title).y >= place.y + place.height);
    fixture.press(Key::Home);
    assert_eq!(fixture.screen().get_notice(), "");
    assert_eq!(area_of(&fixture.selected()).y, before.y);

    // A typed name can be too long too.
    show(&fixture.frame, &fixture.state, Pick::MoveClips(2), None);
    fixture.type_text(&"a".repeat(101));
    fixture.press(Key::Return);
    assert!(fixture.calls().is_empty());
    let why = "That name is too long. Use at most 100 characters.";
    fixture.part(AccessibleRole::Text, why);
    fixture.type_text("a");
    assert_eq!(fixture.screen().get_notice(), "");
    fixture.press(Key::Return);
    fixture.part(AccessibleRole::Text, why);
    show(&fixture.frame, &fixture.state, Pick::Open, None);
    assert_eq!(fixture.screen().get_notice(), "");
}

#[test]
fn a_click_leaves_a_refusal_so_that_no_row_moves_under_it() {
    let fixture = Fixture::new();
    fixture.screen().set_notice("Why not.".into());
    wait(1);
    let rows = fixture.rows();
    let row = rows.iter().position(|row| row.id == "12").unwrap();
    let at = fixture.point_on(&fixture.built()[row]);
    wait(PAUSE);
    fixture.click_at(at);
    assert_eq!(fixture.marked(), "12");
    assert_eq!(fixture.screen().get_notice(), "Why not.");
    fixture.click_at(at);
    assert_eq!(fixture.calls(), ["open 12"]);
    assert_eq!(fixture.screen().get_notice(), "");
}

#[test]
fn a_list_of_no_groups_is_refused() {
    let fixture = Fixture::with(|state| {
        state.groups.clear();
        state.pick = Pick::Delete;
    });
    let why = "There is no group yet. Make a group first.";
    fixture.part(AccessibleRole::Text, why);
    fixture.type_text("Work");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["open new Work"]);
}

#[test]
fn a_held_key_acts_once() {
    let fixture = Fixture::with(|state| {
        for id in 20..26 {
            state.groups.push(group(id, 0, &format!("Empty {id}"), 0));
        }
    });
    let hold = |key: Key| {
        wait(PAUSE);
        let text: SharedString = key.into();
        fixture.send(WindowEvent::KeyPressed { text: text.clone() });
        // Longer than the pause.
        for _ in 0..3 {
            wait(PAUSE);
            fixture.send(WindowEvent::KeyPressRepeated { text: text.clone() });
        }
        fixture.send(WindowEvent::KeyReleased { text });
    };
    fixture.go_to(2);
    hold(Key::Return);
    assert_eq!(fixture.calls(), ["open 2"]);
    fixture.go_to(20);
    hold(Key::Delete);
    assert_eq!(fixture.calls(), ["deleted 20, clips true"]);
    fixture.go_to(2);
    for command in ["new-group", "rename-group", "move-group", "delete-group"] {
        assert!(fixture.screen().invoke_run(command.into(), true));
        assert_eq!(fixture.screen().get_step(), GroupStep::Pick);
        assert_eq!(fixture.screen().get_title(), "Open a group");
    }
    // It opens the question, and does not answer it as well.
    fixture.tab_to("Delete group");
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
    assert_eq!(fixture.selected().accessible_label().unwrap(), "Replies");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["open 8"]);

    // The same while a line on the right has the focus, which keeps it.
    fixture.tab_to("Rename group");
    fixture.change(|groups| groups.insert(0, group(51, 0, "Allotment", 1)));
    assert_eq!(fixture.described(), "Rename group");
    assert!(!fixture.frame.get_searching());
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
    fixture.press_at_once(Key::Return);
    fixture.press_at_once(Key::Delete);
    assert!(fixture.calls().is_empty());
    assert_eq!(fixture.screen().get_step(), GroupStep::Pick);
}

#[test]
fn a_click_in_the_list_gives_the_keys_back_to_it() {
    let fixture = Fixture::with(|state| state.open = Some(2));
    fixture.resize(720.0, 600.0);
    fixture.tab_to("New group");
    // This one has no such line.
    fixture.click_row("nowhere");
    assert!(fixture.frame.get_searching());
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["open nowhere"]);
    // These two have the same lines.
    fixture.click_row("8");
    fixture.tab_to("Rename group");
    fixture.click_row("12");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["open 12"]);
    // Nothing changes with a click on the marked one, and the keys go back all the same.
    fixture.tab_to("Rename group");
    fixture.click_row("12");
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), ["open 12"]);

    // The group is gone, and with the last one all the lines.
    fixture.tab_to("Rename group");
    fixture.change(|groups| groups.retain(|group| group.id != 12));
    assert!(fixture.frame.get_searching());
    fixture.tab_to("Rename group");
    fixture.change(|groups| groups.clear());
    fixture.type_text("Work");
    assert_eq!(fixture.frame.get_query(), "Work");
}

#[test]
fn the_mark_is_in_view_wherever_it_goes_by_itself() {
    let fixture = Fixture::with(|state| state.groups = many_groups());
    let scroll = |by: f32| {
        fixture.send(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(100.0, 200.0),
            delta_x: 0.0,
            delta_y: by,
        });
    };
    let in_view = || {
        let row = area_of(&fixture.selected());
        assert!(row.y >= 49.0 && row.y + row.height <= 408.0, "{row:?}");
    };
    // The list of places opens on "Top level", far above what was clicked.
    scroll(-4000.0);
    fixture.click(&fixture.built()[5]);
    fixture.click(&fixture.button("Move group"));
    assert_eq!(fixture.marked(), "nowhere");
    in_view();

    // The group around the deleted one is marked, which was scrolled away.
    show(&fixture.frame, &fixture.state, Pick::Open, None);
    scroll(-4000.0);
    let id = |row: &ElementHandle| {
        let label = row.accessible_label().unwrap();
        let name = label.split(", ").next().unwrap().to_string();
        name.trim_start_matches("Project ").parse::<i64>().unwrap()
    };
    let is_well_in_view = |row: &ElementHandle| (100.0..250.0).contains(&area_of(row).y);
    let last = (0..10).find_map(|_| {
        scroll(-90.0);
        let mut rows = fixture.built().into_iter();
        rows.find(|row| id(row) % 10 == 0 && is_well_in_view(row))
    });
    let last = last.unwrap();
    fixture.click(&last);
    let last = id(&last);
    scroll(-900.0);
    fixture.press(Key::Delete);
    fixture.press(Key::Return);
    assert_eq!(fixture.calls(), [format!("deleted {last}, clips false")]);
    assert_eq!(fixture.marked(), (last - 1).to_string());
    in_view();
}

#[test]
fn a_click_leaves_the_list_where_it_is() {
    let fixture = Fixture::with(|state| state.groups = many_groups());
    // The one below it is cut, and would be brought into view by a key.
    let place = |row: &ElementHandle| area_of(row).y;
    let rows = fixture.built();
    let last = rows.iter().rfind(|row| place(row) + 36.0 <= 408.0).unwrap();
    let (label, before) = (last.accessible_label(), place(last));
    assert!(before > 408.0 - 72.0, "{before}");
    fixture.click(last);
    let marked = fixture.selected();
    assert_eq!((marked.accessible_label(), place(&marked)), (label, before));
}

#[test]
fn the_wheel_stops_the_list_from_following_the_mark() {
    let fixture = Fixture::with(|state| state.groups = many_groups());
    fixture.go_to(3);
    fixture.send(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(100.0, 200.0),
        delta_x: 0.0,
        delta_y: -900.0,
    });
    // The marked group stands one row further down now.
    fixture.change(|groups| groups.insert(0, group(400, 0, "Aquarium", 2)));
    assert_eq!(fixture.marked(), "3");
    let marked = |row: &ElementHandle| row.accessible_item_selected() == Some(true);
    assert!(!fixture.built().iter().any(marked));
    // The next key brings it back.
    fixture.press(Key::DownArrow);
    assert_eq!(fixture.marked(), "4");
    fixture.selected();
}

#[test]
fn another_group_is_shown_from_its_top() {
    let fixture = Fixture::new();
    fixture.resize(480.0, 260.0);
    fixture.go_to(7);
    fixture.press(Key::F8);
    assert!(fixture.screen().get_text_y() < 0.0);
    fixture.press(Key::DownArrow);
    assert_eq!(fixture.screen().get_text_y(), 0.0);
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
    let place = format!("in {}", isolated("Work"));
    assert_eq!(fixture.row(2).spoken, format!("Clients, {place}, open"));
    // The text says the rest, and is read out right after it.
    assert_eq!(fixture.row(7).spoken, format!("Invoices, {place}"));
    fixture.go_to(7);
    fixture.part(
        AccessibleRole::Text,
        "1,204 clips\nNew clips go into this group.",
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
fn a_screen_reader_is_told_all_of_it_once() {
    let fixture = Fixture::new();
    let list = fixture.part(AccessibleRole::List, "Groups");
    assert_eq!(list.accessible_item_count(), Some(13));
    fixture.go_to(4);
    let row = fixture.selected();
    let around = ["Work", "Clients", "Hofmann & Söhne"].map(isolated);
    let name = format!("Lease 2027, in {}", around.join(BETWEEN));
    assert_eq!(row.accessible_label().unwrap(), name);
    assert_eq!(row.accessible_item_index(), Some(8));
    let about = row.accessible_description().unwrap();
    assert_eq!(about, "22 clips, 2 groups inside");
    let news = &fixture.by_id("PickList::news")[0];
    assert_eq!(
        news.accessible_live_region(),
        Some(AccessibleLiveness::Polite)
    );
    let said = news.accessible_label().unwrap();
    assert_eq!(said, format!("{name}. {about}"));
    let rename = fixture.button("Rename group, F2");
    let text = help::entry("rename-group").unwrap().text;
    assert_eq!(rename.accessible_description().unwrap(), text);
    wait(PAUSE);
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

/// Every name in a path of six levels has as many letters.
fn long_names(letters: usize) -> impl Fn(&mut State) {
    let name = "Correspondence with the landlord about the roof and the heating ".repeat(4);
    move |state| {
        for group in &mut state.groups {
            if [1, 2, 3, 4, 5, 6].contains(&group.id) {
                group.name = format!("{} {}", name[..letters - 2].trim(), group.id);
            }
        }
    }
}

#[test]
fn names_of_any_length_leave_room_for_the_rest() {
    let fixture = Fixture::with(long_names(200));
    for (width, height) in [(720.0, 440.0), (480.0, 260.0)] {
        fixture.resize(width, height);
        fixture.go_to(6);
        let list = (width * 0.4_f32).round();
        for label in fixture.by_id("Entry::label") {
            let cut = label.accessible_label().unwrap().len() > 100;
            let label = area_of(&label);
            assert!(label.x + label.width <= list - 22.0, "{label:?}");
            // Six levels in, there is still something to read. A short name takes no more than it needs.
            assert!(!cut || label.width > 40.0, "{label:?}");
        }
        for text in ElementHandle::find_by_element_type_name(&fixture.frame, "Paragraph") {
            let text = area_of(&text);
            assert!(text.x + text.width <= width, "{text:?}");
        }
    }
    fixture.resize(720.0, 440.0);
    fixture.press(Key::Delete);
    let last = area_of(&fixture.button("Back"));
    assert!(last.y + last.height < 408.0, "{last:?}");
}

#[test]
fn a_long_path_is_cut_in_front_of_the_group_itself() {
    let fixture = Fixture::with(long_names(40));
    let name = fixture.row(6).label;
    let shown = format!("“\u{2026}{BETWEEN}{}”", isolated(&name));
    fixture.go_to(6);
    fixture.press(Key::F2);
    let title = fixture.screen().get_title();
    assert_eq!(title, format!("New name for {shown}"));
    fixture.press(Key::Escape);
    fixture.press(Key::Delete);
    // The title does not scroll, so it is there however small the window is.
    let title = fixture.screen().get_title();
    assert_eq!(title, format!("Delete group “{}”", isolated(&name)));
    assert_eq!(fixture.question()[0], format!("Delete the group {shown}?"));
    fixture.press(Key::Escape);
    fixture.tab_to("Move group");
    fixture.press(Key::Return);
    let title = fixture.screen().get_title();
    assert_eq!(title, format!("Move {shown} into"));

    // On the right stands all of it.
    show(&fixture.frame, &fixture.state, Pick::Open, Some(6));
    wait(1);
    let place = fixture.row(6).place;
    assert!(place.chars().count() > 200);
    let place = area_of(&fixture.part(AccessibleRole::Text, &place));
    assert!(place.height > 3.5 * 11.0 * 1.2, "{place:?}");
}

#[test]
fn a_name_that_is_too_long_for_a_title_is_cut_in_the_middle() {
    let fixture = Fixture::with(long_names(100));
    for id in [5, 6] {
        fixture.go_to(id);
        fixture.press(Key::Delete);
        let title = fixture.screen().get_title();
        assert!(title.starts_with("Delete group “\u{2068}Correspondence"));
        assert!(title.ends_with(&format!(" {id}\u{2069}”")), "{title}");
        assert!(title.chars().count() < 80, "{title}");
        fixture.press(Key::Escape);
    }
}

#[test]
fn a_small_window_shows_the_answer_in_focus() {
    let fixture = Fixture::with(long_names(200));
    fixture.resize(480.0, 260.0);
    fixture.go_to(2);
    fixture.press(Key::Delete);
    wait(10);
    let keep = area_of(&fixture.button("Keep the clips"));
    assert!(keep.y > 49.0 && keep.y + 28.0 <= 260.0 - 33.0, "{keep:?}");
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
    fixture.tab_to("Delete group");
    let last = area_of(&fixture.button("Delete group, Delete"));
    assert!(last.y > 49.0 && last.y + last.height <= end, "{last:?}");
    // Beside the scroll mark, not under it.
    assert_eq!(last.x + last.width, 480.0 - 12.0);

    fixture.press(Key::Return);
    for answer in ["Keep the clips", "Delete the clips too", "Back"] {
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
/// its ink is below the middle of the line, and every letter reaches above it.
fn ends_with_dots(picture: &[Rgb8Pixel], width: usize, area: Area) -> bool {
    let (left, right) = (area.x as usize, (area.x + area.width) as usize);
    let rows = area.y as usize + 2..(area.y + area.height) as usize - 2;
    let paper = picture[rows.start * width + left];
    let inked: Vec<(usize, usize)> = (left..right)
        .flat_map(|x| rows.clone().map(move |y| (x, y)))
        .filter(|(x, y)| picture[y * width + x] != paper)
        .collect();
    let last = inked.iter().map(|(x, _)| *x).max().unwrap();
    let middle = (area.y + area.height / 2.0) as usize;
    // One dot and the gap before it. In some fonts all three are not much wider than a letter.
    let mut end = inked.iter().filter(|(x, _)| x + 4 > last);
    end.all(|(_, y)| *y > middle)
}

#[test]
fn a_name_that_is_too_long_ends_with_a_mark() {
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Screen(screen.clone()))).unwrap();
    let fixture = Fixture::on_this_platform("en", long_names(200));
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

#[test]
fn a_list_that_goes_on_fades_out() {
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Screen(screen.clone()))).unwrap();
    let fixture = Fixture::on_this_platform("en", |state| state.groups = many_groups());
    screen.set_size(PhysicalSize::new(720, 440));
    fixture
        .frame
        .global::<Theme>()
        .set_wanted(ColorScheme::Light);
    wait(1);
    draw(&screen);
    let picture = draw(&screen);
    // How far the darkest point of the names is from the paper, at a height in the window.
    let ink = |rows: Range<usize>| {
        let paper = picture[rows.start * 720 + 200].r;
        let points = rows.flat_map(|y| (56..200).map(move |x| y * 720 + x));
        points
            .map(|at| paper.abs_diff(picture[at].r))
            .max()
            .unwrap()
    };
    let mut rows = fixture.built().into_iter().map(|row| area_of(&row));
    let cut = rows.rfind(|row| row.y + 8.0 < 407.0).unwrap();
    assert!(cut.y + cut.height > 407.0, "no row is cut: {cut:?}");
    // The letters of a whole row are dark, and of the last one there is only a trace at the edge.
    let (whole, last) = (cut.y as usize - 28, 404..407);
    assert!(ink(whole + 6..whole + 20) > 150);
    assert!(ink(last.clone()) < 60, "{}", ink(last));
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
    let long = long_names(100);
    let lone = |state: &mut State| {
        state.groups = vec![group(1, 0, "Photos from the garden", 12)];
        state.pick = Pick::MoveWhich;
    };
    let deep = |state: &mut State| {
        for (id, name) in [
            (3, "Flat in the old town"),
            (4, "Damage in the bathroom"),
            (5, "Letters to the insurance company"),
            (6, "Photos of the damage in the bathroom"),
        ] {
            let group = state.groups.iter_mut().find(|group| group.id == id);
            group.unwrap().name = name.into();
        }
    };
    let move_it = |fixture: &Fixture| {
        fixture.go_to(6);
        fixture.tab_to("Move group");
        fixture.press(Key::Return);
        wait(PAUSE);
    };
    let states: [Picture; 22] = [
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
        ("delete-small", "en", (480, 260), &nothing, &|fixture| {
            fixture.go_to(2);
            fixture.press(Key::Delete);
        }),
        ("move-into-long", "en", (720, 440), &deep, &move_it),
        ("move-into-long-small", "en", (480, 260), &deep, &move_it),
        ("refused", "en", (720, 440), &lone, &|fixture| {
            fixture.press(Key::Return)
        }),
        ("focus", "en", (720, 440), &nothing, &|fixture| {
            fixture.go_to(12);
            fixture.tab_to("Move group");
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
        ("long", "en", (720, 440), &long, &|fixture| fixture.go_to(4)),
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
