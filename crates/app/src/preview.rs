use hoardling_core::{Capture, Format, Kind, percent_decode};
use png::Transformations;
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::borrow::Cow;
use std::io::Cursor;

// The window lays out all the text it gets, seen or not, and stands still for that long.
const LONGEST_TEXT: usize = 16 * 1024;
const MOST_FILES: usize = 1000;
const MOST_PIXELS: u64 = 100_000_000;

/// What the window shows of a clip. The worker makes it, so that a large image never holds up the
/// window.
#[derive(Debug, Clone, Default)]
pub struct Preview {
    /// Such as "12 characters".
    pub size: String,
    pub content: Content,
}

#[derive(Debug, Clone, Default)]
pub enum Content {
    #[default]
    Nothing,
    Text(String),
    Colour(String, [u8; 3]),
    Image(SharedPixelBuffer<Rgba8Pixel>),
    Files(Vec<File>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub name: String,
    pub folder: String,
}

impl Preview {
    /// Images are scaled down to fit into `room`, in pixels.
    pub fn of(formats: Vec<Format>, room: (u32, u32)) -> Preview {
        let clip = Capture {
            formats,
            source_app: None,
            at: 0,
        };
        match clip.kind() {
            Kind::Text => text(&data(&clip, "text/plain")),
            Kind::Files => files(&data(&clip, "text/uri-list")),
            Kind::Image => image(&clip, room),
            Kind::Other => Preview::default(),
        }
    }
}

fn data<'a>(clip: &'a Capture, name: &str) -> Cow<'a, str> {
    let found = clip.formats.iter().find(|f| f.name == name);
    String::from_utf8_lossy(found.map_or(&[], |f| &f.data))
}

fn count(n: usize, one: &str) -> String {
    let plural = if n == 1 { "" } else { "s" };
    format!("{n} {one}{plural}")
}

fn text(text: &str) -> Preview {
    let content = if text.len() > LONGEST_TEXT {
        let end = text.floor_char_boundary(LONGEST_TEXT);
        Content::Text(format!("{}\n…", &text[..end]))
    } else {
        match colour(text.trim()) {
            Some(rgb) => Content::Colour(text.trim().to_string(), rgb),
            None => Content::Text(text.to_string()),
        }
    };
    Preview {
        size: count(text.chars().count(), "character"),
        content,
    }
}

fn colour(text: &str) -> Option<[u8; 3]> {
    let digits = text.strip_prefix('#')?;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(digits, 16).ok()?;
    let [_, r, g, b] = value.to_be_bytes();
    match digits.len() {
        6 => Some([r, g, b]),
        3 => Some([g & 15, b >> 4, b & 15].map(|half| half * 17)),
        _ => None,
    }
}

fn files(list: &str) -> Preview {
    let uris = || {
        let lines = list.lines().map(str::trim);
        lines.filter(|line| !line.is_empty() && !line.starts_with('#'))
    };
    Preview {
        size: count(uris().count(), "file"),
        content: Content::Files(uris().take(MOST_FILES).map(file).collect()),
    }
}

fn file(uri: &str) -> File {
    let Some(path) = uri.strip_prefix("file://") else {
        return File {
            name: uri.to_string(),
            folder: String::new(),
        };
    };
    let path = percent_decode(path.trim_end_matches('/'));
    // Tells the systems apart by the shape, since a clip can come from another machine.
    let (path, separator) = match path.strip_prefix('/') {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => (rest.replace('/', "\\"), '\\'),
        Some(_) => (path, '/'),
        None => (format!("\\\\{}", path.replace('/', "\\")), '\\'),
    };
    match path.rsplit_once(separator) {
        Some(("", name)) => File {
            name: name.to_string(),
            folder: separator.to_string(),
        },
        Some((folder, name)) => File {
            name: name.to_string(),
            folder: folder.to_string(),
        },
        None => File {
            name: path,
            folder: String::new(),
        },
    }
}

