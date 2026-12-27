use super::compare::{ChangeRows, styled_as};
use super::{Head, News, Page};
use crate::edit_view::{Comparison, NoRows, Row, Rows, comparison};
use crate::external;
use crate::help::entry;
use crate::instance::elevated;
use crate::keymap::readable;
use crate::lang::Lang;
use crate::notice_queue::Cause;
use crate::paste_run::text_of;
use crate::preview::hidden_line;
use crate::scripts::{FOLDER, Listed, Question, Ran, Report, Said, Scripts, Switches, Use};
use crate::settings::Settings;
use crate::view::{Call, View, sentence};
use crate::worker::Job;
use crate::{ChangeKind, ChangeLine, ChangeRow, Help, KeyHint, MainWindow, Screen, ScriptChange};
use crate::{ScriptList, ScriptRow, ScriptWords};
use hoardling_core::compare::Change;
use hoardling_core::script::{Outcome, ScriptClip};
use hoardling_core::{ClipId, Error, Kind, Store};
use hoardling_sys::open;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::SystemTime;

include!("scripts_desk.rs");

/// The scripts, and the clip that was marked when they were asked for.
#[derive(Default)]
pub struct ScriptsPage {
    clip: Cell<Option<ClipId>>,
    /// While it is open.
    desk: RefCell<Option<Desk>>,
    rows: Rc<VecModel<ScriptRow>>,
    /// Held as long as somebody waits for the run. Without it no program gets the clip.
    wanted: RefCell<Option<Arc<()>>>,
}

fn allowed(settings: &Settings) -> Switches<'static> {
    Switches {
        scripts: settings.scripts,
        outside_programs: settings.outside_programs,
        elevated: elevated(),
        off: &[],
    }
}

/// Reads the files with the settings as they are now. For the thread of the scripts.
fn finds(view: &View) -> impl FnOnce(&mut Scripts) -> Result<Vec<Found>, Said> + Send + use<> {
    let settings = view.settings();
    move |scripts| {
        let switches = Switches {
            off: &settings.scripts_off,
            ..allowed(&settings)
        };
        find(scripts, switches)
    }
}

impl Given {
    /// `None` when the clip is gone.
    fn read(store: &Store, id: ClipId, hide: bool) -> Result<Option<Given>, Error> {
        let Some(row) = store.row(id)? else {
            return Ok(None);
        };
        let formats = store.formats(id)?;
        let group = match row.group {
            Some(id) => store.groups()?.into_iter().find(|group| group.id == id),
            None => None,
        };
        Ok(Some(Given {
            id,
            clip: ScriptClip {
                text: text_of(&formats).map(|text| text.to_string()),
                app: row.source_app.clone(),
                title: row.title.clone(),
                group: group.map(|group| group.name),
            },
            formatted: formats.iter().any(|format| format.name != "text/plain"),
            picture: row.kind == Kind::Image,
            files: row.kind == Kind::Files,
            preview: Some(match hide {
                true => hidden_line(&row),
                false => row.preview,
            }),
            text_hidden: hide,
        }))
    }
}

/// How a change came out, as the word for the row and what is said beneath the list.
type Applied = (&'static str, &'static str);

/// Changes only the clip that was asked about, and only as it was then.
fn apply(
    store: &mut Store,
    given: &Given,
    becomes: Option<&ScriptClip>,
) -> Result<(Applied, Option<ClipId>), Error> {
    let same = |now: &Given| {
        now.clip == given.clip
            && [now.formatted, now.picture, now.files]
                == [given.formatted, given.picture, given.files]
    };
    match Given::read(store, given.id, false)? {
        None => return Ok((("", "scripts.deleted-meanwhile"), None)),
        Some(now) if !same(&now) => return Ok((("", "scripts.meanwhile"), Some(given.id))),
        Some(_) => {}
    }
    let filled = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    let text_goes =
        |clip: &ScriptClip| clip.text != given.clip.text && filled(&clip.text).is_none();
    let Some(clip) = becomes.filter(|clip| !text_goes(clip)) else {
        store.delete(&[given.id])?;
        return Ok((("dropped", ""), None));
    };
    let mut id = given.id;
    if let Some(text) = &clip.text
        && clip.text != given.clip.text
    {
        id = store.set_text(id, text)?;
    }
    if clip.title != given.clip.title {
        store.set_title(id, clip.title.as_deref())?;
    }
    if clip.group != given.clip.group {
        let path: Vec<String> = clip.group.iter().cloned().collect();
        let group = store.group_at(&path)?;
        store.set_group(&[id], group)?;
    }
    Ok((("changed", ""), Some(id)))
}

