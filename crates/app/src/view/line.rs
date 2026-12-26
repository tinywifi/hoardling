//! What the command line asks of the history. Nothing is given that the window does not show.

use super::{Call, MOST_ROWS, View};
use crate::cli::Command;
use crate::cli_output;
use crate::clipboard::What;
use crate::commands::paste;
use crate::instance::Answer;
use crate::listing::{self, Wanted};
use crate::preview::hidden_line;
use crate::recording::Recording;
use crate::rows::Shows;
use crate::screens::News;
use crate::settings::Settings;
use crate::worker::{Job, now_ms};
use hoardling_core::{Added, Capture, ClipId, Format, Row, Store};
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::time::Instant;

/// How many clips `list` and `search` show.
const LISTED: usize = 100;

const NOT_OPEN: &str = "The history is not open";

impl View {
    /// `until` is when the command line stops waiting. Nothing is changed after that, since
    /// whoever asked was told that it was not done.
    pub(super) fn obey_history(
        self: &Rc<Self>,
        command: Command,
        until: Instant,
        tell: Sender<Answer>,
    ) {
        // A read of a closed history would also be told of in the window.
        if self.no_history.get() {
            let _ = tell.send(Err(NOT_OPEN.into()));
            return;
        }
        let settings = self.settings();
        match command {
            Command::List => self.answer(tell, move |store| listed(store, "", &settings)),
            Command::Search(words) => {
                self.answer(tell, move |store| listed(store, &words, &settings));
            }
            Command::Print(id) if settings.hide_text => {
                let _ = tell.send(Err(format!(
                    "clip {} is not printed while Hide clip text is on",
                    id.0
                )));
            }
            Command::Print(id) => self.answer(tell, move |store| printed(store, id)),
            Command::Copy(n) => self.with_row(n, until, tell, |view, row, tell| {
                paste::for_command_line(view, row.id, What::Copy, tell);
            }),
            Command::Paste(n) => self.with_row(n, until, tell, |view, row, tell| {
                let what = What::Paste {
                    plain: false,
                    enter: false,
                };
                paste::for_command_line(view, row.id, what, tell);
            }),
            Command::Add(_) if self.is_paused() => {
                let _ = tell.send(Err("Hoardling records nothing while it is paused".into()));
            }
            Command::Add(text) => self.add_text(text, until, tell),
            _ => {
                let _ = tell.send(Err("this version of Hoardling cannot do that yet".into()));
            }
        }
    }

    /// Answers from the thread of the history.
    fn answer(&self, tell: Sender<Answer>, look: impl FnOnce(&Store) -> Answer + Send + 'static) {
        self.send(Job::Read(Box::new(move |store| {
            let _ = tell.send(store.map_or_else(|| Err(NOT_OPEN.into()), look));
            Box::new(|_| {})
        })));
    }

    /// The clip with number `n` in the list as `list` prints it, from 1 at its top.
    fn with_row(
        &self,
        n: u32,
        until: Instant,
        tell: Sender<Answer>,
        then: impl FnOnce(&Rc<View>, Row, Sender<Answer>) + Send + 'static,
    ) {
        let settings = self.settings();
        self.send(Job::Read(Box::new(move |store| {
            let row = store
                .ok_or_else(|| NOT_OPEN.to_string())
                .and_then(|store| rows(store, "", &settings))
                .and_then(|rows| {
                    let row = rows.into_iter().nth(n as usize - 1);
                    row.ok_or_else(|| format!("there is no clip number {n}"))
                });
            match row {
                // Its questions can only be answered in the window.
                Ok(row) if row.template => {
                    let why = "this clip is a template, so use it from the window";
                    let _ = tell.send(Err(why.into()));
                    Box::new(|_| {})
                }
                Ok(row) => Box::new(move |view: &Rc<View>| {
                    if Instant::now() < until {
                        then(view, row, tell);
                    }
                }) as Call,
                Err(why) => {
                    let _ = tell.send(Err(why));
                    Box::new(|_| {})
                }
            }
        })));
    }

    fn add_text(&self, text: String, until: Instant, tell: Sender<Answer>) {
        let recording = Recording::new(&self.loaded.borrow(), self.lang());
        let refused = tell.clone();
        let add = Job::With(Box::new(move |store| {
            if Instant::now() >= until {
                return Box::new(|_| {});
            }
            let added = add(store, &recording, text);
            let is_added = added.is_ok();
            let _ = tell.send(added);
            Box::new(move |view: &Rc<View>| {
                if is_added {
                    view.follow(News::Clips);
                }
            })
        }));
        self.send(Job::OrElse(
            Box::new(add),
            Box::new(move |_| {
                let _ = refused.send(Err(NOT_OPEN.into()));
            }),
        ));
    }
}

/// As a tool of the window makes a clip.
fn add(store: &mut Store, recording: &Recording, text: String) -> Answer {
    if let Err(why) = recording.judge_text(&text) {
        return Err(why.unwrap_or_else(|| "this text cannot be recorded".into()));
    }
    let clip = Capture {
        formats: vec![Format {
            name: "text/plain".into(),
            data: text.into_bytes(),
        }],
        source_app: None,
        at: now_ms(),
        origin: Default::default(),
    };
    match store.add_made(&clip) {
        Ok(Added::TooLarge) => Err("this text is too large to be kept".into()),
        Ok(_) => Ok(Vec::new()),
        Err(e) => Err(recording.not_saved(&e.to_string())),
    }
}

/// The rows that the window has when it opens, so that a number means the same clip in both.
fn rows(store: &Store, words: &str, settings: &Settings) -> Result<Vec<Row>, String> {
    let wanted = Wanted {
        input: words.into(),
        limit: MOST_ROWS,
        kept_first: Shows::of(settings).kept_first,
        all_kept_first: settings.kept_first,
        ..Wanted::default()
    };
    Ok(listing::list(store, &wanted, 0)?.0.rows)
}

fn listed(store: &Store, words: &str, settings: &Settings) -> Answer {
    let mut rows = rows(store, words, settings)?;
    rows.truncate(LISTED);
    if settings.hide_text {
        for row in &mut rows {
            row.preview = hidden_line(row);
        }
    }
    Ok(cli_output::list(&rows, now_ms()))
}

/// The text of a clip, or else its picture, or else the names of its files.
fn printed(store: &Store, id: ClipId) -> Answer {
    let text = |e: hoardling_core::Error| e.to_string();
    if store.row(id).map_err(text)?.is_none() {
        return Err(format!("there is no clip {}", id.0));
    }
    let mut formats = store.formats(id).map_err(text)?;
    let kinds = ["text/plain", "image/png", "text/uri-list"];
    let at = kinds
        .iter()
        .find_map(|kind| formats.iter().position(|format| format.name == *kind));
    match at {
        Some(at) => Ok(formats.swap_remove(at).data),
        None => Err(format!("clip {} has nothing that can be printed", id.0)),
    }
}
