// The conversions match what the clipboard code in hoardling-sys does, so a clip
// that is imported and later copied again is recognised as the same one.

use std::fmt::Write as _;

use super::MAX_CLIP_BYTES;

const MAX_PIXELS: u64 = 32 << 20;
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

const BAD_PICTURE: &str = "the picture is damaged or of an unknown type";
const BAD_HTML: &str = "the formatted text is damaged";
const BAD_FILES: &str = "the list of files is damaged";

// Windows-1252 from 0x80 to 0x9F. The rest of it is the same as Unicode.
const WINDOWS_1252: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8D}', 'Ž', '\u{8F}',
    '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9D}', 'ž', 'Ÿ',
];

/// What Hoardling calls the format that Ditto stored as `name`.
pub fn name(name: &str) -> String {
    match name {
        "CF_UNICODETEXT" | "CF_TEXT" => "text/plain".to_string(),
        "HTML Format" => "text/html".to_string(),
        "Rich Text Format" => "text/rtf".to_string(),
        "PNG" | "image/png" | "CF_DIB" | "CF_DIBV5" => "image/png".to_string(),
        "CF_HDROP" => "text/uri-list".to_string(),
        other => format!("win:{other}"),
    }
}

/// Lowest first: what Hoardling can show, then what is only wanted when a
/// better format is missing, then what it merely keeps.
pub fn rank(name: &str) -> u8 {
    match name {
        "CF_TEXT" | "CF_DIB" | "CF_DIBV5" => 1,
        "CF_UNICODETEXT" | "HTML Format" | "Rich Text Format" | "PNG" | "image/png"
        | "CF_HDROP" => 0,
        _ => 2,
    }
}

/// How much of a format may be loaded for the result to have a chance of
/// fitting in a clip.
pub fn max_bytes(name: &str) -> usize {
    match name {
        // UTF-16 can shrink to half, and a bitmap to almost nothing. This has
        // room for an 8K screen.
        "CF_UNICODETEXT" | "CF_DIB" | "CF_DIBV5" => 2 * MAX_CLIP_BYTES,
        // Each character of a path can become nine.
        "CF_HDROP" => MAX_CLIP_BYTES / 4,
        _ => MAX_CLIP_BYTES,
    }
}

pub fn data(name: &str, mut data: Vec<u8>) -> Result<Vec<u8>, &'static str> {
    let converted = match name {
        "" => return Err("its name is missing or too long"),
        "CF_UNICODETEXT" => utf16_text(&data).into_bytes(),
        "CF_TEXT" => ansi_text(&data).into_bytes(),
        "HTML Format" => html_fragment(&data).ok_or(BAD_HTML)?,
        "Rich Text Format" => {
            data.truncate(trim_nul(&data).len());
            data
        }
        "PNG" | "image/png" if data.starts_with(PNG_SIGNATURE) => data,
        "PNG" | "image/png" => return Err(BAD_PICTURE),
        "CF_DIB" | "CF_DIBV5" => dib_to_png(&data).ok_or(BAD_PICTURE)?,
        "CF_HDROP" => hdrop_to_uris(&data).ok_or(BAD_FILES)?.into_bytes(),
        _ => data,
    };
    if converted.is_empty() {
        return Err("it is empty");
    }
    Ok(converted)
}

// Ditto doesn't record which code page the old text format is in. Text that is
// valid UTF-8 by chance is very rare, and Windows-1252 is the usual one.
fn ansi_text(data: &[u8]) -> String {
    let data = data.split(|b| *b == 0).next().unwrap_or_default();
    match std::str::from_utf8(data) {
        Ok(text) => text.to_string(),
        Err(_) => data
            .iter()
            .map(|b| match b {
                0x80..=0x9F => WINDOWS_1252[usize::from(b - 0x80)],
                _ => char::from(*b),
            })
            .collect(),
    }
}

fn trim_nul(data: &[u8]) -> &[u8] {
    let end = data.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    &data[..end]
}

fn u16_at(d: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(*d.get(at..)?.first_chunk()?))
}

fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*d.get(at..)?.first_chunk()?))
}

fn i32_at(d: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_le_bytes(*d.get(at..)?.first_chunk()?))
}

fn utf16_text(data: &[u8]) -> String {
    let units: Vec<u16> = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

fn header_number(data: &[u8], key: &str) -> Option<usize> {
    let head = &data[..data.len().min(1024)];
    let at = head.windows(key.len()).position(|w| w == key.as_bytes())? + key.len();
    let digits: Vec<u8> = head[at..]
        .iter()
        .copied()
        .skip_while(|b| *b == b' ')
        .take_while(u8::is_ascii_digit)
        .collect();
    std::str::from_utf8(&digits).ok()?.parse().ok()
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn html_fragment(data: &[u8]) -> Option<Vec<u8>> {
    let data = trim_nul(data);
    let by_offsets = header_number(data, "StartFragment:")
        .zip(header_number(data, "EndFragment:"))
        .filter(|(s, e)| s <= e && *e <= data.len())
        .map(|(s, e)| &data[s..e]);
    let fragment = by_offsets.or_else(|| {
        const START: &[u8] = b"<!--StartFragment-->";
        let from = find(data, START)? + START.len();
        let len = find(&data[from..], b"<!--EndFragment-->")?;
        Some(&data[from..from + len])
    })?;
    Some(String::from_utf8_lossy(fragment).into_owned().into_bytes())
}

fn hdrop_to_uris(data: &[u8]) -> Option<String> {
    let list_at = u32_at(data, 0)? as usize;
    let wide = u32_at(data, 16)? != 0;
    if list_at < 20 || list_at > data.len() {
        return None;
    }
    let list = &data[list_at..];
    let mut paths = Vec::new();
    if wide {
        let units: Vec<u16> = list
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        for path in units.split(|&u| u == 0).take_while(|p| !p.is_empty()) {
            paths.push(String::from_utf16_lossy(path));
        }
    } else {
        for path in list.split(|&b| b == 0).take_while(|p| !p.is_empty()) {
            paths.push(ansi_text(path));
        }
    }
    if paths.is_empty() {
        return None;
    }
    let uris: Vec<String> = paths.iter().map(|p| path_to_uri(p)).collect();
    Some(uris.join("\r\n"))
}

fn percent_encode(text: &str, out: &mut String) {
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(b as char)
            }
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
}

fn path_to_uri(path: &str) -> String {
    let slashed = path.replace('\\', "/");
    let mut uri = String::from("file:");
    if let Some(unc) = slashed.strip_prefix("//") {
        uri.push_str("//");
        percent_encode(unc, &mut uri);
        return uri;
    }
    uri.push_str("///");
    let bytes = slashed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        uri.push_str(&slashed[..2]);
        percent_encode(&slashed[2..], &mut uri);
    } else {
        percent_encode(&slashed, &mut uri);
    }
    uri
}

struct Masks {
    red: u32,
    green: u32,
    blue: u32,
    alpha: u32,
}

fn scale(value: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max = (1u64 << (mask >> shift).count_ones()) - 1;
    let part = u64::from((value & mask) >> shift);
    ((part * 255 + max / 2) / max).min(255) as u8
}

