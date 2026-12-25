//! The group commands without their window: the list a person picks from, the steps each command
//! goes through, what it then asks of the store, and what stays chosen afterwards. Only group and
//! list rows are read, never the clips themselves.

use std::collections::{HashMap, HashSet};

use hoardling_core::{ClipId, Error, Group, GroupId, Row as Clip, Store};

/// Longest name for a new or renamed group, in characters. The store has no limit of its own.
pub const MAX_NAME: usize = 100;

/// The answer to "delete the clips too?" when Enter is pressed without choosing.
pub const DELETE_CLIPS_BY_DEFAULT: bool = false;

const BETWEEN: &str = " \u{203a} ";

/// The English sentences, under the keys they get in the `[say]` table of `lang/en.toml`.
pub const TEXTS: &[(&str, &str)] = &[
    ("group-title-open", "Open a group"),
    ("group-title-new-parent", "Where should the new group go?"),
    ("group-title-rename", "Rename which group?"),
    ("group-title-move", "Move which group?"),
    ("group-title-move-into", "Move “{group}” into"),
    ("group-title-delete", "Delete which group?"),
    ("group-title-move-clips.one", "Move {count} clip to a group"),
    (
        "group-title-move-clips.other",
        "Move {count} clips to a group",
    ),
    (
        "group-title-active",
        "Which group should new clips go into?",
    ),
    ("group-title-name", "Name of the new group"),
    ("group-title-new-name", "New name for “{group}”"),
    ("group-all-clips", "All clips"),
    ("group-top", "Top level"),
    ("group-none", "No group"),
    ("group-new", "New group “{name}”"),
    (
        "group-none-yet",
        "There is no group yet. Make a group first.",
    ),
    ("group-no-clip", "No clip is chosen. Choose a clip first."),
    (
        "group-not-grouped",
        "The chosen clips are in no group, so there is nothing to take out.",
    ),
    (
        "group-nowhere",
        "There is nowhere to move “{group}” to. Make another group first.",
    ),
    (
        "group-gone",
        "That group is not there any more. Choose another one.",
    ),
    ("group-name-empty", "A group needs a name. Type one."),
    (
        "group-name-long",
        "That name is too long. Use at most {max} characters.",
    ),
    (
        "group-name-taken",
        "There is already a group called “{name}” in that place. Choose another name.",
    ),
    ("group-footer", "New clips go into “{group}”."),
    (
        "group-active-missing",
        "The group for new clips, “{group}”, does not exist any more. New clips are not put into a group until you choose one.",
    ),
    (
        "group-active-deleted",
        "The group for new clips was deleted. New clips are not put into a group until you choose one.",
    ),
    (
        "group-delete-ask",
        "Delete the group “{group}”? Press Esc to keep it.",
    ),
    (
        "group-delete-inside.one",
        "The group inside it is deleted too.",
    ),
    (
        "group-delete-inside.other",
        "The {count} groups inside it are deleted too.",
    ),
    (
        "group-delete-clips.one",
        "Should its {count} clip be deleted too?",
    ),
    (
        "group-delete-clips.other",
        "Should its {count} clips be deleted too?",
    ),
    (
        "group-delete-no",
        "“No” keeps the clips and marks them Keep, but deleted groups cannot be brought back.",
    ),
    (
        "group-delete-yes",
        "“Yes” deletes the clips too, and you can undo all of it for 10 minutes or until Hoardling quits.",
    ),
];

/// A sentence for a person: what `Lang::say` or `Lang::count` takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Say {
    pub key: &'static str,
    /// Set for a sentence with plural forms.
    pub count: Option<u64>,
    pub values: Vec<(&'static str, String)>,
}

impl Say {
    fn new(key: &'static str) -> Say {
        Say {
            key,
            count: None,
            values: Vec::new(),
        }
    }

    fn with(mut self, name: &'static str, value: impl Into<String>) -> Say {
        self.values.push((name, value.into()));
        self
    }

    fn counted(mut self, count: u64) -> Say {
        self.count = Some(count);
        self
    }

    pub fn english(&self) -> String {
        let key = match self.count {
            Some(1) => format!("{}.one", self.key),
            Some(_) => format!("{}.other", self.key),
            None => self.key.to_string(),
        };
        let found = TEXTS.iter().find(|(other, _)| *other == key);
        let mut text = found.map_or(self.key, |(_, text)| text).to_string();
        if let Some(count) = self.count {
            text = text.replace("{count}", &count.to_string());
        }
        // No sentence has two values, so a name with braces in it is not filled in again.
        for (name, value) in &self.values {
            text = text.replace(&format!("{{{name}}}"), value);
        }
        text
    }
}

/// The group commands. `group-hotkey` is not one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Open,
    New,
    Rename,
    Move,
    Delete,
    MoveTo,
    Leave,
    Active,
}

/// What a row of the list stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// "All clips", "Top level" or "No group", as the list says.
    Nowhere,
    Group(GroupId),
    /// Makes a group of this name.
    New(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Label {
    /// The path of a group.
    Group(String),
    Say(Say),
}

/// One row of the list of groups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub target: Target,
    pub label: Label,
    /// Clips in the group and in the groups inside it, which is what opening it shows.
    pub clips: u64,
    pub open: bool,
    /// New copies go into it.
    pub collects: bool,
}

/// Which list of groups is being picked from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    Open,
    NewParent,
    Rename,
    MoveWhich,
    MoveInto(GroupId),
    Delete,
    MoveClips(Vec<ClipId>),
    Active,
}

/// What a typed name is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Named {
    /// A new group inside this one, or at the top level.
    New(Option<GroupId>),
    Rename(GroupId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Show `Groups::choices` under `Groups::title`, then call `Groups::picked`.
    Pick(Pick),
    /// Ask for a name under `Groups::name_title`, filled with `start`, then call `Groups::named`.
    Name {
        then: Named,
        start: String,
    },
    /// Show the sentences with "No" and "Yes", "No" chosen, then call `answered`. Esc asks nothing.
    Ask {
        question: Vec<Say>,
        id: GroupId,
    },
    Do(Change),
}