fn image(clip: &Capture, room: (u32, u32)) -> Preview {
    let found = clip.formats.iter().find(|f| f.name == "image/png");
    match found.and_then(|png| shrink(&png.data, room)) {
        Some((pixels, width, height)) => Preview {
            size: format!("{width} × {height}"),
            content: Content::Image(pixels),
        },
        None => Preview::default(),
    }
}

// Goes row by row, so that a large screenshot is never in memory as a whole. Each pixel is the
// average of the area it stands for.
fn shrink(png: &[u8], room: (u32, u32)) -> Option<(SharedPixelBuffer<Rgba8Pixel>, u32, u32)> {
    let mut decoder = png::Decoder::new(Cursor::new(png));
    decoder.set_transformations(Transformations::normalize_to_color8() | Transformations::ALPHA);
    let mut reader = decoder.read_info().ok()?;
    let (width, height) = reader.info().size();
    if u64::from(width) * u64::from(height) > MOST_PIXELS {
        return None;
    }
    let samples = reader.output_color_type().0.samples();
    let (wide, high) = fit((width, height), room);
    let mut image = SharedPixelBuffer::new(wide, high);
    let column = |x: usize| (x as u64 * u64::from(wide) / u64::from(width)) as usize;
    let line = |y: usize| y as u64 * u64::from(high) / u64::from(height);
    let mut sums = vec![[0u64; 5]; image.width() as usize];
    let mut lines = image.make_mut_slice().chunks_exact_mut(sums.len());
    let mut add = |y: usize, row: &[u8]| {
        for (x, pixel) in row.chunks_exact(samples).enumerate() {
            let (r, g, b, a) = match *pixel {
                [r, g, b, a] => (r, g, b, a),
                [grey, a] => (grey, grey, grey, a),
                _ => return,
            };
            let alpha = u64::from(a);
            let sum = &mut sums[column(x)];
            for (sum, value) in sum.iter_mut().zip([r, g, b]) {
                *sum += u64::from(value) * alpha;
            }
            sum[3] += alpha;
            sum[4] += 1;
        }
        if line(y) != line(y + 1) {
            for (pixel, sum) in lines.next().into_iter().flatten().zip(&mut sums) {
                let [r, g, b, alpha, count] = std::mem::take(sum);
                let part = |colour: u64| colour.checked_div(alpha).unwrap_or(0) as u8;
                let alpha = alpha.checked_div(count).unwrap_or(0) as u8;
                *pixel = Rgba8Pixel::new(part(r), part(g), part(b), alpha);
            }
        }
    };

    if reader.info().interlaced {
        // Its rows come in seven passes, so this kind has to be decoded in one go.
        let mut whole = vec![0; reader.output_buffer_size()?];
        let length = reader.next_frame(&mut whole).ok()?.line_size;
        for (y, row) in whole.chunks_exact(length).enumerate() {
            add(y, row);
        }
    } else {
        for y in 0..height as usize {
            add(y, reader.next_row().ok()??.data());
        }
    }
    Some((image, width, height))
}

