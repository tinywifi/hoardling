//! What a drag takes along: the clips as a paste would write them, and what Shift gives in their place.

use super::*;
use hoardling_core::text_export::safe_name;
use std::sync::atomic::Ordering;

const FILES: &str = "text/uri-list";
/// So many letters of a text become the name of its file.
const MOST_NAMED: usize = 50;

pub struct Carried {
    pub formats: Vec<Format>,
    /// See `Load::instead`.
    pub instead: Vec<Format>,
    pub file_name: Option<String>,
    /// The files with its pictures.
    pub pictures: Vec<PathBuf>,
    /// For the clips in it that go after one paste.
    pub wipes: Vec<Wipe>,
    /// Whether a program gets all of the clips, whatever it takes. It can take the other half than the
    /// system says in the end.
    pub is_whole: bool,
}

impl What {
    pub(crate) fn drags(&self) -> bool {
        matches!(self, What::Drag { .. })
    }

    /// Whether it does not matter which app was in front.
    pub(super) fn goes_anywhere(&self) -> bool {
        self.drags() || matches!(self, What::Copy)
    }

    /// Whether this is a drag that nobody waits for any more.
    pub(super) fn is_let_go(&self) -> bool {
        matches!(self, What::Drag { is_down, .. } if !is_down.load(Ordering::SeqCst))
    }
}

impl<F: Fn(Done)> Desk<'_, F> {
    pub(super) fn carry(
        &self,
        is_down: &Arc<AtomicBool>,
        title: Option<&str>,
    ) -> Result<Done, Done> {
        let mut pictures = Vec::new();
        match self.load(title, &mut pictures) {
            Ok(mut carried) => {
                carried.pictures = pictures;
                carried.wipes = self.marked.take();
                let is_down = is_down.clone();
                Ok(Done::Then(Box::new(move |view| {
                    view.begin_drag(&is_down, carried);
                })))
            }
            Err(why) => {
                if !pictures.is_empty() {
                    let _ = self.turn.jobs.send(Job::NotTaken(pictures));
                }
                // Whoever lets go at once sees by themselves that nothing was dragged.
                let is_seen = self.order.what.is_let_go() && !self.is_told.get();
                Err(if is_seen {
                    Done::Then(Box::new(|_| {}))
                } else {
                    why
                })
            }
        }
    }

    /// `pictures` gets the files that were made, also if it fails after them.
    fn load(&self, title: Option<&str>, pictures: &mut Vec<PathBuf>) -> Result<Carried, Done> {
        if let Some(why) = self.is_over() {
            return Err(self.given_up(why));
        }
        let settings = &self.order.settings;
        let is_only = self.order.clips.len() == 1;
        let (mut clips, mut short, mut files) = (Vec::new(), Vec::new(), Vec::new());
        for id in &self.order.clips {
            let clip = self.formats(*id)?;
            let mut other = clip.clone();
            if let Some(png) = take_picture(&mut other) {
                other.clear();
                match self.picture_file(png, true)? {
                    Ok(path) => {
                        other.push(address(to_uri(&path)));
                        pictures.push(path);
                    }
                    Err(e) => {
                        let why = self.no_file(&e);
                        // One picture is of use without a file, too.
                        if !is_only {
                            return Err(self.not_done(&why));
                        }
                    }
                }
            }
            let list = other.iter().find(|format| format.name == FILES);
            let list = list.map(|list| String::from_utf8_lossy(&list.data).trim().to_string());
            files.extend(list.filter(|list| !list.is_empty()));
            short.push(as_chosen(other, true, settings));
            clips.push(clip);
        }
        let all = clips.len();
        let (mut formats, texts) = if is_only {
            let clip = clips.pop().unwrap_or_default();
            (as_chosen(clip, false, settings).formats, all)
        } else {
            let clips = clips
                .into_iter()
                .map(|clip| Ok(as_chosen(clip, false, settings).formats));
            let joined = self.joined(clips, &settings.paste_separator)?;
            (joined.formats, all - joined.left_out)
        };
        let is_none_or_all = |clips: usize| clips == 0 || clips == all;
        let is_whole = is_none_or_all(texts) && is_none_or_all(files.len());
        let files = files.join("\r\n");
        if !files.is_empty() && !formats.iter().any(|format| format.name == FILES) {
            formats.push(address(files.clone()));
        }
        if formats.is_empty() {
            return Err(self.not_done(&self.order.why("empty")));
        }

        let (mut instead, mut is_whole_instead) = self.in_their_place(short)?;
        if instead.is_empty() {
            is_whole_instead = files.is_empty();
            instead = formats.clone();
            instead.retain(|format| format.name != FILES);
        }
        if instead.is_empty() {
            instead = plain(files);
        }
        Ok(Carried {
            file_name: text_of(&formats).and_then(|text| file_name(title, text)),
            formats,
            instead,
            pictures: Vec::new(),
            wipes: Vec::new(),
            is_whole: is_whole && is_whole_instead,
        })
    }

    /// Paths one per line, or texts as "Paste joined" puts them together. Also says whether that is all.
    fn in_their_place(&self, parts: Vec<paste_run::Combined>) -> Result<(Vec<Format>, bool), Done> {
        let is_only = parts.len() == 1;
        let separator = match parts.iter().all(|part| part.are_paths) {
            true => "\n",
            false => &self.order.settings.paste_separator,
        };
        let mut left_out: usize = parts.iter().map(|part| part.left_out).sum();
        let mut parts = parts.into_iter().map(|part| part.formats);
        let formats = if is_only {
            parts.next().unwrap_or_default()
        } else {
            let joined = self.joined(parts.map(Ok), separator)?;
            left_out += joined.left_out;
            joined.formats
        };
        Ok((formats, left_out == 0))
    }
}

fn address(files: String) -> Format {
    Format {
        name: FILES.into(),
        data: files.into(),
    }
}

/// The title, or the first words of the text.
fn file_name(title: Option<&str>, text: &str) -> Option<String> {
    let mut lines = title.into_iter().chain(text.lines()).map(str::trim);
    let line = lines.find(|line| !line.is_empty())?;
    let Some((end, next)) = line.char_indices().nth(MOST_NAMED) else {
        return Some(safe_name(line));
    };
    let name = &line[..end];
    let words = name.rfind(char::is_whitespace);
    let words = words.filter(|_| !next.is_whitespace()).unwrap_or(end);
    Some(safe_name(&name[..words]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_named_after_the_title_or_the_first_words() {
        let long = "The minutes of the meeting on Thursday, with all of the decisions";
        for (title, text, name) in [
            (None, "one", Some("one")),
            (None, "\n \t\r\n  two words \nand more", Some("two words")),
            (Some("a title"), "one", Some("a title")),
            (Some("  "), "one", Some("one")),
            (
                None,
                long,
                Some("The minutes of the meeting on Thursday, with all"),
            ),
            (None, &"ä".repeat(60), Some(&*"ä".repeat(50))),
            (None, "https://slint.dev/a?b", Some("https___slint.dev_a_b")),
            (None, "nul", Some("_nul")),
            (None, " \n ", None),
        ] {
            assert_eq!(file_name(title, text).as_deref(), name, "{title:?} {text}");
        }
    }
}