impl ScriptsPage {
    pub(crate) fn on(clip: Option<ClipId>) -> ScriptsPage {
        ScriptsPage {
            clip: Cell::new(clip),
            ..ScriptsPage::default()
        }
    }

    fn with<T>(
        &self,
        window: &MainWindow,
        call: impl FnOnce(&mut Desk, &ScriptList, &VecModel<ScriptRow>) -> T,
    ) -> Option<T> {
        let mut desk = self.desk.borrow_mut();
        Some(call(desk.as_mut()?, &window.global(), &self.rows))
    }

    /// Does the work on the thread of the scripts. The answer is dropped if this page was left.
    fn ask<T: Send + 'static>(
        &self,
        view: &Rc<View>,
        work: impl FnOnce(&mut Scripts) -> T + Send + 'static,
        then: impl FnOnce(&Rc<View>, &ScriptsPage, &MainWindow, T) + Send + 'static,
    ) {
        let Some(serial) = view.serial(self) else {
            return;
        };
        let post = view.post.clone();
        let given = view.scripts.give(move |scripts| {
            let found = work(scripts);
            post(Box::new(move |view| {
                let page = view.still_open::<ScriptsPage>(serial);
                if let Some((page, window)) = page.zip(view.window()) {
                    then(view, &page, &window, found);
                    view.keys_changed();
                }
            }));
        });
        if given.is_err() {
            view.tell(Cause::Script, &Said::NoAnswer.sentence(&view.lang()));
        }
    }

    fn read(&self, view: &Rc<View>, then: fn(&ScriptsPage, &Rc<View>)) {
        let take = |page: &ScriptsPage, view: &Rc<View>, given: Option<Given>| {
            if let Some(window) = view.window() {
                page.with(&window, |desk, list, rows| {
                    desk.given = given;
                    desk.show(list, rows);
                });
            }
        };
        let Some(id) = self.clip.get() else {
            take(self, view, None);
            return then(self, view);
        };
        let hide = view.settings().hide_text;
        view.ask(
            self,
            move |store| Given::read(store, id, hide),
            move |view, page: &ScriptsPage, given| {
                take(page, view, given.and_then(Result::ok).flatten());
                then(page, view);
            },
        );
    }

    fn find(&self, view: &Rc<View>) {
        self.ask(view, finds(view), |_, page, window, found| {
            page.with(window, |desk, list, rows| desk.refill(list, rows, found));
            window.global::<ScriptList>().set_loading(false);
        });
    }

    fn run(&self, view: &Rc<View>, window: &MainWindow, name: String) {
        let begin = |desk: &mut Desk, list: &ScriptList, rows: &VecModel<ScriptRow>| {
            let given = desk.given.as_ref().map(|given| given.clip.clone());
            given.filter(|_| desk.begin(list, rows, &name))
        };
        let Some(given) = self.with(window, begin).flatten() else {
            return;
        };
        let wanted = Arc::new(());
        let is_wanted = Arc::downgrade(&wanted);
        self.wanted.replace(Some(wanted));
        let (thread, find) = (view.scripts.clone(), finds(view));
        self.ask(
            view,
            move |scripts| {
                let ran = thread.run(scripts, Use::Demand, &name, given.clone(), &is_wanted, None);
                let compared = compare_texts(&given, &ran);
                (ran, compared, find(scripts))
            },
            |_, page, window, (ran, compared, found)| {
                page.wanted.take();
                page.with(window, |desk, list, rows| {
                    desk.answered(list, rows, ran, compared, found);
                });
            },
        );
    }

    /// The person has answered the question.
    fn answer(&self, view: &Rc<View>, window: &MainWindow, yes: bool) {
        let question = self.with(window, |desk, list, _| desk.take_question(list));
        let Some(Pending { run, becomes }) = question.flatten() else {
            return;
        };
        let Run { name, given } = run;
        if !yes {
            return self.ended(view, name, ("kept", ""));
        }
        let Some(serial) = view.serial(self) else {
            return;
        };
        let work = move |store: &mut Store| -> Call {
            let applied = apply(store, &given, becomes.as_ref());
            Box::new(move |view| {
                let page = view.still_open::<ScriptsPage>(serial);
                let ended = match applied {
                    Ok((ended, clip)) => {
                        if let Some(page) = &page {
                            page.clip.set(clip);
                        }
                        ended
                    }
                    Err(e) => {
                        view.tell(Cause::NotDone, &sentence(&e.to_string()));
                        ("", "")
                    }
                };
                view.follow(News::Clips);
                if let Some(page) = page {
                    page.ended(view, name, ended);
                }
            })
        };
        view.send(Job::With(Box::new(work)));
    }

    /// The person has said whether a script may run from now on. `false` if that is not what is asked.
    fn allow(&self, view: &Rc<View>, window: &MainWindow, yes: bool) -> bool {
        let asked = self.with(window, |desk, list, _| desk.take_asked(list));
        let Some((name, question)) = asked.flatten() else {
            return false;
        };
        if !yes {
            self.switch(view, window, name, false);
            return true;
        }
        let find = finds(view);
        self.ask(
            view,
            move |scripts| (scripts.agree(&question), find(scripts)),
            |view, page, window, (agreed, found)| {
                page.with(window, |desk, list, rows| {
                    desk.refill(list, rows, found);
                    if let Err(e) = agreed {
                        let values = [("error", &*e.to_string())];
                        let said = view.lang().say("scripts.yes-failed", &values);
                        list.set_message(said.into());
                    }
                });
            },
        );
        true
    }

    fn ended(&self, view: &Rc<View>, name: String, (result, message): Applied) {
        self.ask(view, finds(view), move |view, page, window, found| {
            page.with(window, |desk, list, rows| {
                desk.ended(list, rows, &name, result, None, found);
                if !message.is_empty() {
                    list.set_message(view.lang().say(message, &[]).into());
                }
            });
        });
    }

    fn add_example(&self, view: &Rc<View>) {
        let (folder, find) = (view.dir.join(FOLDER), finds(view));
        self.ask(
            view,
            move |scripts| (add_example(&folder), find(scripts)),
            |view, page, window, (written, found)| {
                page.with(window, |desk, list, rows| {
                    desk.refill(list, rows, found);
                    if let Err(e) = written {
                        let values = [("error", &*e.to_string())];
                        let said = view.lang().say("scripts.example-failed", &values);
                        list.set_message(said.into());
                    }
                });
            },
        );
    }

    /// A copy with the rights of an administrator would lend them to the other program.
    fn may_open(view: &View) -> bool {
        if elevated() {
            let said = view.lang().say("paste.no-programs", &[]);
            view.tell(Cause::CommandRefused, &said);
        }
        !elevated()
    }

    /// Shows the marked script in its folder, or the folder itself while it is empty.
    fn open_folder(&self, view: &Rc<View>, window: &MainWindow) {
        if !Self::may_open(view) {
            return;
        }
        let folder = view.dir.join(FOLDER);
        let marked = self.with(window, |desk, list, rows| {
            let row = rows.row_data(list.get_current() as usize)?;
            desk.path(&row.help.label)
        });
        let made = move || {
            std::fs::create_dir_all(&folder)?;
            Ok(marked
                .flatten()
                .filter(|file| file.exists())
                .unwrap_or(folder))
        };
        view.ask_outside(
            self,
            made,
            |view, _: &ScriptsPage, place: io::Result<PathBuf>| {
                let opened = place.map_err(|e| e.to_string());
                let opened = opened.and_then(|at| open::mark(&at).map_err(|e| e.to_string()));
                if let Err(why) = opened {
                    let said = view.lang().say("paste.not-opened", &[("why", &why)]);
                    view.tell(Cause::NotDone, &said);
                }
            },
        );
    }

    fn edit(&self, view: &Rc<View>, window: &MainWindow, name: &str) {
        let path = self.with(window, |desk, _, _| desk.path(name)).flatten();
        let Some(path) = path.filter(|_| Self::may_open(view)) else {
            return;
        };
        let program = view.settings().outside_editor.text.map(PathBuf::from);
        view.ask_outside(
            self,
            move || external::show(&path, program.as_deref()),
            |view, _: &ScriptsPage, shown| {
                if let Err(e) = shown {
                    view.tell(Cause::NotDone, &e.sentence(&view.lang()));
                }
            },
        );
    }

    fn switch(&self, view: &Rc<View>, window: &MainWindow, name: String, on: bool) {
        let mut settings = view.settings();
        settings.scripts_off.retain(|off| *off != name);
        if !on {
            settings.scripts_off.push(name);
        }
        let off = settings.scripts_off.clone();
        self.with(window, |desk, list, rows| {
            desk.off = off;
            desk.show(list, rows);
        });
        view.change_settings(settings);
    }
}

