const PREVIEW_CHARS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClipId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Image,
    Files,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Format {
    pub name: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capture {
    pub formats: Vec<Format>,
    pub source_app: Option<String>,
    /// Unix time in milliseconds.
    pub at: i64,
}

impl Capture {
    pub fn kind(&self) -> Kind {
        if self.format("text/uri-list").is_some() {
            return Kind::Files;
        }
        if self.text().is_some_and(|t| !t.trim().is_empty()) {
            return Kind::Text;
        }
        if self.format("image/png").is_some() {
            return Kind::Image;
        }
        if self.text().is_some() {
            return Kind::Text;
        }
        Kind::Other
    }

    pub fn text(&self) -> Option<&str> {
        std::str::from_utf8(self.format("text/plain")?).ok()
    }

    pub fn preview(&self) -> String {
        match self.kind() {
            Kind::Text => one_line(self.text().unwrap_or_default()),
            Kind::Files => self.files_preview(),
            Kind::Image => self.image_preview(),
            Kind::Other => self.other_names().join(", "),
        }
    }

    pub fn hash(&self) -> [u8; 32] {
        let kind = self.kind();
        let mut h = blake3::Hasher::new();
        h.update(&[kind as u8]);
        match kind {
            Kind::Text => {
                h.update(self.format("text/plain").unwrap_or_default());
            }
            Kind::Image => {
                h.update(self.format("image/png").unwrap_or_default());
            }
            Kind::Files => {
                h.update(self.format("text/uri-list").unwrap_or_default());
            }
            Kind::Other => self.hash_all(&mut h),
        }
        *h.finalize().as_bytes()
    }

    fn format(&self, name: &str) -> Option<&[u8]> {
        self.formats
            .iter()
            .find(|f| f.name == name)
            .map(|f| f.data.as_slice())
    }

    fn other_names(&self) -> Vec<&str> {
        self.formats.iter().map(|f| f.name.as_str()).collect()
    }

    fn hash_all(&self, h: &mut blake3::Hasher) {
        let mut sorted: Vec<&Format> = self.formats.iter().collect();
        sorted.sort_by(|a, b| a.name.cmp(&b.name));
        for f in sorted {
            // Lengths keep ("ab", "c") apart from ("a", "bc").
            h.update(&(f.name.len() as u64).to_le_bytes());
            h.update(f.name.as_bytes());
            h.update(&(f.data.len() as u64).to_le_bytes());
            h.update(&f.data);
        }
    }

    fn files_preview(&self) -> String {
        let list = self.format("text/uri-list").unwrap_or_default();
        let list = String::from_utf8_lossy(list);
        let mut uris = list
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'));
        let Some(first) = uris.next() else {
            return String::new();
        };
        let name = file_name(first);
        match uris.count() {
            0 => name,
            n => format!("{name} and {n} more"),
        }
    }

    fn image_preview(&self) -> String {
        match self.format("image/png").and_then(png_size) {
            Some((w, h)) => format!("Image {w}x{h}"),
            None => "Image".to_string(),
        }
    }
}

fn one_line(text: &str) -> String {
    let mut out = String::new();
    let mut chars = 0;
    for word in text.split_whitespace() {
        if !out.is_empty() {
            if chars + 1 >= PREVIEW_CHARS {
                break;
            }
            out.push(' ');
            chars += 1;
        }
        for c in word.chars() {
            if chars == PREVIEW_CHARS {
                return out;
            }
            out.push(c);
            chars += 1;
        }
        if chars == PREVIEW_CHARS {
            break;
        }
    }
    out
}

fn file_name(uri: &str) -> String {
    let path = uri.strip_prefix("file://").unwrap_or(uri);
    let name = path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path);
    percent_decode(name)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok());
        match (bytes[i], hex.and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(b)) => {
                out.push(b);
                i += 3;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn png_size(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 24 || &data[..8] != b"\x89PNG\r\n\x1a\n" || &data[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(data[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(data[20..24].try_into().ok()?);
    Some((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(name: &str, data: &[u8]) -> Format {
        Format {
            name: name.to_string(),
            data: data.to_vec(),
        }
    }

    fn capture(formats: Vec<Format>) -> Capture {
        Capture {
            formats,
            source_app: None,
            at: 0,
        }
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        b.extend(w.to_be_bytes());
        b.extend(h.to_be_bytes());
        b
    }

    #[test]
    fn files_win_over_text() {
        let c = capture(vec![
            fmt("text/plain", b"a.txt"),
            fmt("text/uri-list", b"file:///tmp/a.txt\r\n"),
        ]);
        assert_eq!(c.kind(), Kind::Files);
    }

    #[test]
    fn text_wins_over_image() {
        let c = capture(vec![fmt("image/png", &png(1, 1)), fmt("text/plain", b"12")]);
        assert_eq!(c.kind(), Kind::Text);
    }

    #[test]
    fn preview_is_one_line() {
        let c = capture(vec![fmt("text/plain", "  a\n\n\tb  ".as_bytes())]);
        assert_eq!(c.preview(), "a b");
    }

    #[test]
    fn preview_cuts_on_char_boundary() {
        let text = "é".repeat(300);
        let c = capture(vec![fmt("text/plain", text.as_bytes())]);
        assert_eq!(c.preview().chars().count(), 200);
    }

    #[test]
    fn same_text_same_hash() {
        let a = capture(vec![
            fmt("text/plain", b"hi"),
            fmt("text/html", b"<b>hi</b>"),
        ]);
        let b = capture(vec![
            fmt("text/plain", b"hi"),
            fmt("text/html", b"<i>hi</i>"),
        ]);
        assert_eq!(a.hash(), b.hash());
    }

    #[test]
    fn different_image_different_hash() {
        let a = capture(vec![fmt("image/png", &png(1, 1))]);
        let b = capture(vec![fmt("image/png", &png(2, 2))]);
        assert_ne!(a.hash(), b.hash());
    }

    #[test]
    fn whitespace_text_with_image_is_image() {
        let c = capture(vec![
            fmt("text/plain", b" \n"),
            fmt("image/png", &png(1, 1)),
        ]);
        assert_eq!(c.kind(), Kind::Image);
    }

    #[test]
    fn whitespace_text_alone_is_text() {
        let c = capture(vec![fmt("text/plain", b"  ")]);
        assert_eq!(c.kind(), Kind::Text);
    }

    #[test]
    fn files_preview_names_first_file() {
        let uris = b"file:///tmp/my%20doc.txt\r\nfile:///tmp/b.txt\r\nfile:///tmp/c.txt\r\n";
        let c = capture(vec![fmt("text/uri-list", uris)]);
        assert_eq!(c.preview(), "my doc.txt and 2 more");
    }

    #[test]
    fn image_preview_reads_png_size() {
        let c = capture(vec![fmt("image/png", &png(640, 480))]);
        assert_eq!(c.preview(), "Image 640x480");
        let bad = capture(vec![fmt("image/png", b"nope")]);
        assert_eq!(bad.preview(), "Image");
    }

    #[test]
    fn other_preview_lists_formats() {
        let c = capture(vec![fmt("win:Foo", b"1"), fmt("mac:bar", b"2")]);
        assert_eq!(c.kind(), Kind::Other);
        assert_eq!(c.preview(), "win:Foo, mac:bar");
    }

    #[test]
    fn other_hash_ignores_format_order() {
        let a = capture(vec![fmt("win:A", b"1"), fmt("win:B", b"2")]);
        let b = capture(vec![fmt("win:B", b"2"), fmt("win:A", b"1")]);
        assert_eq!(a.hash(), b.hash());
    }
}
