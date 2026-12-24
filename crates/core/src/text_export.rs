use std::io::{self, Write};

use crate::archive::Entry;
use crate::transform::timestamp;

pub enum TextFormat {
    /// The separator stands between clips, not after the last one.
    Lines {
        separator: String,
    },
    Csv,
}

pub struct TextExport<W: Write> {
    w: W,
    format: TextFormat,
    empty: bool,
}

impl<W: Write> TextExport<W> {
    pub fn new(mut w: W, format: TextFormat) -> io::Result<Self> {
        if matches!(format, TextFormat::Csv) {
            // Excel takes a file for UTF-8 only if it starts with this mark.
            w.write_all("\u{feff}time,app,group,title,text\r\n".as_bytes())?;
        }
        Ok(Self {
            w,
            format,
            empty: true,
        })
    }

    /// Returns false if the clip has no text, or only blank text, and was left out.
    pub fn add(&mut self, e: &Entry) -> io::Result<bool> {
        let text = data(e, "text/plain").and_then(|d| std::str::from_utf8(d).ok());
        let Some(text) = text.filter(|t| !t.trim().is_empty()) else {
            return Ok(false);
        };
        match &self.format {
            TextFormat::Lines { separator } => {
                if !self.empty {
                    self.w.write_all(separator.as_bytes())?;
                }
                self.w.write_all(text.as_bytes())?;
            }
            TextFormat::Csv => {
                let time = time_with_seconds(e.used_at, 0).replace(' ', "T") + "Z";
                let app = e.source_app.as_deref().unwrap_or_default();
                let title = e.title.as_deref().unwrap_or_default();
                for value in [&time, app, &e.group.join("/"), title] {
                    write_cell(&mut self.w, value)?;
                    self.w.write_all(b",")?;
                }
                write_cell(&mut self.w, text)?;
                self.w.write_all(b"\r\n")?;
            }
        }
        self.empty = false;
        Ok(true)
    }

    pub fn finish(mut self) -> io::Result<W> {
        self.w.flush()?;
        Ok(self.w)
    }
}

// Copied text can come from anywhere, and a spreadsheet would run it as a
// formula. The apostrophe makes it text. Plain numbers are harmless.
fn write_cell(w: &mut impl Write, text: &str) -> io::Result<()> {
    let formula = text
        .trim_start()
        .starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠'])
        && text.trim().parse::<f64>().is_err();
    let guard = if formula { "'" } else { "" };
    write!(w, "\"{guard}{}\"", text.replace('"', "\"\""))
}

fn data<'a>(e: &'a Entry, name: &str) -> Option<&'a [u8]> {
    let format = e.formats.iter().find(|f| f.name == name)?;
    Some(&format.data)
}

fn time_with_seconds(unix_ms: i64, offset_minutes: i32) -> String {
    let seconds = unix_ms.div_euclid(1000).rem_euclid(60);
    format!("{}:{seconds:02}", timestamp(unix_ms, offset_minutes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Format;

    // 2026-12-25 14:30:05 UTC.
    const AT: i64 = 1_798_209_005_250;

    fn entry(formats: &[(&str, &[u8])]) -> Entry {
        Entry {
            formats: formats
                .iter()
                .map(|(name, data)| Format {
                    name: name.to_string(),
                    data: data.to_vec(),
                })
                .collect(),
            source_app: None,
            used_at: AT,
            title: None,
            group: Vec::new(),
            keep: false,
        }
    }

    fn text(text: &str) -> Entry {
        entry(&[("text/plain", text.as_bytes())])
    }

    fn export(format: TextFormat, entries: &[Entry]) -> String {
        let mut out = TextExport::new(Vec::new(), format).unwrap();
        for e in entries {
            assert!(out.add(e).unwrap());
        }
        String::from_utf8(out.finish().unwrap()).unwrap()
    }

    fn read_csv(text: &str) -> Vec<Vec<String>> {
        let mut rows = Vec::new();
        let mut row = Vec::new();
        let mut cell = String::new();
        let mut quoted = false;
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '"' if quoted && chars.peek() == Some(&'"') => {
                    chars.next();
                    cell.push('"');
                }
                '"' => quoted = !quoted,
                ',' if !quoted => row.push(std::mem::take(&mut cell)),
                '\r' if !quoted => {}
                '\n' if !quoted => {
                    row.push(std::mem::take(&mut cell));
                    rows.push(std::mem::take(&mut row));
                }
                c => cell.push(c),
            }
        }
        assert!(!quoted && cell.is_empty() && row.is_empty());
        rows
    }

    #[test]
    fn csv_has_the_expected_bytes() {
        let mut e = text("say \"hi\"");
        e.source_app = Some("Notes".to_string());
        e.group = vec!["Work".to_string(), "Bills".to_string()];
        assert_eq!(
            export(TextFormat::Csv, &[e]),
            "\u{feff}time,app,group,title,text\r\n\
             \"2026-12-25T14:30:05Z\",\"Notes\",\"Work/Bills\",\"\",\"say \"\"hi\"\"\"\r\n"
        );
    }

    #[test]
    fn csv_with_quotes_and_line_breaks_reads_back() {
        let hard = "a,\"b\"\r\nc\nd\r;\t\"\"\" zero\u{200b}width, žluťoučký 日本 🙂\n";
        let mut first = text(hard);
        first.title = Some("one, \"two\"\nthree".to_string());
        let rows = read_csv(
            export(TextFormat::Csv, &[first, text("second")])
                .strip_prefix('\u{feff}')
                .unwrap(),
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], ["time", "app", "group", "title", "text"]);
        assert_eq!(rows[1][3], "one, \"two\"\nthree");
        assert_eq!(rows[1][4], hard);
        assert_eq!(rows[2][4], "second");
    }

    #[test]
    fn copied_text_does_not_become_a_formula() {
        let cell = |t: &str| {
            let csv = export(TextFormat::Csv, &[text(t)]);
            read_csv(&csv)[1][4].clone()
        };
        for t in [
            "=1+1",
            "+cmd|' /c calc'!A0",
            "-2+3",
            "@SUM(A1)",
            "\t=1+1",
            "＝1+1",
        ] {
            assert_eq!(cell(t), format!("'{t}"));
        }
        for t in ["-5", "+1.5", "a=b", "\tindented", "'quoted'"] {
            assert_eq!(cell(t), t);
        }
        let mut e = text("x");
        e.title = Some("=1+1".to_string());
        assert_eq!(read_csv(&export(TextFormat::Csv, &[e]))[1][3], "'=1+1");
    }

    #[test]
    fn separator_stands_between_clips_only() {
        let format = || TextFormat::Lines {
            separator: "\n--\n".to_string(),
        };
        let clips = [text("=a \"b\""), text("c\n"), text("d")];
        assert_eq!(export(format(), &clips), "=a \"b\"\n--\nc\n\n--\nd");
        assert_eq!(export(format(), &[]), "");
    }

    #[test]
    fn clip_without_text_is_counted_as_skipped() {
        for format in [
            TextFormat::Csv,
            TextFormat::Lines {
                separator: "\n".to_string(),
            },
        ] {
            let mut out = TextExport::new(Vec::new(), format).unwrap();
            let before = out.w.len();
            for e in [
                entry(&[("image/png", b"png")]),
                entry(&[("text/plain", b" \n"), ("image/png", b"png")]),
                entry(&[("text/plain", b"\xff\xfe")]),
                entry(&[]),
            ] {
                assert!(!out.add(&e).unwrap());
            }
            assert_eq!(out.w.len(), before);
            assert!(out.add(&text("a")).unwrap());
            assert!(out.w.len() > before);
        }
    }
}