impl Page for ScriptsPage {
    fn head(&self, lang: &Lang) -> Head {
        Head::Title(lang.say("screens.scripts", &[]))
    }

    fn show(self: Rc<Self>, view: &Rc<View>, window: &MainWindow, _: &str) {
        let settings = view.settings();
        let desk = Desk::new(view.lang(), allowed(&settings), settings.scripts_off);
        let list = window.global::<ScriptList>();
        list.set_loading(true);
        list.set_off(false);
        list.set_message("".into());
        list.set_current(0);
        list.set_rows(self.rows.clone().into());
        desk.set_words(&list);
        self.desk.replace(Some(desk));

        let (page, weak) = (Rc::downgrade(&self), Rc::downgrade(view));
        // Whatever a click or a key asks for.
        let on = move |call: &dyn Fn(&Rc<View>, &ScriptsPage, &MainWindow)| {
            if let (Some(view), Some(page)) = (weak.upgrade(), page.upgrade())
                && let Some(window) = view.window()
            {
                call(&view, &page, &window);
                view.keys_changed();
            }
        };
        let on = Rc::new(on);
        let asks = on.clone();
        list.on_run(move |name| {
            asks(&|view, page, window| page.run(view, window, name.to_string()))
        });
        let asks = on.clone();
        list.on_edit(move |name| asks(&|view, page, window| page.edit(view, window, &name)));
        let asks = on.clone();
        list.on_open_folder(move || asks(&|view, page, window| page.open_folder(view, window)));
        let asks = on.clone();
        list.on_add_example(move || asks(&|view, page, _| page.add_example(view)));
        let asks = on.clone();
        list.on_look(move |name| {
            asks(&|_, page, window| {
                page.with(window, |desk, list, _| desk.look(list, &name));
            });
        });
        let asks = on.clone();
        let answers = Rc::new(move |yes: bool| {
            asks(&|view, page, window| {
                if !page.allow(view, window, yes) {
                    page.answer(view, window, yes);
                }
            });
        });
        let says = answers.clone();
        list.on_apply(move || says(true));
        list.on_discard(move || answers(false));
        let asks = on.clone();
        list.on_close(move || {
            asks(&|view, page, window| {
                let asked = page.with(window, |desk, list, _| desk.take_asked(list));
                if asked.flatten().is_none() {
                    page.answer(view, window, false);
                }
            });
        });
        let asks = on.clone();
        list.on_switch(move |name, is_on| {
            asks(&|view, page, window| page.switch(view, window, name.to_string(), is_on));
        });
        let asks = on.clone();
        list.on_turn_on(move || {
            asks(&|view, _, _| {
                let mut settings = view.settings();
                settings.scripts = true;
                view.change_settings(settings);
            });
        });
        let asks = on.clone();
        list.on_open_setting(move || {
            asks(&|view, _, _| view.go_and_back(Screen::Settings, "outside-programs", ""));
        });
        list.on_marked_changed(move || on(&|_, _, _| {}));
        self.read(view, ScriptsPage::find);
    }

