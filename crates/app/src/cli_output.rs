use crate::cli::Command;
use crate::instance::Answer;
use hoardling_core::{Kind, Row};
use std::io::{self, Write};

// Enough to tell clips apart, and it keeps a line on one screen row or two.
const FIRST_WORDS: usize = 80;

/// The answer while the history waits for its password. A script can tell it from a clip that is not
/// there by the exit code.
pub const LOCKED: &str = "the history is locked. Unlock it in the window of Hoardling first";
const LOCKED_CODE: u8 = 3;

/// One line for each clip: id, age, kind and first words, with a tab between.
/// `now` is Unix time in milliseconds.
pub fn list(rows: &[Row], now: i64) -> Vec<u8> {
    let mut lines = Vec::new();
    for row in rows {
        let age = age(now.saturating_sub(row.used_at));
        let kind = match row.kind {
            Kind::Text => "text",
            Kind::Image => "image",
            Kind::Files => "files",
            Kind::Other => "other",
        };
        // Tabs and line breaks of a clip would break the line apart.
        let words = row.preview.split_whitespace().collect::<Vec<_>>().join(" ");
        let words: String = words.chars().take(FIRST_WORDS).collect();
        // Also for a pipe: `head`, `grep` and `less -R` hand it on to the terminal.
        let mut safe = Vec::new();
        let _ = write_escaped(&words, &mut safe);
        lines.extend(format!("{}\t{age}\t{kind}\t", row.id.0).into_bytes());
        lines.extend(safe);
        lines.push(b'\n');
    }
    lines
}

/// Splits off what `list` and `search` have to say beside their lines. It follows a NUL, which no
/// line holds.
pub fn split_note(command: &Command, answer: Answer) -> (Answer, Option<String>) {
    let lists = matches!(command, Command::List | Command::Search(_));
    match answer {
        Ok(mut bytes) if lists && bytes.contains(&0) => {
            let at = bytes.iter().position(|&b| b == 0).unwrap_or_default();
            let note = String::from_utf8_lossy(&bytes.split_off(at)[1..]).into_owned();
            (Ok(bytes), Some(note))
        }
        answer => (answer, None),
    }
}

fn age(milliseconds: i64) -> String {
    match milliseconds.max(0) / 1000 {
        s @ ..60 => format!("{s}s"),
        s @ ..3600 => format!("{}m", s / 60),
        s @ ..86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

/// Writes what the running Hoardling answered and returns the exit code.
/// `terminal` says whether `out` is one, where a clip must not steer it.
pub fn report(answer: Answer, terminal: bool, out: &mut impl Write, err: &mut impl Write) -> u8 {
    let failed = match answer {
        Err(message) => message,
        Ok(bytes) if terminal && str::from_utf8(&bytes).is_err() => {
            "this clip is not text, so it is not written to the terminal. \
             Send it to a file or a program, as with > picture.png"
                .into()
        }
        Ok(bytes) => {
            let written = match str::from_utf8(&bytes) {
                Ok(text) if terminal => write_escaped(text, out),
                _ => out.write_all(&bytes),
            };
            match written.and_then(|()| out.flush()) {
                Ok(()) => return 0,
                // The program that reads, such as `head`, has all it wanted.
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => return 0,
                Err(e) => format!("cannot write the output: {e}"),
            }
        }
    };
    // Nothing is left to tell if even this cannot be written.
    let _ = writeln!(err, "{failed}");
    if failed == LOCKED { LOCKED_CODE } else { 1 }
}

fn write_escaped(text: &str, out: &mut impl Write) -> io::Result<()> {
    let mut plain = 0;
    for (at, c) in text.char_indices() {
        let steers = match c {
            '\t' | '\n' => false,
            // Part of a Windows line break, where it moves nothing on its own.
            '\r' => text.as_bytes().get(at + 1) != Some(&b'\n'),
            // Marks that reorder what is shown, such as right-to-left override.
            '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' => true,
            '\u{2066}'..='\u{2069}' => true,
            c => c.is_control(),
        };
        if steers {
            out.write_all(&text.as_bytes()[plain..at])?;
            write!(out, "{}", c.escape_default())?;
            plain = at + c.len_utf8();
        }
    }
    out.write_all(&text.as_bytes()[plain..])
}
