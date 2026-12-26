//! Pasting, copying and typing the clips that the person has picked.

use super::{Command, Here};
use crate::Screen;
use crate::clipboard::{Line, Order, What};
use crate::help;
use crate::palette::Applies;
use crate::paste_run::{TypingQuestion, file_paths, questions, typing_question};
use crate::screens::News;
use crate::screens::commands::answer;
use crate::startup::{ASK_ELEVATED_PASTE, ElevatedPastes, NO_PROGRAMS, TARGET_CHANGED};
use crate::view::View;
use crate::worker::Job;
use hoardling_core::{ClipId, Error, Kind, Store};
use hoardling_sys::{Target, open};
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const PASTE: What = What::Paste {
    plain: false,
    enter: false,
};
const PASTE_PLAIN: What = What::Paste {
    plain: true,
    enter: false,
};
const PASTE_ENTER: What = What::Paste {
    plain: false,
    enter: true,
};

pub(super) const COMMANDS: &[Command] = &[
    Command {
        id: "paste",
        applies: some_clip,
        run: |view, here| begin(view, here, PASTE, send),
    },
    Command {
        id: "paste-plain",
        applies: some_clip,
        run: |view, here| begin(view, here, PASTE_PLAIN, send),
    },
    Command {
        id: "paste-enter",
        applies: some_clip,
        run: |view, here| begin(view, here, PASTE_ENTER, send),
    },
    Command {
        id: "copy-only",
        applies: one_clip,
        run: |view, here| begin(view, here, What::Copy, send),
    },
    Command {
        id: "paste-joined",
        applies: some_clip,
        run: |view, here| begin(view, here, What::Joined, send),
    },
    Command {
        id: "paste-in-turn",
        applies: some_clip,
        run: |view, here| begin(view, here, PASTE, line_up),
    },
    Command {
        id: "paste-next",
        applies: |view, _| match *view.pastes.line.borrow() {
            Some(_) => Applies::Yes,
            None => Applies::Because("paste.no-line"),
        },
        run: |view, _| {
            let line = view.pastes.line.borrow().clone();
            if let Some((line, _)) = line {
                send(view, order(view, Vec::new(), What::Next(line)));
            }
        },
    },
    Command {
        id: "type-out",
        applies: |_, here| match &here.clips[..] {
            [row] if row.kind == Kind::Text => Applies::Yes,
            [_] => Applies::Because("paste.nothing-to-type"),
            clips => only_one(clips.len()),
        },
        run: |view, here| begin(view, here, What::Type { agreed: false }, send),
    },
    Command {
        id: "paste-paths",
        applies: some_file,
        run: |view, here| send(view, order(view, ids(here), What::Paths)),
    },
    Command {
        id: "paste-names",
        applies: some_file,
        run: |view, here| send(view, order(view, ids(here), What::Names)),
    },
    Command {
        id: "make-template",
        applies: |_, here| {
            let is_text = here.clips.iter().all(|row| row.kind == Kind::Text);
            match is_text && !here.clips.is_empty() {
                true => Applies::Yes,
                false => Applies::No,
            }
        },
        run: make_template,
    },
    Command {
        id: "open-folder",
        applies: |_, here| match &here.clips[..] {
            [row] if row.kind == Kind::Files => Applies::Yes,
            _ => Applies::No,
        },
        run: open_folder,
    },
];

/// The clips in line, and what ends them.
type InLine = (Arc<Mutex<Line>>, Arc<AtomicBool>);

/// What the commands remember from one time to the next.
#[derive(Default)]
pub struct Pastes {
    line: RefCell<Option<InLine>>,
    /// The windows with administrator rights that a paste may go into.
    allowed: RefCell<ElevatedPastes<Target>>,
    /// Goes up with every command, so that an answer for an earlier one is dropped.
    begun: Cell<u64>,
}

fn some_clip(_: &View, here: &Here) -> Applies {
    match here.clips[..] {
        [] => Applies::No,
        _ => Applies::Yes,
    }
}

fn one_clip(_: &View, here: &Here) -> Applies {
    match here.clips[..] {
        [_] => Applies::Yes,
        ref clips => only_one(clips.len()),
    }
}

fn only_one(clips: usize) -> Applies {
    match clips {
        0 => Applies::No,
        _ => Applies::Because("paste.only-one"),
    }
}