    fn leave(&self, _: &Rc<View>, window: &MainWindow) {
        self.wanted.take();
        // The question and the line of the clip hold what is in it.
        self.with(window, |desk, list, _| {
            desk.leave(list);
            list.set_selected("".into());
            list.set_message("".into());
        });
        self.desk.take();
        self.rows.set_vec(Vec::new());
    }

    fn keys(&self, view: &View, window: &MainWindow) -> Vec<KeyHint> {
        let lang = view.lang();
        let list = window.global::<ScriptList>();
        let hint = |key: &str, does: &str| KeyHint {
            id: SharedString::new(),
            key: readable(key).into(),
            action: lang.say(&format!("scripts.key.{does}"), &[]).into(),
            ..KeyHint::default()
        };
        [
            (list.get_can_run(), "Return", "run"),
            (list.get_can_look(), "Return", "look"),
            (list.get_can_edit(), "Shift+Return", "edit"),
            (list.get_can_switch(), "Space", "switch"),
        ]
        .into_iter()
        .filter(|(can, ..)| *can)
        .map(|(_, key, does)| hint(key, does))
        .collect()
    }

    fn follow(&self, view: &Rc<View>, window: &MainWindow, news: News) {
        match news {
            News::Settings => {
                let settings = view.settings();
                self.with(window, |desk, list, rows| {
                    desk.switches = allowed(&settings);
                    desk.off = settings.scripts_off;
                    desk.show(list, rows);
                });
                self.find(view);
            }
            // The answer to an open question looks at the clip again.
            News::Clips => self.read(view, |_, view| view.keys_changed()),
            // A script can have been edited in the program that was in front.
            News::Front => self.find(view),
            News::Hotkeys => {}
        }
    }
}
