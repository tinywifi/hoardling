//! "Read text in this image", without the window.

use hoardling_core::{Capture, ClipId, Format, Incoming};
use hoardling_sys::ocr::OcrError;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

const TITLE: &str = "Text from image";
const PNG: &str = "image/png";

#[cfg(windows)]
const NO_LANGUAGE: &str = "Windows has no language installed for reading text. Open Settings, \
    Time & language, Language & region, and add the language of the text with its text \
    recognition feature.";
#[cfg(not(windows))]
const NO_LANGUAGE: &str = "No language for reading text is installed. Open the system settings \
    and add the language of the text under Language & Region.";

/// The one reading that may be under way. The app keeps it, not the window, so
/// that closing the window leaves a job alone.
#[derive(Default)]
pub struct Reading(Option<(ClipId, Weak<AtomicBool>)>);

/// Holds the picture until the text is read. Dropping it frees the place for
/// the next job.
pub struct Job {
    png: Vec<u8>,
    cancel: Arc<AtomicBool>,
}

pub struct Finished {
    text: Result<String, OcrError>,
    cancel: Arc<AtomicBool>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// A new clip to store.
    Clip(Incoming),
    NoText,
    Cancelled,
    /// A sentence for the person.
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    Busy,
    NoPicture,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Refused::Busy => {
                "Another picture is still being read. Wait for it to finish, or cancel it."
            }
            Refused::NoPicture => "This clip holds no picture. Choose an image clip.",
        })
    }
}

impl Reading {
    /// A second job is refused while one is under way, not queued.
    pub fn start(&mut self, clip: ClipId, formats: Vec<Format>) -> Result<Job, Refused> {
        if self.working().is_some() {
            return Err(Refused::Busy);
        }
        let picture = formats.into_iter().find(|f| f.name == PNG);
        let png = picture.ok_or(Refused::NoPicture)?.data;
        let cancel = Arc::new(AtomicBool::new(false));
        self.0 = Some((clip, Arc::downgrade(&cancel)));
        Ok(Job { png, cancel })
    }

    /// The clip that is being read, from `start` until `Finished::outcome`.
    pub fn working(&self) -> Option<ClipId> {
        let (clip, cancel) = self.0.as_ref()?;
        (cancel.strong_count() > 0).then_some(*clip)
    }