/// What happens to a group that was just made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Then {
    Nothing,
    Open,
    MoveClips(Vec<ClipId>),
    Collect,
}

/// What a command finally asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Add {
        parent: Option<GroupId>,
        name: String,
        then: Then,
    },
    Rename {
        id: GroupId,
        name: String,
    },
    MoveGroup {
        id: GroupId,
        parent: Option<GroupId>,
    },
    Delete {
        id: GroupId,
        with_clips: bool,
    },
    SetGroup {
        ids: Vec<ClipId>,
        group: Option<GroupId>,
    },
    /// Nothing for the store: the list shows this group.
    Open(Option<GroupId>),
    /// Nothing for the store: new copies go into this group.
    Collect(Option<GroupId>),
}

impl Change {
    /// Returns the group that was made.
    pub fn apply(&self, store: &mut Store) -> Result<Option<GroupId>, Error> {
        match self {
            Change::Add { parent, name, then } => {
                let id = store.add_group(*parent, name)?;
                if let Then::MoveClips(ids) = then {
                    store.set_group(ids, Some(id))?;
                }
                return Ok(Some(id));
            }
            Change::Rename { id, name } => store.rename_group(*id, name)?,
            Change::MoveGroup { id, parent } => store.move_group(*id, *parent)?,
            Change::Delete { id, with_clips } => store.remove_group(*id, *with_clips)?,
            Change::SetGroup { ids, group } => store.set_group(ids, *group)?,
            Change::Open(_) | Change::Collect(_) => {}
        }
        Ok(None)
    }
}

/// The answer to the question of `Step::Ask`.
pub fn answered(id: GroupId, with_clips: bool) -> Change {
    Change::Delete { id, with_clips }
}

/// For when the group for new clips was deleted while Hoardling runs.
pub fn active_deleted() -> Say {
    Say::new("group-active-deleted")
}

/// Which groups and which clip are chosen. The feature task holds one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Chosen {
    /// The list shows this group.
    pub open: Option<GroupId>,
    /// New copies go into this group.
    pub collects: Option<GroupId>,
    /// The search is filtered to this group. Its query goes by name.
    pub filter: Option<GroupId>,
    /// Highlighted in the list of groups.
    pub group: Option<GroupId>,
    pub clip: Option<ClipId>,
}

struct Node {
    group: Group,
    /// Where the groups inside it end. They follow it in the list.
    end: usize,
    total: u64,
    name: String,
    path: String,
    /// The names of the path, folded.
    parts: Vec<String>,
}

/// The groups as `Store::groups` gave them. Make a new one after every change.
pub struct Groups {
    nodes: Vec<Node>,
    at: HashMap<GroupId, usize>,
}

impl Groups {
    /// `groups` has every group right before the groups inside it.
    pub fn new(groups: Vec<Group>) -> Groups {
        let mut nodes: Vec<Node> = Vec::with_capacity(groups.len());
        let mut at = HashMap::with_capacity(groups.len());
        for group in groups {
            let name = one_line(&group.name);
            let (mut path, mut parts) = (name.clone(), Vec::new());
            if let Some(&parent) = group.parent.as_ref().and_then(|p| at.get(p)) {
                let parent: &Node = &nodes[parent];
                path = format!("{}{BETWEEN}{name}", parent.path);
                parts = parent.parts.clone();
            }
            parts.push(fold(&name));
            at.insert(group.id, nodes.len());
            nodes.push(Node {
                end: nodes.len() + 1,
                total: u64::from(group.clips),
                group,
                name,
                path,
                parts,
            });
        }
        // Backwards, so that a group is complete before it is added to its parent.
        for i in (0..nodes.len()).rev() {
            if let Some(&parent) = nodes[i].group.parent.as_ref().and_then(|p| at.get(p)) {
                let (end, total) = (nodes[i].end, nodes[i].total);
                nodes[parent].end = nodes[parent].end.max(end);
                nodes[parent].total += total;
            }
        }
        Groups { nodes, at }
    }

    fn node(&self, id: GroupId) -> Option<&Node> {
        self.at.get(&id).map(|&i| &self.nodes[i])
    }

    /// Whether `inner` is `outer` or inside it.
    fn covers(&self, outer: GroupId, inner: Option<GroupId>) -> bool {
        let inner = inner.and_then(|id| self.at.get(&id));
        match (self.at.get(&outer), inner) {
            (Some(&outer), Some(&inner)) => (outer..self.nodes[outer].end).contains(&inner),
            _ => false,
        }
    }

    pub fn name(&self, id: GroupId) -> Option<&str> {
        self.node(id).map(|n| n.group.name.as_str())
    }

    /// The names from the top down, as the `active_group` setting holds them.
    pub fn path(&self, id: GroupId) -> Vec<String> {
        let mut path = Vec::new();
        let mut at = self.node(id);
        while let Some(node) = at {
            path.push(node.group.name.clone());
            at = node.group.parent.and_then(|p| self.node(p));
        }
        path.reverse();
        path
    }

