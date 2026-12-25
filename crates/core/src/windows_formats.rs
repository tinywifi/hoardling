//! Turns what Windows programs put on the clipboard into the formats Hoardling
//! stores. The clipboard code and the Ditto import share it, so that a clip that
//! is imported and later copied again is recognised as the same one.

use std::fmt::Write as _;

pub const MAX_PIXELS: u64 = 32 << 20;
pub use crate::is_png;

pub fn trim_nul(data: &[u8]) -> &[u8] {
    let end = data.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    &data[..end]
}

/// The PNG up to its last chunk. A program can hand it over in more memory than it
/// needs, and the rest holds anything.
pub fn trim_png(data: &[u8]) -> &[u8] {
    let mut at = 8;
    while let Some(chunk) = data.get(at..).and_then(|rest| rest.first_chunk::<8>()) {
        let [length @ .., _, _, _, _] = chunk;
        // The length leaves out itself, the name and the checksum, four bytes each.
        at += u32::from_be_bytes(*length) as usize + 12;
        if chunk.ends_with(b"IEND") {
            return data.get(..at).unwrap_or(data);
        }
    }
    data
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

pub fn utf16_text(data: &[u8]) -> String {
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

pub fn html_fragment(data: &[u8]) -> Option<Vec<u8>> {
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

pub fn hdrop_to_uris(data: &[u8], ansi: &dyn Fn(&[u8]) -> String) -> Option<String> {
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
            paths.push(ansi(path));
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

pub fn dib_to_png(d: &[u8]) -> Option<Vec<u8>> {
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

/// The unpacked size of a bitmap that `dib_to_png` refuses only for having too many
/// pixels.
pub fn oversized_dib(d: &[u8]) -> Option<u64> {
    let [width, height] = [i32_at(d, 4)?, i32_at(d, 8)?].map(i32::unsigned_abs);
    let pixels = u64::from(width) * u64::from(height);
    let bytes = pixels.saturating_mul(u16_at(d, 14)?.into()) / 8;
    // A broken header can claim any size.
    (pixels > MAX_PIXELS && bytes <= d.len() as u64).then(|| pixels.saturating_mul(4))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_png_ends_with_its_last_chunk() {
        let png = encode_png(2, 1, vec![1, 2, 3, 255, 4, 5, 6, 0]).unwrap();
        assert_eq!(trim_png(&png), png);
        let mut roomy = png.clone();
        roomy.extend(b"\0\0\0\0IEND and what was there before");
        assert_eq!(trim_png(&roomy), png);
        // One that is cut off stays as it is, and so does one that lies about a length.
        for end in [0, 7, 8, 15, 20, png.len() - 1] {
            assert_eq!(trim_png(&png[..end]), &png[..end]);
        }
        roomy[8..12].fill(0xFF);
        assert_eq!(trim_png(&roomy), roomy);
    }

    fn pixels(png: &[u8]) -> Vec<u8> {
        let mut reader = png::Decoder::new(std::io::Cursor::new(png))
            .read_info()
            .unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut pixels).unwrap();
        pixels
    }

    #[test]
    fn bitmaps_with_few_bits_keep_their_colours() {
        const RED: [u8; 3] = [255, 0, 0];
        const GREEN: [u8; 3] = [0, 255, 0];
        const BLUE: [u8; 3] = [0, 0, 255];
        // Red, green, blue and red. The bytes are blue, green, red and an unused one.
        let palette = [0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 0, 0, 0, 255, 0];
        let dib = |wide: u8, bits: u8, packing: u8, colours: u8, rest: &[&[u8]]| {
            let mut dib = vec![0; 40];
            [dib[0], dib[4], dib[8], dib[12]] = [40, wide, 2, 1];
            [dib[14], dib[16], dib[32]] = [bits, packing, colours];
            dib.extend(rest.concat());
            pixels(&dib_to_png(&dib).unwrap())
        };
        // The lower row comes first, and every row is filled up to four bytes. With one
        // bit the ninth pixel is in the second byte.
        let one = dib(
            9,
            1,
            0,
            2,
            &[&palette[..8], &[0, 0x80, 9, 9, 0x40, 0, 9, 9]],
        );
        let mut expected = [RED; 18];
        expected[1] = GREEN;
        expected[17] = GREEN;
        assert_eq!(one, expected.concat());
        let four = dib(
            3,
            4,
            0,
            4,
            &[&palette, &[0x21, 0x0F, 9, 9, 0x01, 0x2F, 9, 9]],
        );
        assert_eq!(four, [RED, GREEN, BLUE, BLUE, GREEN, RED].concat());

        // Five bits for each colour, and six for green if the masks say so.
        let lower = [0x00, 0x7C, 0xE0, 0x03];
        let upper = [0x1F, 0x00, 0xFF, 0x7F];
        let plain = dib(2, 16, 0, 0, &[&lower, &upper]);
        assert_eq!(plain, [BLUE, [255; 3], RED, GREEN].concat());
        let masks = [0, 0xF8, 0, 0, 0xE0, 0x07, 0, 0, 0x1F, 0, 0, 0];
        let lower = [0x00, 0xF8, 0xE0, 0x07];
        let upper = [0x1F, 0x00, 0xFF, 0xFF];
        let masked = dib(2, 16, 3, 0, &[&masks, &lower, &upper]);
        assert_eq!(masked, plain);
    }

    #[test]
    fn a_bitmap_with_too_many_pixels_is_told_from_a_broken_one() {
        let dib = |width: i32, height: i32| {
            let mut dib = vec![0; 48 + (8192 / 8 * 4097)];
            dib[0] = 40;
            dib[4..8].copy_from_slice(&width.to_le_bytes());
            dib[8..12].copy_from_slice(&height.to_le_bytes());
            [dib[12], dib[14]] = [1, 1];
            dib
        };
        let big = dib(8192, -4097);
        assert_eq!(dib_to_png(&big), None);
        assert_eq!(oversized_dib(&big), Some(8192 * 4097 * 4));
        assert_eq!(oversized_dib(&dib(8192, 4096)), None);
        for claim in [(8192, 1 << 20), (i32::MIN, i32::MIN)] {
            assert_eq!(oversized_dib(&dib(claim.0, claim.1)), None);
        }
        assert_eq!(oversized_dib(&big[..14]), None);
    }
}