fn dib_to_png(d: &[u8]) -> Option<Vec<u8>> {
    let header = u32_at(d, 0)? as usize;
    if !matches!(header, 40 | 52 | 56 | 108 | 124) {
        return None;
    }
    let width = i32_at(d, 4)?;
    let height = i32_at(d, 8)?;
    let bpp = u32::from(u16_at(d, 14)?);
    let compression = u32_at(d, 16)?;
    let colors_used = u64::from(u32_at(d, 32)?);
    if width <= 0 || height == 0 || height == i32::MIN || !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32) {
        return None;
    }
    let top_down = height < 0;
    let (w, h) = (width as u32 as u64, u64::from(height.unsigned_abs()));
    if w * h > MAX_PIXELS {
        return None;
    }

    let masks = match compression {
        0 => match bpp {
            16 => Masks {
                red: 0x7C00,
                green: 0x03E0,
                blue: 0x001F,
                alpha: 0,
            },
            32 => Masks {
                red: 0xFF0000,
                green: 0xFF00,
                blue: 0xFF,
                alpha: 0,
            },
            _ => Masks {
                red: 0,
                green: 0,
                blue: 0,
                alpha: 0,
            },
        },
        3 if bpp == 16 || bpp == 32 => {
            let alpha = if header >= 56 { u32_at(d, 52)? } else { 0 };
            let masks = Masks {
                red: u32_at(d, 40)?,
                green: u32_at(d, 44)?,
                blue: u32_at(d, 48)?,
                alpha,
            };
            if masks.red == 0 || masks.green == 0 || masks.blue == 0 {
                return None;
            }
            masks
        }
        _ => return None,
    };

    let mask_bytes = if header == 40 && compression == 3 {
        12
    } else {
        0
    };
    let entries = match colors_used {
        0 if bpp <= 8 => 1u64 << bpp,
        n => n,
    };
    let palette_at = (header + mask_bytes) as u64;
    let pixels_at = palette_at + entries * 4;
    let stride = (w * u64::from(bpp)).div_ceil(32) * 4;
    if pixels_at + stride * h > d.len() as u64 {
        return None;
    }
    let palette: Vec<&[u8]> = if bpp <= 8 {
        let table = &d[palette_at as usize..pixels_at as usize];
        table
            .as_chunks::<4>()
            .0
            .iter()
            .take(1 << bpp)
            .map(|c| c.as_slice())
            .collect()
    } else {
        Vec::new()
    };

    let (w, h) = (w as usize, h as usize);
    let (stride, pixels_at) = (stride as usize, pixels_at as usize);
    let mut rgba = Vec::new();
    rgba.try_reserve_exact(w * h * 4).ok()?;
    let mut saw_alpha = false;
    for y in 0..h {
        let source = if top_down { y } else { h - 1 - y };
        let row = &d[pixels_at + source * stride..][..stride];
        for x in 0..w {
            let pixel = match bpp {
                1 | 4 | 8 => {
                    let bit = x * bpp as usize;
                    let shift = 8 - bpp as usize - bit % 8;
                    let index = usize::from(row[bit / 8] >> shift) & ((1 << bpp) - 1);
                    let c = palette.get(index).copied().unwrap_or(&[0, 0, 0, 0]);
                    [c[2], c[1], c[0], 255]
                }
                24 => [row[x * 3 + 2], row[x * 3 + 1], row[x * 3], 255],
                _ => {
                    let value = if bpp == 16 {
                        u32::from(u16::from_le_bytes([row[x * 2], row[x * 2 + 1]]))
                    } else {
                        u32::from_le_bytes([
                            row[x * 4],
                            row[x * 4 + 1],
                            row[x * 4 + 2],
                            row[x * 4 + 3],
                        ])
                    };
                    let alpha = if masks.alpha != 0 {
                        scale(value, masks.alpha)
                    } else {
                        255
                    };
                    saw_alpha |= alpha != 0;
                    [
                        scale(value, masks.red),
                        scale(value, masks.green),
                        scale(value, masks.blue),
                        alpha,
                    ]
                }
            };
            rgba.extend_from_slice(&pixel);
        }
    }
    // Many programs leave the alpha byte of a 32-bit bitmap at zero.
    if masks.alpha != 0 && !saw_alpha {
        rgba.as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|p| p[3] = 255);
    }
    encode_png(w as u32, h as u32, rgba)
}

fn encode_png(width: u32, height: u32, rgba: Vec<u8>) -> Option<Vec<u8>> {
    let opaque = rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255);
    let (color, data) = if opaque {
        let rgb = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect();
        (png::ColorType::Rgb, rgb)
    } else {
        (png::ColorType::Rgba, rgba)
    };
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(color);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(&data).ok()?;
    writer.finish().ok()?;
    Some(out)
}
