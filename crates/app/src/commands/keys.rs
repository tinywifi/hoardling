use super::window::one_clip;
use super::{Command, always};
use crate::Screen;
use crate::groups_view::{self, Chosen, Groups, Label, Pick};
use crate::hotkeys::Target;
use crate::screens::commands::answer;
use crate::screens::keys::Keys;
use crate::view::{Owner, View};
use hoardling_core::{Group, GroupId, Store};
use std::rc::Rc;

pub(super) const COMMANDS: &[Command] = &[
    Command {
        id: "clip-hotkey",
        applies: one_clip,
        run: |view, here| {
            if let [clip] = &here.clips[..] {
                record(view, Owner::of_clip(clip));
            }
        },
    },
    Command {
        id: "group-hotkey",
        applies: always,
        run: |view, _| {
            let was_open = view.is_open();
            view.look_up(Store::groups, move |view, groups| {
                // Nobody waits for the question once the window is closed.
                if view.is_open() || !was_open {
                    ask_which(view, groups);
                }
            });
        },
    },
];

/// Opens the list of the keys with the recorder at this clip or group.
fn record(view: &Rc<View>, owner: Owner) {
    view.go_with(Screen::Keys, Rc::new(Keys::of(owner)));
}

fn ask_which(view: &Rc<View>, groups: Vec<Group>) {
    let lang = view.lang();
    if groups.is_empty() {
        return view.tell(&lang.say("group-none-yet", &[]));
    }
    let groups = Rc::new(Groups::new(groups, &groups_view::no_name().text(&lang)));
    let listed = groups.clone();
    let rows = move |typed: &str| {
        // Every group, as for a new name.
        let found = listed.choices(&Pick::Rename, typed, &Chosen::default());
        let rows = found
            .iter()
            .filter_map(|row| match (&row.target, &row.label) {
                (groups_view::Target::Group(id), Label::Group(name)) => {
                    Some(answer(&id.0.to_string(), name, &row.around))
                }
                _ => None,
            });
        rows.collect::<Vec<_>>()
    };
    let question = lang.say("keys.which-group", &[]);
    view.choose(&question, rows, move |view, id, _| {
        let id = id.parse().unwrap_or_default();
        let owner = Owner {
            target: Target::Group(id),
            title: groups.name(GroupId(id)).unwrap_or_default().into(),
            keys: String::new(),
        };
        record(view, owner);
        Ok(())
    });
}
