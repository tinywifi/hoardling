use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::archive::Entry;
use crate::transform::timestamp;

const MAX_NAME_BYTES: usize = 120;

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

/// Writes the stored PNG into a folder per group and returns its path, or
/// `None` if the clip has no image. Existing files are never replaced.
pub fn save_image(
    folder: &Path,
    e: &Entry,
    utc_offset_minutes: i32,
) -> io::Result<Option<PathBuf>> {
    let Some(png) = data(e, "image/png") else {
        return Ok(None);
    };
    let mut dir = folder.to_path_buf();
    dir.extend(e.group.iter().map(|level| safe_name(level)));
    fs::create_dir_all(&dir)?;

    let time = time_with_seconds(e.used_at, utc_offset_minutes).replace(':', ".");
    let mut path = dir.join(format!("{time}.png"));
    let mut number = 1;
    let mut file = loop {
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                number += 1;
                path.set_file_name(format!("{time} ({number}).png"));
            }
            opened => break opened?,
        }
    };
    if let Err(e) = file.write_all(png) {
        // Half an image would look like a finished export.
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(e);
    }
    Ok(Some(path))
}

/// Turns any text into one file or folder name that Windows and macOS accept.
pub fn safe_name(text: &str) -> String {
    let name = text.replace(|c: char| c.is_control() || r#"<>:"/\|?*"#.contains(c), "_");
    // Windows drops dots and spaces at the end, which would change the name.
    let name = name[..name.floor_char_boundary(MAX_NAME_BYTES)].trim_end_matches(['.', ' ']);
    if name.is_empty() || is_reserved(name) {
        format!("_{name}")
    } else {
        name.to_string()
    }
}

// Windows opens a device for these names, whatever the extension.
fn is_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    let stem = stem.trim_end().to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    let port = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    port.is_some_and(|n| {
        let mut n = n.chars();
        matches!(n.next(), Some('0'..='9' | '¹' | '²' | '³')) && n.next().is_none()
    })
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
    use std::fs;
    use std::path::Component;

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

    fn image(data: &[u8], group: &[&str]) -> Entry {
        let mut e = entry(&[("image/png", data)]);
        e.group = group.iter().map(|g| g.to_string()).collect();
        e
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

    #[test]
    fn image_names_do_not_collide() {
        let dir = tempfile::tempdir().unwrap();
        let taken = dir.path().join("2026-12-25 15.30.05.png");
        fs::write(&taken, "mine").unwrap();
        let mut names = Vec::new();
        for data in [b"one", b"two"] {
            let path = save_image(dir.path(), &image(data, &[]), 60)
                .unwrap()
                .unwrap();
            assert_eq!(fs::read(&path).unwrap(), data);
            names.push(path.file_name().unwrap().to_str().unwrap().to_string());
        }
        assert_eq!(
            names,
            ["2026-12-25 15.30.05 (2).png", "2026-12-25 15.30.05 (3).png"]
        );
        assert_eq!(fs::read(&taken).unwrap(), b"mine");
    }

    #[test]
    fn image_goes_into_the_folder_of_its_group() {
        let dir = tempfile::tempdir().unwrap();
        let path = save_image(dir.path(), &image(b"x", &["Work", "a/b"]), 0)
            .unwrap()
            .unwrap();
        let expected = dir.path().join("Work").join("a_b");
        assert_eq!(path, expected.join("2026-12-25 14.30.05.png"));
    }

    #[test]
    fn group_name_cannot_leave_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("out");
        for group in [
            &[".."][..],
            &["..", ".."],
            &["../.."],
            &["..\\.."],
            &["/etc"],
            &["C:\\Windows"],
            &["C:"],
            &["a", ".. ", ". ."],
            &["."],
            &[""],
            &["\0"],
        ] {
            let path = save_image(&folder, &image(b"x", group), 0)
                .unwrap()
                .unwrap();
            let inside = path.strip_prefix(&folder).unwrap();
            assert_eq!(inside.components().count(), group.len() + 1, "{group:?}");
            assert!(
                inside
                    .components()
                    .all(|c| matches!(c, Component::Normal(_))),
                "{group:?}"
            );
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn reserved_names_are_changed() {
        for (name, safe) in [
            ("CON", "_CON"),
            ("con.txt", "_con.txt"),
            ("nul ", "_nul"),
            ("Aux .tar.gz", "_Aux .tar.gz"),
            ("COM1", "_COM1"),
            ("lpt².log", "_lpt².log"),
            ("CONOUT$", "_CONOUT$"),
            ("Console", "Console"),
            ("COM10", "COM10"),
            ("a.con", "a.con"),
        ] {
            assert_eq!(safe_name(name), safe);
        }
    }

    #[test]
    fn the_system_keeps_safe_names_as_they_are() {
        let dir = tempfile::tempdir().unwrap();
        let mut names: Vec<String> = [
            "con",
            "nul.txt",
            "Aux .tar.gz",
            "COM¹",
            "CONIN$",
            "a:b",
            "end. .",
            "..",
            "日本 🙂",
        ]
        .map(safe_name)
        .to_vec();
        for name in &names {
            fs::write(dir.path().join(name), name).unwrap();
        }
        let mut found: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        found.sort();
        assert_eq!(found, names);
    }

    #[test]
    fn unsafe_characters_are_replaced() {
        for (name, safe) in [
            ("a/b\\c:d*e?f\"g<h>i|j", "a_b_c_d_e_f_g_h_i_j"),
            ("tab\tline\nend\u{7f}", "tab_line_end_"),
            ("Invoices 2026. . ", "Invoices 2026"),
            ("..", "_"),
            ("", "_"),
            (".config", ".config"),
            ("Überblick 日本 🙂", "Überblick 日本 🙂"),
        ] {
            assert_eq!(safe_name(name), safe);
        }
    }

    #[test]
    fn long_names_are_cut_between_characters() {
        let name = safe_name(&"日".repeat(1000));
        assert!(name.len() <= 120 && name.chars().all(|c| c == '日'));
        assert_eq!(
            safe_name(&format!("{}. .{}", "a".repeat(117), "b".repeat(9))),
            "a".repeat(117)
        );
    }

    #[test]
    fn image_bytes_are_the_stored_ones() {
        let dir = tempfile::tempdir().unwrap();
        let data: Vec<u8> = b"\x89PNG\r\n\x1a\n"
            .iter()
            .copied()
            .chain(0..=255)
            .chain(*b"\r\n\n\0")
            .collect();
        let path = save_image(dir.path(), &image(&data, &[]), 0)
            .unwrap()
            .unwrap();
        assert_eq!(fs::read(path).unwrap(), data);
    }

    #[test]
    fn clip_without_an_image_makes_no_folder() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = text("a");
        e.group = vec!["Work".to_string()];
        assert!(save_image(dir.path(), &e, 0).unwrap().is_none());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