    /// The group at the end of a path, found as `Store::group_at` finds it: blank names are left
    /// out, and the oldest of two with one name is taken. Nothing is made.
    pub fn find(&self, path: &[String]) -> Option<GroupId> {
        let mut at = None;
        for name in path.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
            let found = self.nodes.iter().filter(|n| n.group.parent == at);
            at = Some(
                found
                    .filter(|n| n.group.name == name)
                    .map(|n| n.group.id)
                    .min()?,
            );
        }
        at
    }

    /// The group for new clips from the stored path. The error is what to tell the person.
    pub fn at_start(&self, path: &[String]) -> Result<Option<GroupId>, Say> {
        if path.iter().all(|n| n.trim().is_empty()) {
            return Ok(None);
        }
        let missing =
            || Say::new("group-active-missing").with("group", one_line(&path.join(BETWEEN)));
        self.find(path).map(Some).ok_or_else(missing)
    }

    /// What the footer says as long as a group for new clips is set.
    pub fn footer(&self, collects: Option<GroupId>) -> Option<Say> {
        let node = self.node(collects?)?;
        Some(Say::new("group-footer").with("group", &node.path))
    }

    fn label(&self, id: GroupId) -> &str {
        self.node(id).map_or("", |n| &n.path)
    }

    pub fn title(&self, pick: &Pick) -> Say {
        match pick {
            Pick::Open => Say::new("group-title-open"),
            Pick::NewParent => Say::new("group-title-new-parent"),
            Pick::Rename => Say::new("group-title-rename"),
            Pick::MoveWhich => Say::new("group-title-move"),
            Pick::MoveInto(id) => Say::new("group-title-move-into").with("group", self.label(*id)),
            Pick::Delete => Say::new("group-title-delete"),
            Pick::MoveClips(ids) => Say::new("group-title-move-clips").counted(ids.len() as u64),
            Pick::Active => Say::new("group-title-active"),
        }
    }

    pub fn name_title(&self, then: &Named) -> Say {
        match then {
            Named::New(_) => Say::new("group-title-name"),
            Named::Rename(id) => Say::new("group-title-new-name").with("group", self.label(*id)),
        }
    }

    /// The first step of a command. `selected` are the chosen clips.
    pub fn start(&self, command: Command, selected: &[Clip]) -> Result<Step, Say> {
        let ids = || selected.iter().map(|c| c.id).collect::<Vec<_>>();
        let need_groups = |pick| {
            if self.nodes.is_empty() {
                Err(Say::new("group-none-yet"))
            } else {
                Ok(Step::Pick(pick))
            }
        };
        match command {
            Command::Open => Ok(Step::Pick(Pick::Open)),
            Command::New if self.nodes.is_empty() => Ok(Step::Name {
                then: Named::New(None),
                start: String::new(),
            }),
            Command::New => Ok(Step::Pick(Pick::NewParent)),
            Command::Rename => need_groups(Pick::Rename),
            Command::Move => need_groups(Pick::MoveWhich),
            Command::Delete => need_groups(Pick::Delete),
            Command::MoveTo | Command::Leave if selected.is_empty() => {
                Err(Say::new("group-no-clip"))
            }
            Command::MoveTo => Ok(Step::Pick(Pick::MoveClips(ids()))),
            Command::Leave if selected.iter().all(|c| c.group.is_none()) => {
                Err(Say::new("group-not-grouped"))
            }
            Command::Leave => Ok(Step::Do(Change::SetGroup {
                ids: ids(),
                group: None,
            })),
            Command::Active => Ok(Step::Pick(Pick::Active)),
        }
    }

    // A group of this name, in other letters too, directly inside `parent`.
    // shortcut: looks at every group, so the targets of a move cost groups squared; index by
    // parent if thousands of groups ever make typing slow.
    fn taken(&self, parent: Option<GroupId>, name: &str, but: Option<GroupId>) -> bool {
        let name = fold(name);
        self.nodes.iter().any(|n| {
            n.group.parent == parent && Some(n.group.id) != but && n.parts.last() == Some(&name)
        })
    }

    // Whether group `id` may be moved into `parent`.
    fn may_move(&self, id: GroupId, parent: Option<GroupId>) -> bool {
        self.node(id).is_some_and(|node| {
            node.group.parent != parent
                && !self.covers(id, parent)
                && !self.taken(parent, &node.name, Some(id))
        })
    }

    fn nowhere(&self, pick: &Pick, chosen: &Chosen) -> Option<&'static str> {
        match pick {
            Pick::Open => chosen.open.map(|_| "group-all-clips"),
            Pick::NewParent => Some("group-top"),
            Pick::MoveInto(id) => self.may_move(*id, None).then_some("group-top"),
            Pick::Active => chosen.collects.map(|_| "group-none"),
            _ => None,
        }
    }

    /// The rows of the list for what is typed. Every typed word has to be in some name of the
    /// path. Best first: the whole name, the start of the name, the start of a word in it, the
    /// inside of it, then a name further up; equally good ones keep the order of the tree.
    pub fn choices(&self, pick: &Pick, typed: &str, chosen: &Chosen) -> Vec<Choice> {
        let whole = fold(&one_line(typed));
        let words: Vec<&str> = whole
            .split([' ', '/', '\u{203a}'])
            .filter(|w| !w.is_empty())
            .collect();
        let choice = |node: &Node| Choice {
            target: Target::Group(node.group.id),
            label: Label::Group(node.path.clone()),
            clips: node.total,
            open: chosen.open == Some(node.group.id),
            collects: chosen.collects == Some(node.group.id),
        };
        let mut found: Vec<(u8, &Node)> = self
            .nodes
            .iter()
            .filter(|n| match pick {
                Pick::MoveInto(id) => self.may_move(*id, Some(n.group.id)),
                _ => true,
            })
            .filter_map(|n| Some((rank(&n.parts, &whole, &words)?, n)))
            .collect();
        // Stable.
        found.sort_by_key(|(rank, _)| *rank);
        let special = |target, say| Choice {
            target,
            label: Label::Say(say),
            clips: 0,
            open: false,
            collects: false,
        };
        let mut choices = Vec::with_capacity(found.len() + 1);
        if words.is_empty() {
            let row = self.nowhere(pick, chosen);
            choices.extend(row.map(|key| special(Target::Nowhere, Say::new(key))));
        }
        choices.extend(found.into_iter().map(|(_, n)| choice(n)));
        let makes = matches!(pick, Pick::Open | Pick::MoveClips(_) | Pick::Active);
        if makes && !whole.is_empty() && self.nodes.iter().all(|n| n.parts.last() != Some(&whole)) {
            let name = one_line(typed);
            let say = Say::new("group-new").with("name", &name);
            choices.push(special(Target::New(name), say));
        }
        choices
    }

    /// The step after a row was picked.
    pub fn picked(&self, pick: &Pick, target: &Target) -> Result<Step, Say> {
        let gone = || Say::new("group-gone");
        if let Target::Group(id) = target
            && self.node(*id).is_none()
        {
            return Err(gone());
        }
        let add = |typed: &str, then| {
            let name = self.checked(typed, None, None)?;
            Ok(Step::Do(Change::Add {
                parent: None,
                name,
                then,
            }))
        };
        let name = |then, start: &str| {
            Ok(Step::Name {
                then,
                start: start.to_string(),
            })
        };
        let change = match (pick, target) {
            (Pick::Open, Target::Nowhere) => Change::Open(None),
            (Pick::Open, Target::Group(id)) => Change::Open(Some(*id)),
            (Pick::Open, Target::New(typed)) => return add(typed, Then::Open),
            (Pick::NewParent, Target::Nowhere) => return name(Named::New(None), ""),
            (Pick::NewParent, Target::Group(id)) => return name(Named::New(Some(*id)), ""),
            (Pick::Rename, Target::Group(id)) => {
                return name(Named::Rename(*id), self.node(*id).map_or("", |n| &n.name));
            }
            (Pick::MoveWhich, Target::Group(id)) => {
                let somewhere = self.may_move(*id, None)
                    || self
                        .nodes
                        .iter()
                        .any(|n| self.may_move(*id, Some(n.group.id)));
                if !somewhere {
                    return Err(Say::new("group-nowhere").with("group", self.label(*id)));
                }
                return Ok(Step::Pick(Pick::MoveInto(*id)));
            }
            (Pick::MoveInto(id), Target::Nowhere) if self.may_move(*id, None) => {
                Change::MoveGroup {
                    id: *id,
                    parent: None,
                }
            }
            (Pick::MoveInto(id), Target::Group(parent)) if self.may_move(*id, Some(*parent)) => {
                Change::MoveGroup {
                    id: *id,
                    parent: Some(*parent),
                }
            }
            (Pick::Delete, Target::Group(id)) => return Ok(self.delete(*id)),
            (Pick::MoveClips(ids), Target::Group(id)) => Change::SetGroup {
                ids: ids.clone(),
                group: Some(*id),
            },
            (Pick::MoveClips(ids), Target::New(typed)) => {
                return add(typed, Then::MoveClips(ids.clone()));
            }
            (Pick::Active, Target::Nowhere) => Change::Collect(None),
            (Pick::Active, Target::Group(id)) => Change::Collect(Some(*id)),
            (Pick::Active, Target::New(typed)) => return add(typed, Then::Collect),
            _ => return Err(gone()),
        };
        Ok(Step::Do(change))
    }

    // Without clips there is nothing to ask, and deleting "with clips" can be undone.
    fn delete(&self, id: GroupId) -> Step {
        let at = self.at[&id];
        let node = &self.nodes[at];
        if node.total == 0 {
            return Step::Do(answered(id, true));
        }
        let mut question = vec![Say::new("group-delete-ask").with("group", &node.path)];
        let inside = node.end - at - 1;
        if inside > 0 {
            question.push(Say::new("group-delete-inside").counted(inside as u64));
        }
        question.push(Say::new("group-delete-clips").counted(node.total));
        question.push(Say::new("group-delete-no"));
        question.push(Say::new("group-delete-yes"));
        Step::Ask { question, id }
    }

    fn checked(
        &self,
        typed: &str,
        parent: Option<GroupId>,
        but: Option<GroupId>,
    ) -> Result<String, Say> {
        let name = one_line(typed);
        if name.is_empty() {
            return Err(Say::new("group-name-empty"));
        }
        if name.chars().count() > MAX_NAME {
            return Err(Say::new("group-name-long").with("max", MAX_NAME.to_string()));
        }
        // The store would take it, but the two could not be told apart.
        if self.taken(parent, &name, but) {
            return Err(Say::new("group-name-taken").with("name", name));
        }
        Ok(name)
    }

    /// The change for a typed name.
    pub fn named(&self, then: &Named, typed: &str) -> Result<Change, Say> {
        Ok(match *then {
            Named::New(parent) => Change::Add {
                parent,
                name: self.checked(typed, parent, None)?,
                then: Then::Nothing,
            },
            Named::Rename(id) => {
                let node = self.node(id).ok_or_else(|| Say::new("group-gone"))?;
                Change::Rename {
                    id,
                    name: self.checked(typed, node.group.parent, Some(id))?,
                }
            }
        })
    }
}

