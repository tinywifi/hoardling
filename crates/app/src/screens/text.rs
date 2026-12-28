use super::{Head, News, Page};
use crate::commands::Here;
use crate::commands::text::{add_clips, has_text, paste_text};
use crate::cues;
use crate::help;
use crate::keymap::{Keymap, readable};
use crate::lang::Lang;
use crate::palette::{Applies, Palette};
use crate::settings::TextChain;
use crate::view::View;
use crate::{
    Help, KeyHint, MainWindow, MainWindow as Frame, NamePart, TextTools, ToolRow, ToolText,
};
use hoardling_core::transform::{Transform, TransformError, chain};
use hoardling_core::{ClipId, Store};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::mem;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

include!("text_bench.rs");

/// The text tools, on the clip that was marked when they were asked for.
#[derive(Default)]
pub struct TextPage {
    /// None from the settings, where steps are put together on any text.
    asked: Option<(Here, &'static str)>,
    /// The clip whose text it is.
    from: Cell<Option<ClipId>>,
    bench: RefCell<Option<Rc<RefCell<Bench>>>>,
}

impl TextPage {
    pub(crate) fn on(here: Here, tool: &'static str) -> TextPage {
        TextPage {
            asked: Some((here, tool)),
            ..TextPage::default()
        }
    }

    fn bench(&self) -> Option<Rc<RefCell<Bench>>> {
        self.bench.borrow().clone()
    }

    /// What follows from a callback of the screen. The bench is free by now.
    fn after(&self, view: &Rc<View>, bench: &Rc<RefCell<Bench>>) {
        let (chains, saved, pasted) = {
            let mut bench = bench.borrow_mut();
            let (saved, pasted) = (mem::take(&mut bench.saved), mem::take(&mut bench.pasted));
            (bench.chains.clone(), saved, pasted)
        };
        let mut settings = view.settings();
        if settings.text_chain != chains {
            settings.text_chain = chains;
            view.change_settings(settings);
        }
        if let Some(from) = self.from.get() {
            add_clips(view, from, saved);
        }
        // The last, since it closes the window.
        for text in pasted {
            paste_text(view, text);
        }
    }

    fn read(&self, view: &Rc<View>, here: Here) {
        let tool = self.asked.as_ref().map(|(_, tool)| *tool);
        view.ask(
            self,
            move |store| {
                let mut clips = here.clips.iter().map(|row| row.id);
                let marked = clips.find_map(|id| Some((id, text_of(store, id)?)));
                match tool {
                    Some(_) => marked,
                    None => marked.or_else(|| newest_text(store)),
                }
            },
            move |view, page: &TextPage, found| {
                let (Some(bench), Some(window)) = (page.bench(), view.window()) else {
                    return;
                };
                let (from, plain) = found.flatten().unzip();
                page.from.set(from);
                let screen = window.global::<TextTools>();
                let at = {
                    let mut bench = bench.borrow_mut();
                    bench.code = plain
                        .as_deref()
                        .and_then(|t| t.lines().next())
                        .is_some_and(cues::is_code);
                    bench.text = plain;
                    bench.show_original(&screen);
                    if tool.is_none() && from.is_none() {
                        screen.set_empty(say(&bench.lang, "no-clip"));
                    }
                    bench.search(&screen, "");
                    tool.and_then(|tool| bench.tools.iter().position(|row| row.id == tool))
                };
                match at {
                    Some(at) => screen.invoke_pick(at as i32),
                    None => bench.borrow_mut().show(&screen),
                }
            },
        );
    }
}

fn text_of(store: &Store, id: ClipId) -> Option<String> {
    let formats = store.formats(id).ok()?;
    let plain = formats.into_iter().find(|f| f.name == "text/plain")?;
    String::from_utf8(plain.data).ok()
}

fn newest_text(store: &Store) -> Option<(ClipId, String)> {
    let mut before = None;
    loop {
        let rows = store.recent(100, before).ok()?;
        before = Some(rows.last()?.seq);
        let mut texts = rows.iter().filter(|row| has_text(row));
        let found = texts.find_map(|row| Some((row.id, text_of(store, row.id)?)));
        if found.is_some() {
            return found;
        }
    }
}

impl Page for TextPage {
    fn head(&self, lang: &Lang) -> Head {
        Head::Search(lang.say("screens.text", &[]))
    }

    fn show(self: Rc<Self>, view: &Rc<View>, window: &MainWindow, _: &str) {
        let chains = view.settings().text_chain;
        let bench = Rc::new(RefCell::new(Bench::new(None, chains, view.lang())));
        self.bench.replace(Some(bench.clone()));
        let here = match &self.asked {
            Some((here, _)) => here.clone(),
            None => view.marked_behind(),
        };
        let (weak, held) = (Rc::downgrade(view), Rc::downgrade(&bench));
        let page = Rc::downgrade(&self);
        connect(
            window,
            &bench,
            Rc::new(move || {
                let open = (weak.upgrade(), held.upgrade(), page.upgrade());
                if let (Some(view), Some(bench), Some(page)) = open {
                    page.after(&view, &bench);
                }
            }),
        );
        let weak = Rc::downgrade(view);
        window.global::<TextTools>().on_footer_changed(move || {
            if let Some(view) = weak.upgrade() {
                view.keys_changed();
            }
        });
        self.read(view, here);
    }

    fn leave(&self, _: &Rc<View>, window: &MainWindow) {
        self.bench.take();
        let screen = window.global::<TextTools>();
        // All of it can hold secrets.
        screen.set_tools(ModelRc::default());
        screen.set_original(ToolText::default());
        screen.set_result(ToolText::default());
        screen.set_line("".into());
        screen.set_failed_line("".into());
        screen.set_failure("".into());
        screen.set_empty("".into());
        screen.set_typed("".into());
        screen.set_steps(0);
        screen.set_ready(false);
        screen.set_current(-1);
        screen.set_told("".into());
        screen.set_naming(false);
    }

    fn keys(&self, view: &View, window: &MainWindow) -> Vec<KeyHint> {
        let lang = view.lang();
        let screen = window.global::<TextTools>();
        let hint = |key: &str, does: &str| KeyHint {
            id: SharedString::new(),
            key: readable(key).into(),
            action: lang.say(&format!("text-tools.key.{does}"), &[]).into(),
            ..KeyHint::default()
        };
        if screen.get_naming() {
            return vec![hint("Return", "keep")];
        }
        let mut hints = Vec::new();
        if screen.get_can_use() {
            hints.push(hint("Return", "paste"));
            hints.push(hint("Ctrl+S", "new-clip"));
            if screen.get_tool() {
                hints.push(hint("Ctrl+Return", "add-step"));
            }
        }
        let clear = screen.get_typed().is_empty();
        if clear && screen.get_steps() > 0 {
            hints.push(hint("Backspace", "take-back"));
        } else if clear && screen.get_own() {
            hints.push(hint("Delete", "remove"));
        }
        hints
    }

    fn follow(&self, view: &Rc<View>, window: &MainWindow, news: News) {
        let (News::Settings, Some(bench)) = (news, self.bench()) else {
            return;
        };
        let chains = view.settings().text_chain;
        // Its own change is on the screen already.
        let Ok(mut bench) = bench.try_borrow_mut() else {
            return;
        };
        if bench.chains != chains {
            bench.take_chains(&window.global(), chains);
        }
    }
}
