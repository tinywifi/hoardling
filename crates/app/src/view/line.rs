//! What the command line asks of the history. Nothing is given that the window does not show.

use super::{Call, View};
use crate::cli::Command;
use crate::cli_output::{self, LOCKED};
use crate::clipboard::What;
use crate::commands::paste;
use crate::instance::Answer;
use crate::preview::hidden_line;
use crate::recording::Recording;
use crate::screens::News;
use crate::worker::{Job, now_ms};
use hoardling_core::{Added, Capture, ClipId, Format, Query, Store};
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
            let _ = tell.send(Err(self.why_closed().into()));
            return;
        }
        let hides = self.loaded.borrow().settings.hide_text;
        match command {
            Command::List => self.answer(tell, move |store| listed(store, "", hides)),
            Command::Search(words) => {
                self.answer(tell, move |store| listed(store, &words, hides));
            }
            Command::Print(id) if hides => {
                let _ = tell.send(Err(format!(
                    "clip {} is not printed while Hide clip text is on",
                    id.0
                )));
            }
            Command::Print(id) => self.answer(tell, move |store| printed(store, id)),
            Command::Copy(id) => self.use_clip(id, What::Copy, tell),
            Command::Paste(id) => {
                let what = What::Paste {
                    plain: false,
                    enter: false,
                };
                self.use_clip(id, what, tell);
            }
            Command::Add(_) if self.is_paused() => {
                let _ = tell.send(Err("Hoardling records nothing while it is paused".into()));
            }
            Command::Add(text) => self.add_text(text, until, tell),
            _ => {
                let _ = tell.send(Err("this version of Hoardling cannot do that yet".into()));
            }
        }
    }

    pub(super) fn why_closed(&self) -> &'static str {
        match self.lock.waits_for_password() {
            true => LOCKED,
            false => NOT_OPEN,
        }
    }

    /// Answers from the thread of the history.
    fn answer(&self, tell: Sender<Answer>, look: impl FnOnce(&Store) -> Answer + Send + 'static) {
        self.send(Job::Read(Box::new(move |store| {
            let Some(store) = store else {
                return closed(tell);
            };
            let _ = tell.send(look(store));
            Box::new(|_| {})
        })));
    }

    fn use_clip(&self, id: ClipId, what: What, tell: Sender<Answer>) {
        // Now, not once the history has answered: the person may be elsewhere by then, and what
        // comes too late is refused.
        let aim = self.aim();
        self.send(Job::Read(Box::new(move |store| {
            let Some(store) = store else {
                return closed(tell);
            };
            let row = store
                .row(id)
                .map_err(|e| e.to_string())
                .and_then(|row| row.ok_or_else(|| format!("there is no clip {}", id.0)));
            let why = match row {
                // Its questions can only be answered in the window.
                Ok(row) if row.template => {
                    "this clip is a template, so use it from the window".into()
                }
                Ok(_) => {
                    return Box::new(move |view: &Rc<View>| {
                        paste::for_command_line(view, id, what, aim, tell);
                    }) as Call;
                }
                Err(why) => why,
            };
            let _ = tell.send(Err(why));
            Box::new(|_| {})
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
        self.send(Job::OrElse(Box::new(add), closed(refused)));
    }
}

/// The history was closed after the command was taken.
fn closed(tell: Sender<Answer>) -> Call {
    Box::new(move |view| {
        let _ = tell.send(Err(view.why_closed().into()));
    })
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

/// The newest clips, or the newest that match.
fn listed(store: &Store, words: &str, hides: bool) -> Answer {
    let now = now_ms();
    let query = Query::parse(words, now, hoardling_sys::utc_offset_minutes(now));
    let query = query.map_err(|e| e.to_string())?;
    // One more than is shown, to know whether there are more.
    let found = store.search_report(&query, LISTED as u32 + 1);
    let found = found.map_err(|e| e.to_string())?;
    let mut rows = found.rows;
    let mut note = Vec::new();
    if found.cut_short {
        note.push("the search did not get through every clip, so a clip may be missing".into());
    }
    if rows.len() > LISTED {
        rows.truncate(LISTED);
        note.push(format!(
            "only the newest {LISTED} are shown, there are more"
        ));
    }
    if hides {
        for row in &mut rows {
            row.preview = hidden_line(row);
        }
    }
    let mut lines = cli_output::list(&rows, now);
    if !note.is_empty() {
        // `cli_output::split_note` takes it off again.
        lines.push(0);
        lines.extend(note.join("\n").into_bytes());
    }
    Ok(lines)
}

/// The text of a clip, or else its picture, or else the addresses of its files.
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