/// What stays chosen after `change` was applied. `added` is what `Change::apply` returned,
/// `before` and `now` are the groups around it, and `shown` is the list as it was.
pub fn after(
    change: &Change,
    added: Option<GroupId>,
    before: &Groups,
    now: &Groups,
    shown: &[Clip],
    chosen: &Chosen,
) -> Chosen {
    let exists = |id: &GroupId| now.at.contains_key(id);
    let mut next = chosen.clone();
    match change {
        Change::Open(id) => next.open = *id,
        Change::Collect(id) => next.collects = *id,
        Change::Add { then, .. } => {
            next.group = added;
            match then {
                Then::Open => next.open = added,
                Then::Collect => next.collects = added,
                Then::Nothing | Then::MoveClips(_) => {}
            }
        }
        Change::Rename { id, .. } | Change::MoveGroup { id, .. } => next.group = Some(*id),
        Change::Delete { id, .. } => {
            // The group above a deleted one takes its place; a filter or a collection just ends.
            let above = before.node(*id).and_then(|n| n.group.parent);
            if next.open.is_some_and(|open| !exists(&open)) {
                next.open = above;
            }
            if next.group.is_some_and(|group| !exists(&group)) {
                let place = before.at.get(id).copied().unwrap_or(0);
                let beside = now.nodes.get(place).or(now.nodes.last());
                next.group = above.or(beside.map(|n| n.group.id));
            }
        }
        Change::SetGroup { .. } => {}
    }
    next.collects = next.collects.filter(exists);
    next.filter = next.filter.filter(exists);

    let moved: HashSet<ClipId> = match change {
        Change::SetGroup { ids, .. }
        | Change::Add {
            then: Then::MoveClips(ids),
            ..
        } => ids.iter().copied().collect(),
        _ => HashSet::new(),
    };
    let listed = |clip: &Clip| {
        let group = match change {
            Change::SetGroup { group, .. } if moved.contains(&clip.id) => *group,
            Change::Add { .. } if moved.contains(&clip.id) => added,
            Change::Delete { id, with_clips } if before.covers(*id, clip.group) => {
                if *with_clips {
                    return false;
                }
                None
            }
            _ => clip.group,
        };
        [next.open, next.filter]
            .into_iter()
            .flatten()
            .all(|view| now.covers(view, group))
    };
    // The clip itself if it is still listed, else the one that takes its place.
    if let Some(at) = shown.iter().position(|c| Some(c.id) == chosen.clip) {
        let older = shown[at..].iter().find(|c| listed(c));
        let newer = || shown[..at].iter().rev().find(|c| listed(c));
        next.clip = older.or_else(newer).map(|c| c.id);
    }
    next
}