fn some_file(_: &View, here: &Here) -> Applies {
    match here.clips.iter().any(|row| row.kind == Kind::Files) {
        true => Applies::Yes,
        false => Applies::No,
    }
}

fn ids(here: &Here) -> Vec<ClipId> {
    here.clips.iter().map(|row| row.id).collect()
}

fn order(view: &View, clips: Vec<ClipId>, what: What) -> Order {
    Order {
        clips,
        what,
        answers: Vec::new(),
        settings: view.settings(),
        lang: view.lang(),
        own_keys: true,
    }
}

/// `copy-only` for a click. The window stays, because a second click may follow.
pub(crate) fn copy_and_stay(view: &Rc<View>, here: &Here) {
    if !here.clips.is_empty() {
        begin(view, here, What::Copy, |view, order| {
            view.hand_over(order, view.paste_target(), false);
        });
    }
}

/// Asks first what has to be asked, as long as the window is there, and then goes on with `then`.
fn begin(view: &Rc<View>, here: &Here, what: What, then: fn(&Rc<View>, Order)) {
    let begun = view.pastes.begun.get() + 1;
    view.pastes.begun.set(begun);
    let types = matches!(what, What::Type { .. });
    let has_questions = here.clips.iter().filter(|row| types || row.template);
    let clips: Vec<ClipId> = has_questions.map(|row| row.id).collect();
    let order = order(view, ids(here), what);
    if clips.is_empty() {
        return then(view, order);
    }
    let was_open = view.is_open();
    view.send(Job::With(Box::new(move |store| {
        let found = look_for_questions(store, &clips, types);
        Box::new(move |view| {
            // Whoever has closed the window or has asked for something else does not want it any more.
            if view.pastes.begun.get() != begun || view.is_open() != was_open {
                return;
            }
            match found {
                Ok((names, typing)) if names.is_empty() && typing.is_none() => then(view, order),
                Ok((names, typing)) => ask(view, order, &names, typing, then),
                Err(e) => view.tell(&format!("Not pasted: {e}.")),
            }
        })
    })));
}

/// The names that the templates among the clips ask for, and what to ask before typing.
fn look_for_questions(
    store: &Store,
    clips: &[ClipId],
    types: bool,
) -> Result<(Vec<String>, Option<TypingQuestion>), Error> {
    let mut names: Vec<String> = Vec::new();
    let mut typing = None;
    for id in clips {
        let formats = store.formats(*id)?;
        let is_template = store.details(*id)?.is_some_and(|details| details.template);
        for name in questions(&formats).into_iter().filter(|_| is_template) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        typing = typing_question(&formats).filter(|_| types);
    }
    Ok((names, typing))
}

/// One question after another.
fn ask(
    view: &Rc<View>,
    order: Order,
    names: &[String],
    typing: Option<TypingQuestion>,
    then: fn(&Rc<View>, Order),
) {
    let lang = view.lang();
    if let [name, others @ ..] = names {
        let (name, others) = (name.clone(), others.to_vec());
        let hint = lang.say("paste.ask", &[("name", &name)]);
        let rows = move |typed: &str| {
            let key = if typed.is_empty() {
                "ask-empty"
            } else {
                "ask-use"
            };
            let label = lang.say(&format!("paste.{key}"), &[("text", typed)]);
            vec![answer("use", &label, "")]
        };
        return view.choose(&hint, rows, move |view, _, typed| {
            let mut order = order.clone();
            order.answers.push((name.clone(), typed.to_string()));
            ask(view, order, &others, typing, then);
            Ok(())
        });
    }
    let Some(question) = typing else {
        return answered(view, order, then);
    };
    let mut why = Vec::new();
    if question.enters > 0 {
        why.push(lang.say("paste.type-enters", &[]));
    }
    if let Some(count) = question.long {
        let count = lang.number(count as u64);
        why.push(lang.say("paste.type-long", &[("count", &count)]));
    }
    let answers = [
        answer("yes", &lang.say("paste.type-yes", &[]), &why.join(" ")),
        answer("no", &lang.say("paste.type-no", &[]), ""),
    ];
    let hint = lang.say("paste.type-ask", &[]);
    view.choose(
        &hint,
        move |_| answers.to_vec(),
        move |view, chosen, _| {
            if chosen == "yes" {
                let what = What::Type { agreed: true };
                answered(
                    view,
                    Order {
                        what,
                        ..order.clone()
                    },
                    then,
                );
            }
            Ok(())
        },
    );
}

