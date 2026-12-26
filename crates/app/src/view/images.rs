//! The picture of a clip, and a file of it.

use super::{Call, View, sentence};
use crate::commands::Here;
use crate::images::{self, SaveError};
use crate::worker::Job;
use hoardling_core::{ClipId, Format};
use hoardling_sys::{Error, utc_offset_minutes};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::{io, mem};

/// Gets the file that the person picked, or `None` when they picked none.
pub type Chosen = Box<dyn FnOnce(Result<Option<PathBuf>, Error>) + Send>;

#[derive(Default)]
pub(super) struct Images {
    /// The person is being asked for a file.
    choosing: Cell<bool>,
    pub(super) under_way: UnderWay,
}

/// Threads that Hoardling does not end without.
#[derive(Clone, Default)]
pub(super) struct UnderWay(Arc<Mutex<Vec<JoinHandle<()>>>>);

impl UnderWay {
    fn start(&self, name: &str, work: impl FnOnce() + Send + 'static) -> io::Result<()> {
        let thread = thread::Builder::new().name(name.into()).spawn(work)?;
        let mut threads = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        threads.retain(|thread| !thread.is_finished());
        threads.push(thread);
        Ok(())
    }

    pub(super) fn is_empty(&self) -> bool {
        let threads = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        threads.iter().all(JoinHandle::is_finished)
    }

    /// Never on the UI thread, since a drive can be slow.
    pub(super) fn wait(&self) {
        let threads = mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner));
        for thread in threads {
            let _ = thread.join();
        }
    }
}

impl View {
    /// The system asks for a new file with this name. When this fails, `then` never runs.
    pub(crate) fn choose_file(&self, _new_name: &str, _then: Chosen) -> Result<(), Error> {
        Err(Error::Os("no file can be chosen here yet".into()))
    }

    fn with_formats(
        &self,
        clip: ClipId,
        then: impl FnOnce(&Rc<View>, Vec<Format>) + Send + 'static,
    ) {
        self.send(Job::Read(Box::new(move |store| {
            let Some(store) = store else {
                return Box::new(|_| {});
            };
            let formats = store.formats(clip);
            Box::new(move |view| match formats {
                Ok(formats) => then(view, formats),
                Err(e) => view.tell(&sentence(&e.to_string())),
            })
        })));
    }

    /// `choose` asks the person for a new file with this name.
    pub fn save_picture(
        &self,
        here: &Here,
        choose: impl FnOnce(&View, &str, Chosen) -> Result<(), Error> + Send + 'static,
    ) {
        let [row] = &here.clips[..] else { return };
        let name = images::suggested_name(row.used_at, utc_offset_minutes(row.used_at));
        // Before the person is asked, since the clip can be gone when they have answered.
        self.with_formats(row.id, move |view, formats| {
            if view.images.choosing.replace(true) {
                return;
            }
            let post = view.post.clone();
            let then = move |chosen| {
                post(Box::new(move |view: &Rc<View>| {
                    view.on_file_chosen(chosen, formats);
                }));
            };
            if let Err(e) = choose(view, &name, Box::new(then)) {
                view.on_file_chosen(Err(e), Vec::new());
            }
        });
    }

    fn on_file_chosen(&self, chosen: Result<Option<PathBuf>, Error>, formats: Vec<Format>) {
        self.images.choosing.set(false);
        match chosen {
            // The system has asked before it gave the name of a file that is there.
            Ok(Some(path)) => self.write_picture(move || images::save(&path, &formats, true)),
            Ok(None) => {}
            Err(e) => self.tell(&sentence(&e.to_string())),
        }
    }

    /// Hoardling does not end before `save` has.
    pub fn write_picture(&self, save: impl FnOnce() -> Result<(), SaveError> + Send + 'static) {
        let post = self.post.clone();
        let work = move || {
            let saved = save();
            let told: Call = Box::new(move |view| view.on_picture_saved(saved));
            post(told);
        };
        if let Err(e) = self.images.under_way.start("picture", work) {
            self.on_picture_saved(Err(SaveError::Failed(e)));
        }
    }

    fn on_picture_saved(&self, saved: Result<(), SaveError>) {
        let lang = self.lang();
        self.tell(&match saved {
            Ok(()) => lang.say("images.saved", &[]),
            Err(e) => e.said(&lang),
        });
    }
}