// Pasted line breaks and tabs become spaces.
fn one_line(text: &str) -> String {
    let breaks = |c: char| c.is_whitespace() || c.is_control();
    let words: Vec<&str> = text.split(breaks).filter(|w| !w.is_empty()).collect();
    words.join(" ")
}

// Letters are compared as the search of the store does it, which does not export this.
fn fold(text: &str) -> String {
    text.chars()
        .map(|c| if matches!(c, 'İ' | 'ı') { 'i' } else { c })
        .flat_map(char::to_uppercase)
        .flat_map(char::to_lowercase)
        .collect()
}

// How well the worst placed word fits, 0 being best, unless a word is nowhere.
fn rank(parts: &[String], whole: &str, words: &[&str]) -> Option<u8> {
    let (name, above) = parts.split_last()?;
    if name == whole {
        return Some(0);
    }
    words.iter().try_fold(1, |worst: u8, word| {
        let word_start = name.match_indices(word).any(|(at, _)| {
            !name[..at]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric)
        });
        let rank = if name.starts_with(word) {
            1
        } else if word_start {
            2
        } else if name.contains(word) {
            3
        } else if above.iter().any(|part| part.contains(word)) {
            4
        } else {
            return None;
        };
        Some(worst.max(rank))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hoardling_core::{Added, Capture, Format, Origin, Query};

    struct Fixture {
        _dir: tempfile::TempDir,
        store: Store,
        clips: u32,
    }

    impl Fixture {
        fn new() -> Fixture {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(&dir.path().join("history.db")).unwrap().store;
            Fixture {
                _dir: dir,
                store,
                clips: 0,
            }
        }

        fn group(&mut self, path: &str) -> GroupId {
            let names: Vec<String> = path.split('/').map(str::to_string).collect();
            self.store.group_at(&names).unwrap().unwrap()
        }

        fn clip(&mut self, group: Option<GroupId>) -> ClipId {
            self.clips += 1;
            let capture = Capture {
                formats: vec![Format {
                    name: "text/plain".into(),
                    data: format!("clip {}", self.clips).into_bytes(),
                }],
                source_app: None,
                at: i64::from(self.clips),
                origin: Origin::default(),
            };
            let Added::New(id) = self.store.add(&capture).unwrap() else {
                panic!("not new");
            };
            self.store.set_group(&[id], group).unwrap();
            id
        }

        fn groups(&self) -> Groups {
            Groups::new(self.store.groups().unwrap())
        }

        fn list(&self) -> Vec<Clip> {
            self.store.recent(100, None).unwrap()
        }

        fn row(&self, id: ClipId) -> Clip {
            self.store.row(id).unwrap().unwrap()
        }

        /// Applies the change as the feature task does and returns what stays chosen.
        fn run(&mut self, change: &Change, shown: &[Clip], chosen: &Chosen) -> Chosen {
            let before = self.groups();
            let added = change.apply(&mut self.store).unwrap();
            after(change, added, &before, &self.groups(), shown, chosen)
        }
    }

    fn labels(choices: &[Choice]) -> Vec<String> {
        choices
            .iter()
            .map(|c| match &c.label {
                Label::Group(path) => path.clone(),
                Label::Say(say) => say.english(),
            })
            .collect()
    }

    fn done(step: Result<Step, Say>) -> Change {
        match step {
            Ok(Step::Do(change)) => change,
            other => panic!("{other:?}"),
        }
    }

    fn refused<T: std::fmt::Debug>(result: Result<T, Say>) -> &'static str {
        result.unwrap_err().key
    }

    #[test]
    fn nested_groups_are_listed_with_their_path_count_and_marks() {
        let mut f = Fixture::new();
        let work = f.group("Work");
        let invoices = f.group("Work/Invoices");
        f.clip(Some(work));
        f.clip(Some(invoices));
        let chosen = Chosen {
            open: Some(work),
            collects: Some(invoices),
            ..Chosen::default()
        };
        let choices = f.groups().choices(&Pick::Rename, "", &chosen);
        assert_eq!(labels(&choices), ["Work", "Work › Invoices"]);
        // Opening a group shows the groups inside it, so they count too.
        assert_eq!(
            (choices[0].clips, choices[0].open, choices[0].collects),
            (2, true, false)
        );
        assert_eq!(
            (choices[1].clips, choices[1].open, choices[1].collects),
            (1, false, true)
        );
    }

    #[test]
    fn typing_filters_by_every_part_of_the_path_and_puts_the_best_first() {
        let mut f = Fixture::new();
        for path in [
            "Homework",
            "Old work",
            "Work/Invoices",
            "Workshop",
            "Straße",
        ] {
            f.group(path);
        }
        let groups = f.groups();
        let typed = |typed: &str| labels(&groups.choices(&Pick::Rename, typed, &Chosen::default()));
        assert_eq!(
            typed("WORK"),
            [
                "Work",
                "Workshop",
                "Old work",
                "Homework",
                "Work › Invoices"
            ]
        );
        assert_eq!(typed("work inv"), ["Work › Invoices"]);
        assert_eq!(typed("work/inv"), ["Work › Invoices"]);
        assert_eq!(typed("strasse"), ["Straße"]);
        assert_eq!(typed("İnvoıces"), ["Work › Invoices"]);
        assert!(typed("work zebra").is_empty());
    }

    #[test]
    fn a_last_row_makes_a_group_when_none_has_the_typed_name() {
        let mut f = Fixture::new();
        f.group("Work/Invoices");
        let clip = f.clip(None);
        let pick = Pick::MoveClips(vec![clip]);
        let groups = f.groups();
        let typed = |typed: &str| groups.choices(&pick, typed, &Chosen::default());
        assert_eq!(
            labels(&typed("Inv")),
            ["Work › Invoices", "New group “Inv”"]
        );
        assert_eq!(labels(&typed("invoices")), ["Work › Invoices"]);
        assert_eq!(typed("  ").len(), 2);
        // Only where a new group can be used.
        assert!(
            groups
                .choices(&Pick::Rename, "Inv", &Chosen::default())
                .len()
                == 1
        );

        let target = typed("Bills").pop().unwrap().target;
        let change = done(groups.picked(&pick, &target));
        let chosen = Chosen {
            clip: Some(clip),
            ..Chosen::default()
        };
        let shown = f.list();
        let chosen = f.run(&change, &shown, &chosen);
        let bills = f.groups().find(&["Bills".into()]).unwrap();
        assert_eq!(f.row(clip).group, Some(bills));
        assert_eq!((chosen.group, chosen.clip), (Some(bills), Some(clip)));
    }

    #[test]
    fn moving_keeps_the_place_in_the_list() {
        let mut f = Fixture::new();
        let (work, inside, other) = (f.group("Work"), f.group("Work/Inside"), f.group("Other"));
        let ids: Vec<ClipId> = (0..4).map(|_| f.clip(Some(work))).collect();
        let order = |f: &Fixture| f.list().iter().map(|c| c.id).collect::<Vec<_>>();
        let before = order(&f);
        // Newest first: the second one in the list, and the one after it.
        let moved = [ids[2], ids[1]];
        let selected = [f.row(moved[0]), f.row(moved[1])];
        let Ok(Step::Pick(pick)) = f.groups().start(Command::MoveTo, &selected) else {
            panic!("no list");
        };
        let shown = f.list();
        let in_history = Chosen {
            clip: Some(ids[2]),
            ..Chosen::default()
        };
        let in_work = Chosen {
            open: Some(work),
            ..in_history.clone()
        };

        // Into a group inside the open one: still shown, so it stays chosen.
        let change = done(f.groups().picked(&pick, &Target::Group(inside)));
        let chosen = f.run(&change, &shown, &in_work);
        assert_eq!(chosen.clip, Some(ids[2]));
        assert_eq!(order(&f), before);

        // Out of the open group: the clip that takes its place is chosen.
        let change = done(f.groups().picked(&pick, &Target::Group(other)));
        assert_eq!(f.run(&change, &shown, &in_work).clip, Some(ids[0]));
        assert_eq!(f.run(&change, &shown, &in_history).clip, Some(ids[2]));
        assert_eq!(order(&f), before);

        // The last ones of the list: the one before them.
        let change = Change::SetGroup {
            ids: vec![ids[1], ids[0]],
            group: None,
        };
        f.store.set_group(&order(&f), Some(work)).unwrap();
        let shown = f.list();
        let at_end = Chosen {
            clip: Some(ids[1]),
            ..in_work
        };
        assert_eq!(f.run(&change, &shown, &at_end).clip, Some(ids[2]));
    }

    #[test]
    fn leaving_a_group_needs_a_clip_that_is_in_one() {
        let mut f = Fixture::new();
        let work = f.group("Work");
        let (grouped, loose) = (f.clip(Some(work)), f.clip(None));
        let groups = f.groups();
        assert_eq!(refused(groups.start(Command::Leave, &[])), "group-no-clip");
        assert_eq!(refused(groups.start(Command::MoveTo, &[])), "group-no-clip");
        assert_eq!(
            refused(groups.start(Command::Leave, &[f.row(loose)])),
            "group-not-grouped"
        );
        let change = done(groups.start(Command::Leave, &[f.row(loose), f.row(grouped)]));
        change.apply(&mut f.store).unwrap();
        assert_eq!(f.row(grouped).group, None);
    }

    #[test]
    fn group_cannot_be_moved_into_itself() {
        let mut f = Fixture::new();
        let a = f.group("A");
        let b = f.group("A/B");
        f.group("A/B/C");
        f.group("D");
        f.group("E/B");
        let groups = f.groups();
        let targets = |of| labels(&groups.choices(&Pick::MoveInto(of), "", &Chosen::default()));
        assert_eq!(targets(a), ["D", "E", "E › B"]);
        // Not where it is (A), and not beside a group of the same name (E has a B).
        assert_eq!(targets(b), ["Top level", "D", "E › B"]);
        assert_eq!(
            refused(groups.picked(&Pick::MoveInto(a), &Target::Group(b))),
            "group-gone"
        );

        let change = done(groups.picked(&Pick::MoveInto(b), &Target::Nowhere));
        let chosen = f.run(&change, &[], &Chosen::default());
        assert_eq!(chosen.group, Some(b));
        assert_eq!(f.groups().path(b), ["B"]);
    }

    #[test]
    fn a_group_with_nowhere_to_go_is_said_so() {
        let mut f = Fixture::new();
        let only = f.group("Only");
        assert_eq!(
            refused(f.groups().picked(&Pick::MoveWhich, &Target::Group(only))),
            "group-nowhere"
        );
    }

    #[test]
    fn without_groups_there_is_nothing_to_pick() {
        let groups = Fixture::new().groups();
        for command in [Command::Rename, Command::Move, Command::Delete] {
            assert_eq!(refused(groups.start(command, &[])), "group-none-yet");
        }
        assert!(matches!(
            groups.start(Command::New, &[]),
            Ok(Step::Name {
                then: Named::New(None),
                ..
            })
        ));
    }

    #[test]
    fn deleting_a_group_keeps_clips_by_default() {
        let mut f = Fixture::new();
        let work = f.group("Work");
        let inside = f.group("Work/Inside");
        let (a, b) = (f.clip(Some(work)), f.clip(Some(inside)));
        let Ok(Step::Ask { question, id }) = f.groups().picked(&Pick::Delete, &Target::Group(work))
        else {
            panic!("no question");
        };
        let said: Vec<String> = question.iter().map(Say::english).collect();
        let said = said.join(" ");
        assert!(
            said.contains("“Work”") && said.contains("2 clips"),
            "{said}"
        );
        assert!(said.contains("The group inside it"), "{said}");
        assert!(said.contains("cannot be brought back"), "{said}");

        const { assert!(!DELETE_CLIPS_BY_DEFAULT) };
        let change = answered(id, DELETE_CLIPS_BY_DEFAULT);
        change.apply(&mut f.store).unwrap();
        for clip in [a, b] {
            let row = f.row(clip);
            assert_eq!((row.group, row.keep), (None, true));
        }
        assert!(f.store.groups().unwrap().is_empty());
    }

    #[test]
    fn an_empty_group_is_deleted_without_a_question_and_can_be_undone() {
        let mut f = Fixture::new();
        let work = f.group("Work");
        let change = done(f.groups().picked(&Pick::Delete, &Target::Group(work)));
        change.apply(&mut f.store).unwrap();
        assert!(f.store.groups().unwrap().is_empty());
        f.store.undo_delete().unwrap();
        assert_eq!(f.store.groups().unwrap().len(), 1);
    }

    #[test]
    fn deleting_a_group_leaves_a_sensible_choice() {
        for with_clips in [false, true] {
            let mut f = Fixture::new();
            let top = f.group("Top");
            let work = f.group("Top/Work");
            let inside = f.group("Top/Work/Inside");
            let stays = f.clip(Some(top));
            let goes = f.clip(Some(inside));
            let shown = f.list();
            let chosen = Chosen {
                open: Some(inside),
                collects: Some(inside),
                filter: Some(work),
                group: Some(inside),
                clip: Some(goes),
            };
            let chosen = f.run(&answered(work, with_clips), &shown, &chosen);
            // Ungrouped clips are not in "Top" either.
            assert_eq!(
                chosen,
                Chosen {
                    open: Some(top),
                    collects: None,
                    filter: None,
                    group: Some(top),
                    clip: Some(stays),
                }
            );
        }
    }

    #[test]
    fn deleting_a_top_group_chooses_its_neighbour_and_returns_to_the_history() {
        let mut f = Fixture::new();
        let (a, b, c) = (f.group("A"), f.group("B"), f.group("C"));
        let clip = f.clip(Some(b));
        let shown = f.list();
        let chosen = Chosen {
            open: Some(b),
            collects: Some(a),
            filter: None,
            group: Some(b),
            clip: Some(clip),
        };
        let chosen = f.run(&answered(b, false), &shown, &chosen);
        assert_eq!(
            (chosen.open, chosen.collects, chosen.group, chosen.clip),
            (None, Some(a), Some(c), Some(clip))
        );
    }

    #[test]
    fn renaming_and_moving_keep_what_is_chosen() {
        let mut f = Fixture::new();
        let (work, other) = (f.group("Work"), f.group("Other"));
        let clip = f.clip(Some(work));
        let shown = f.list();
        let chosen = Chosen {
            open: Some(work),
            collects: Some(work),
            filter: Some(work),
            group: Some(work),
            clip: Some(clip),
        };
        let change = f.groups().named(&Named::Rename(work), "Job").map(Step::Do);
        assert_eq!(f.run(&done(change), &shown, &chosen), chosen);
        let change = done(
            f.groups()
                .picked(&Pick::MoveInto(work), &Target::Group(other)),
        );
        assert_eq!(f.run(&change, &shown, &chosen), chosen);
        // The query of the list goes by name, so the feature task asks for it again.
        let groups = f.groups();
        assert_eq!(groups.name(work), Some("Job"));
        let query = Query::parse(&format!("in:{}", groups.name(work).unwrap()), 0, 0).unwrap();
        assert_eq!(f.store.search(&query, 10).unwrap().len(), 1);
    }

    #[test]
    fn a_new_group_is_made_where_picked_and_an_opened_one_is_chosen() {
        let mut f = Fixture::new();
        let work = f.group("Work");
        let Ok(Step::Pick(pick)) = f.groups().start(Command::New, &[]) else {
            panic!("no list");
        };
        let Ok(Step::Name { then, start }) = f.groups().picked(&pick, &Target::Group(work)) else {
            panic!("no name");
        };
        assert_eq!(start, "");
        let change = f.groups().named(&then, "Inside").unwrap();
        let chosen = f.run(&change, &[], &Chosen::default());
        let inside = f.groups().find(&["Work".into(), "Inside".into()]).unwrap();
        assert_eq!((chosen.group, chosen.open), (Some(inside), None));

        let change = done(f.groups().picked(&Pick::Open, &Target::Group(work)));
        let chosen = f.run(&change, &[], &chosen);
        assert_eq!(chosen.open, Some(work));
        let change = done(f.groups().picked(&Pick::Open, &Target::New("Fresh".into())));
        let fresh = f.run(&change, &[], &chosen).open;
        assert_eq!(fresh, f.groups().find(&["Fresh".into()]));
        let choices = f.groups().choices(&Pick::Open, "", &chosen);
        assert_eq!(labels(&choices)[0], "All clips");
        let change = done(f.groups().picked(&Pick::Open, &Target::Nowhere));
        assert_eq!(f.run(&change, &[], &chosen).open, None);
    }

    #[test]
    fn names_are_cleaned_and_checked() {
        let mut f = Fixture::new();
        let work = f.group("Work");
        f.group("Work/Bills");
        let groups = f.groups();
        let new = |parent, typed: &str| groups.named(&Named::New(parent), typed);
        assert_eq!(refused(new(None, "")), "group-name-empty");
        assert_eq!(refused(new(None, " \r\n\t ")), "group-name-empty");
        assert_eq!(
            refused(new(None, &"ä".repeat(MAX_NAME + 1))),
            "group-name-long"
        );
        assert!(new(None, &"ä".repeat(MAX_NAME)).is_ok());
        assert_eq!(refused(new(None, "WORK ")), "group-name-taken");
        assert_eq!(refused(new(Some(work), "bills")), "group-name-taken");
        assert!(new(None, "Bills").is_ok());
        // Its own name, in other letters, is free.
        assert!(groups.named(&Named::Rename(work), "WORK").is_ok());
        let Ok(Change::Add { name, .. }) = new(None, "\r\nTwo\r\nlines\u{2028}of\tit \n") else {
            panic!("refused");
        };
        assert_eq!(name, "Two lines of it");
        assert_eq!(
            refused(groups.picked(&Pick::Open, &Target::New("x".repeat(MAX_NAME + 1)))),
            "group-name-long"
        );
    }

    #[test]
    fn active_group_is_named_in_the_footer() {
        let mut f = Fixture::new();
        f.group("Work");
        let invoices = f.group("Work/Invoices");
        let change = done(f.groups().picked(&Pick::Active, &Target::Group(invoices)));
        let chosen = f.run(&change, &[], &Chosen::default());
        let footer = |f: &Fixture, chosen: &Chosen| {
            f.groups().footer(chosen.collects).map(|say| say.english())
        };
        assert_eq!(
            footer(&f, &chosen).unwrap(),
            "New clips go into “Work › Invoices”."
        );
        let choices = f.groups().choices(&Pick::Active, "", &chosen);
        assert_eq!(labels(&choices)[0], "No group");
        let off = done(f.groups().picked(&Pick::Active, &Target::Nowhere));
        let chosen = f.run(&off, &[], &chosen);
        assert_eq!(footer(&f, &chosen), None);
    }

    #[test]
    fn active_group_is_found_again_after_a_rename_and_said_when_gone() {
        let mut f = Fixture::new();
        let work = f.group("Work");
        let invoices = f.group("Work/Invoices");
        let stored = f.groups().path(invoices);
        assert_eq!(f.groups().at_start(&stored).unwrap(), Some(invoices));
        assert_eq!(f.groups().at_start(&[]).unwrap(), None);

        // The group is held by id while running, so the stored path follows it.
        f.store.rename_group(work, "Job").unwrap();
        let stored = f.groups().path(invoices);
        assert_eq!(stored, ["Job", "Invoices"]);
        assert_eq!(f.groups().at_start(&stored).unwrap(), Some(invoices));

        f.store.remove_group(invoices, false).unwrap();
        let said = f.groups().at_start(&stored).unwrap_err();
        assert!(said.english().contains("“Job › Invoices”"));
        // Looking for it does not make it again.
        assert_eq!(f.store.groups().unwrap().len(), 1);
    }

    #[test]
    fn every_sentence_has_a_text_and_fills_its_places() {
        let mut f = Fixture::new();
        let work = f.group("Work");
        let groups = f.groups();
        let picks = [
            Pick::Open,
            Pick::NewParent,
            Pick::Rename,
            Pick::MoveWhich,
            Pick::MoveInto(work),
            Pick::Delete,
            Pick::MoveClips(vec![ClipId(1)]),
            Pick::Active,
        ];
        let mut said: Vec<Say> = picks.iter().map(|p| groups.title(p)).collect();
        said.push(groups.name_title(&Named::New(None)));
        said.push(groups.name_title(&Named::Rename(work)));
        said.push(active_deleted());
        for say in said {
            let english = say.english();
            assert!(!english.contains('{') && english != say.key, "{english}");
        }
        for (key, _) in TEXTS {
            if let Some(stem) = key.strip_suffix(".one") {
                assert!(
                    TEXTS.iter().any(|(k, _)| *k == format!("{stem}.other")),
                    "{stem}"
                );
            }
        }
    }

    #[test]
    fn a_thousand_groups_are_listed_and_filtered() {
        let groups: Vec<Group> = (0..1000)
            .map(|i| Group {
                id: GroupId(i + 1),
                // Chains of ten, so that paths and counts are walked.
                parent: (i % 10 != 0).then_some(GroupId(i)),
                name: format!("group {i}"),
                clips: 100_000,
                hotkey: None,
            })
            .collect();
        let groups = Groups::new(groups);
        let all = groups.choices(&Pick::Rename, "", &Chosen::default());
        assert_eq!((all.len(), all[0].clips), (1000, 1_000_000));
        let found = groups.choices(&Pick::Rename, "group 999", &Chosen::default());
        assert_eq!(found.len(), 1);
    }
}