/// The question is left first, since that takes away what stands in the footer.
fn answered(view: &Rc<View>, order: Order, then: fn(&Rc<View>, Order)) {
    view.go(Screen::Clips, "");
    then(view, order);
}

/// To the app that was in front.
fn send(view: &Rc<View>, mut order: Order) {
    let target = view.paste_target();
    let elevated = crate::instance::elevated();
    let administrator = is_administrator(target.as_ref());
    let must_ask = {
        let allowed = view.pastes.allowed.borrow();
        allowed.must_ask(target.as_ref(), administrator, elevated)
    };
    if must_ask && !matches!(order.what, What::Copy) {
        return ask_for_administrator(view, order, target);
    }
    order.own_keys = !(elevated && administrator);
    view.hand_over(order, target, true);
}

#[cfg(windows)]
fn is_administrator(target: Option<&Target>) -> bool {
    target.is_none_or(Target::is_administrator)
}

#[cfg(not(windows))]
fn is_administrator(_: Option<&Target>) -> bool {
    false
}

fn ask_for_administrator(view: &Rc<View>, order: Order, asked: Option<Target>) {
    let lang = view.lang();
    let answers = [
        answer("yes", &lang.say("paste.administrator-yes", &[]), ""),
        answer("no", &lang.say("paste.administrator-no", &[]), ""),
    ];
    let rows = move |_: &str| answers.to_vec();
    view.choose(ASK_ELEVATED_PASTE, rows, move |view, chosen, _| {
        let target = view.paste_target();
        if chosen != "yes" {
            return Ok(());
        }
        view.go(Screen::Clips, "");
        if target != asked {
            view.tell(TARGET_CHANGED);
            return Ok(());
        }
        let own_keys = false;
        let order = Order {
            own_keys,
            ..order.clone()
        };
        if let Some(target) = &target {
            view.pastes.allowed.borrow_mut().allow(target.clone());
        }
        view.hand_over(order, target, true);
        Ok(())
    });
}

/// Another line takes the place of the one before it.
fn line_up(view: &Rc<View>, order: Order) {
    let count = view.lang().number(order.clips.len() as u64);
    let ended = Arc::new(AtomicBool::new(false));
    let line = Line::new(order.clips, order.answers, ended.clone());
    let line = (Arc::new(Mutex::new(line)), ended);
    if let Some((_, before)) = view.pastes.line.replace(Some(line)) {
        before.store(true, Ordering::Relaxed);
    }
    let lang = view.lang();
    let next = help::entry("paste-next").map_or("", |entry| lang.label(entry));
    view.remark(&lang.say("paste.lined-up", &[("count", &count), ("next", next)]));
}

fn make_template(view: &Rc<View>, here: &Here) {
    let on = !here.clips.iter().all(|row| row.template);
    let clips = ids(here);
    view.send(Job::With(Box::new(move |store| {
        let done = clips.iter().try_for_each(|id| store.set_template(*id, on));
        Box::new(move |view| {
            let key = if on { "template-on" } else { "template-off" };
            view.tell(&match done {
                Ok(()) => view.lang().say(&format!("paste.{key}"), &[]),
                Err(e) => format!("Not changed: {e}."),
            });
            view.follow(News::Clips);
        })
    })));
}

fn open_folder(view: &Rc<View>, here: &Here) {
    if crate::instance::elevated() {
        return view.tell(NO_PROGRAMS);
    }
    let Some(id) = here.clips.first().map(|row| row.id) else {
        return;
    };
    view.send(Job::With(Box::new(move |store| {
        let path = file_paths([store.formats(id)]).map(|paths| {
            let text = paths.formats.into_iter().next().map(|text| text.data);
            let text = String::from_utf8(text.unwrap_or_default()).unwrap_or_default();
            text.lines().next().unwrap_or_default().to_string()
        });
        Box::new(move |view| {
            let marked = match path {
                Ok(path) if path.is_empty() => Err(view.lang().say("paste.no-path", &[])),
                Ok(path) => open::mark(Path::new(&path)).map_err(|e| format!("Not opened: {e}.")),
                Err(e) => Err(format!("Not opened: {e}.")),
            };
            if let Err(why) = marked {
                view.tell(&why);
            }
        })
    })));
}