fn fit((width, height): (u32, u32), room: (u32, u32)) -> (u32, u32) {
    let share = f64::from(room.0) / f64::from(width);
    let share = share.min(f64::from(room.1) / f64::from(height)).min(1.0);
    let part = |side: u32| ((f64::from(side) * share).round() as u32).max(1);
    (part(width), part(height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(name: &str, data: &[u8]) -> Preview {
        let format = Format {
            name: name.into(),
            data: data.to_vec(),
        };
        Preview::of(vec![format], (1000, 500))
    }

    fn png(width: u32, height: u32, colour: png::ColorType, pixels: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(colour);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(pixels).unwrap();
        writer.finish().unwrap();
        out
    }

    #[test]
    fn long_text_is_cut_on_a_character() {
        let text = format!("a{}", "é".repeat(LONGEST_TEXT / 2));
        let preview = clip("text/plain", text.as_bytes());
        assert_eq!(preview.size, "8193 characters");
        let Content::Text(shown) = preview.content else {
            panic!("{:?}", preview.content);
        };
        assert_eq!(shown, format!("{}\n…", &text[..LONGEST_TEXT - 1]));
        assert_eq!(clip("text/plain", b"a").size, "1 character");
    }

    #[test]
    fn colours_are_recognised() {
        for (text, want) in [
            ("#2F6F62", [0x2f, 0x6f, 0x62]),
            (" #fff\n", [0xff, 0xff, 0xff]),
        ] {
            match clip("text/plain", text.as_bytes()).content {
                Content::Colour(shown, rgb) => {
                    assert_eq!((shown.as_str(), rgb), (text.trim(), want))
                }
                other => panic!("{text}: {other:?}"),
            }
        }
        for text in ["#12345", "fff", "#ggg", "#fff and more", "#é1"] {
            assert!(matches!(
                clip("text/plain", text.as_bytes()).content,
                Content::Text(_)
            ));
        }
    }

    #[test]
    fn files_show_their_folder() {
        let list = "file:///C:/My%20files/a.txt\r\nfile://server/share/b.txt\r\nfile:///Users/me/dir/\r\nfile:///top\r\nhttps://example.org/x\r\n";
        let preview = clip("text/uri-list", list.as_bytes());
        assert_eq!(preview.size, "5 files");
        let Content::Files(files) = preview.content else {
            panic!("{:?}", preview.content);
        };
        let shown: Vec<_> = files
            .iter()
            .map(|f| (f.name.as_str(), f.folder.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("a.txt", "C:\\My files"),
                ("b.txt", "\\\\server\\share"),
                ("dir", "/Users/me"),
                ("top", "/"),
                ("https://example.org/x", ""),
            ]
        );
    }

    #[test]
    fn images_fit_and_keep_their_shape() {
        for (size, want) in [
            ((1000, 500), (1000, 500)),
            ((20, 30), (20, 30)),
            ((1500, 300), (1000, 200)),
            ((1500, 3000), (250, 500)),
            ((90_000, 1), (1000, 1)),
        ] {
            assert_eq!(fit(size, (1000, 500)), want, "{size:?}");
        }
        // The window has no room before it is shown.
        assert_eq!(fit((20, 30), (0, 0)), (1, 1));
    }

    #[test]
    fn large_images_are_shrunk() {
        let (width, height) = (2000, 4);
        let row: Vec<u8> = (0..width)
            .flat_map(|x| if x % 2 == 0 { [255; 3] } else { [1; 3] })
            .collect();
        let preview = clip(
            "image/png",
            &png(width, height, png::ColorType::Rgb, &row.repeat(4)),
        );
        assert_eq!(preview.size, "2000 × 4");
        let Content::Image(image) = preview.content else {
            panic!("{:?}", preview.content);
        };
        assert_eq!((image.width(), image.height()), (1000, 2));
        let grey = Rgba8Pixel::new(128, 128, 128, 255);
        assert!(image.as_slice().iter().all(|pixel| *pixel == grey));
    }

    #[test]
    fn grey_and_clear_pixels_keep_their_look() {
        let pixels = [10, 255, 200, 0];
        let preview = clip(
            "image/png",
            &png(2, 1, png::ColorType::GrayscaleAlpha, &pixels),
        );
        let Content::Image(image) = preview.content else {
            panic!("{:?}", preview.content);
        };
        assert_eq!(image.as_slice()[0], Rgba8Pixel::new(10, 10, 10, 255));
        assert_eq!(image.as_slice()[1].a, 0);
    }

    #[test]
    fn damaged_images_show_nothing() {
        let whole = png(40, 40, png::ColorType::Rgb, &[7; 4800]);
        let mut huge = whole.clone();
        huge[16..24].fill(0x7f);
        for data in [&whole[..30], &huge[..], b"no image"] {
            assert!(matches!(clip("image/png", data).content, Content::Nothing));
        }
    }

    #[test]
    fn unknown_formats_show_nothing() {
        assert!(matches!(clip("win:Odd", b"abc").content, Content::Nothing));
        assert!(matches!(
            Preview::of(Vec::new(), (1, 1)).content,
            Content::Nothing
        ));
    }
}