    pub fn cancel(&self) {
        if let Some(cancel) = self.0.as_ref().and_then(|(_, c)| c.upgrade()) {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl Job {
    /// Blocks until the text is read, so call it on a worker thread. The app
    /// passes `reader::read_text`, which does the work in a child process.
    pub fn run(
        self,
        read: impl FnOnce(&[u8], &AtomicBool) -> Result<String, OcrError>,
    ) -> Finished {
        Finished {
            text: read(&self.png, &self.cancel),
            cancel: self.cancel,
        }
    }
}

impl Finished {
    /// Call it on the thread that calls `Reading::cancel`, just before storing,
    /// so that a cancel that came late still leaves no clip.
    pub fn outcome(self, at: i64) -> Outcome {
        if self.cancel.load(Ordering::Relaxed) {
            return Outcome::Cancelled;
        }
        match self.text {
            Ok(text) if text.trim().is_empty() => Outcome::NoText,
            Ok(text) => Outcome::Clip(Incoming {
                capture: Capture {
                    formats: vec![Format {
                        name: "text/plain".into(),
                        data: text.into_bytes(),
                    }],
                    source_app: None,
                    at,
                },
                group: Vec::new(),
                keep: false,
                title: Some(TITLE.into()),
            }),
            Err(OcrError::NoLanguage) => Outcome::Failed(NO_LANGUAGE.into()),
            Err(OcrError::BadImage) => Outcome::Failed(
                "This picture could not be read, or it is too large. Save it as a file, \
                 make it smaller and copy it again."
                    .into(),
            ),
            Err(OcrError::Failed(reason)) => {
                Outcome::Failed(format!("The text could not be read: {reason}. Try again."))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIP: ClipId = ClipId(7);
    // 2026-12-25 14:30:05 UTC.
    const AT: i64 = 1_798_209_005_250;
    const BYTES: &[u8] = b"\x89PNG\r\n\x1a\n\0\x01\r\n\xff not encoded again";

    fn picture() -> Vec<Format> {
        vec![Format {
            name: "image/png".into(),
            data: BYTES.to_vec(),
        }]
    }

    fn outcome_of(read: Result<String, OcrError>) -> Outcome {
        let job = Reading::default().start(CLIP, picture()).unwrap();
        job.run(|_, _| read).outcome(AT)
    }

    #[test]
    fn a_clip_without_a_picture_is_refused() {
        let text = vec![Format {
            name: "text/plain".into(),
            data: b"words".to_vec(),
        }];
        let started = Reading::default().start(CLIP, text);
        assert!(matches!(started, Err(Refused::NoPicture)));
    }

    #[test]
    fn read_text_becomes_a_new_clip() {
        let Outcome::Clip(clip) = outcome_of(Ok("first\nsecond".into())) else {
            panic!("no clip");
        };
        assert_eq!(clip.title.as_deref(), Some("Text from image"));
        assert_eq!(clip.capture.text(), Some("first\nsecond"));
        assert_eq!(clip.capture.at, AT);
        assert_eq!(clip.capture.source_app, None);
        assert_eq!(outcome_of(Ok(" \r\n\t".into())), Outcome::NoText);
    }

    #[test]
    fn cancel_leaves_no_clip() {
        let mut reading = Reading::default();
        // While the child runs.
        let job = reading.start(CLIP, picture()).unwrap();
        let finished = job.run(|_, cancel| {
            reading.cancel();
            assert!(cancel.load(Ordering::Relaxed));
            Err(OcrError::Failed("it was cancelled".into()))
        });
        assert_eq!(finished.outcome(AT), Outcome::Cancelled);
        // After the child was done, before the app stored anything.
        let job = reading.start(CLIP, picture()).unwrap();
        let finished = job.run(|_, _| Ok("words".into()));
        reading.cancel();
        assert_eq!(finished.outcome(AT), Outcome::Cancelled);
    }

    #[test]
    fn no_language_tells_what_to_install() {
        let Outcome::Failed(sentence) = outcome_of(Err(OcrError::NoLanguage)) else {
            panic!("not a failure");
        };
        assert!(sentence.contains("language"), "{sentence}");
        assert!(sentence.contains("settings"), "{sentence}");
        let Outcome::Failed(sentence) = outcome_of(Err(OcrError::BadImage)) else {
            panic!("not a failure");
        };
        assert!(sentence.contains("too large"), "{sentence}");
    }

    #[test]
    fn closing_the_window_keeps_the_job() {
        let mut reading = Reading::default();
        let job = reading.start(CLIP, picture()).unwrap();
        // Closing the window drops nothing the job needs, so even this is safe.
        drop(reading);
        let worker = std::thread::spawn(|| {
            job.run(|png, cancel| {
                assert_eq!(png, BYTES);
                assert!(!cancel.load(Ordering::Relaxed));
                Ok("words".into())
            })
        });
        assert!(matches!(
            worker.join().unwrap().outcome(AT),
            Outcome::Clip(_)
        ));
    }

    #[test]
    fn a_second_job_is_refused_until_the_first_is_over() {
        let mut reading = Reading::default();
        assert_eq!(reading.working(), None);
        let job = reading.start(CLIP, picture()).unwrap();
        assert_eq!(reading.working(), Some(CLIP));
        let second = reading.start(ClipId(8), picture());
        assert!(matches!(second, Err(Refused::Busy)));
        let finished = job.run(|_, _| Ok("words".into()));
        assert_eq!(reading.working(), Some(CLIP));
        finished.outcome(AT);
        assert_eq!(reading.working(), None);
        // A job that was never run, as when the worker could not take it.
        drop(reading.start(CLIP, picture()).unwrap());
        assert!(reading.start(ClipId(8), picture()).is_ok());
    }
}
