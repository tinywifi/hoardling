use crate::ocr::OcrError;
use ::windows::Globalization::Language;
use ::windows::Graphics::Imaging::{
    BitmapAlphaMode, BitmapDecoder, BitmapInterpolationMode, BitmapPixelFormat, BitmapTransform,
    ColorManagementMode, ExifOrientationMode, SoftwareBitmap,
};
use ::windows::Media::Ocr::{OcrEngine, OcrLine};
use ::windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};
use ::windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use ::windows::core::Error as WinError;
use std::sync::mpsc;
use std::time::Duration;

const MAX_PIXELS: u64 = 100_000_000;
const TIMEOUT: Duration = Duration::from_secs(30);
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
// Wide enough to hold a whole line of text, so a line cut by one strip is
// complete in its neighbour.
const OVERLAP: u32 = 400;

/// Reads text from a PNG; other formats are refused. Blocks until done, so
/// call it from a worker thread. The work runs on a thread of its own with its
/// own apartment; if the engine has not answered after 30 seconds that thread
/// is left behind and an error is returned.
pub fn recognise(png: &[u8]) -> Result<String, OcrError> {
    let (width, height) = png_size(png).ok_or(OcrError::BadImage)?;
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(OcrError::BadImage);
    }

    let (tx, rx) = mpsc::channel();
    let bytes = png.to_vec();
    std::thread::Builder::new()
        .name("ocr".into())
        .spawn(move || {
            let _ = tx.send(run(&bytes));
        })
        .map_err(|e| OcrError::Failed(e.to_string()))?;

    match rx.recv_timeout(TIMEOUT) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            Err(OcrError::Failed("the engine did not answer in time".into()))
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Err(OcrError::Failed("the worker stopped unexpectedly".into()))
        }
    }
}

fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || bytes[..8] != PNG_SIGNATURE || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    (width > 0 && height > 0).then_some((width, height))
}

struct Apartment;

impl Apartment {
    fn enter() -> Result<Self, OcrError> {
        // S_FALSE also counts as a success and must be balanced.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(failed)?;
        Ok(Apartment)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() };
    }
}

fn failed(error: WinError) -> OcrError {
    OcrError::Failed(error.message())
}

struct Pixels {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

/// A band of rows handed to the engine. It owns the lines whose centre falls
/// in `own_top..own_bottom`; the rest of the band is only context.
#[derive(Debug, PartialEq)]
struct Strip {
    top: u32,
    bottom: u32,
    own_top: u32,
    own_bottom: u32,
}

fn plan_strips(height: u32, limit: u32, overlap: u32) -> Vec<Strip> {
    if height <= limit {
        return vec![Strip {
            top: 0,
            bottom: height,
            own_top: 0,
            own_bottom: height,
        }];
    }
    let overlap = overlap.min(limit / 4);
    let step = limit - 2 * overlap;
    (0..height)
        .step_by(step as usize)
        .map(|own_top| {
            let own_bottom = (own_top + step).min(height);
            Strip {
                top: own_top.saturating_sub(overlap),
                bottom: (own_bottom + overlap).min(height),
                own_top,
                own_bottom,
            }
        })
        .collect()
}

fn run(png: &[u8]) -> Result<String, OcrError> {
    let _apartment = Apartment::enter()?;
    let limit = OcrEngine::MaxImageDimension().map_err(failed)?;
    let pixels = decode(png, limit)?;
    let engine = engine()?;
    let mut lines = Vec::new();
    for strip in plan_strips(pixels.height, limit, OVERLAP) {
        read_strip(&engine, &pixels, &strip, &mut lines)?;
    }
    Ok(lines.join("\n"))
}

fn read_strip(
    engine: &OcrEngine,
    pixels: &Pixels,
    strip: &Strip,
    lines: &mut Vec<String>,
) -> Result<(), OcrError> {
    let bitmap = strip_bitmap(pixels, strip)?;
    let result = engine
        .RecognizeAsync(&bitmap)
        .and_then(|op| op.join())
        .map_err(failed)?;
    for line in result.Lines().map_err(failed)? {
        // A line without a position is kept by the strip that sees it.
        let centre = line_centre(&line).map_or(strip.own_top as f32, |y| strip.top as f32 + y);
        if centre >= strip.own_top as f32 && centre < strip.own_bottom as f32 {
            let text = line.Text().map_err(failed)?;
            lines.push(text.to_string_lossy());
        }
    }
    let _ = bitmap.Close();
    Ok(())
}

fn line_centre(line: &OcrLine) -> Option<f32> {
    let word = line.Words().ok()?.GetAt(0).ok()?;
    let rect = word.BoundingRect().ok()?;
    Some(rect.Y + rect.Height / 2.0)
}

fn strip_bitmap(pixels: &Pixels, strip: &Strip) -> Result<SoftwareBitmap, OcrError> {
    let row = pixels.width as usize * 4;
    let rows = &pixels.bgra[strip.top as usize * row..strip.bottom as usize * row];
    let writer = DataWriter::new().map_err(failed)?;
    writer.WriteBytes(rows).map_err(failed)?;
    let buffer = writer.DetachBuffer().map_err(failed)?;
    SoftwareBitmap::CreateCopyFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        pixels.width as i32,
        (strip.bottom - strip.top) as i32,
    )
    .map_err(failed)
}

fn decode(png: &[u8], limit: u32) -> Result<Pixels, OcrError> {
    let stream = InMemoryRandomAccessStream::new().map_err(failed)?;
    let writer = DataWriter::CreateDataWriter(&stream).map_err(failed)?;
    writer.WriteBytes(png).map_err(failed)?;
    writer
        .StoreAsync()
        .and_then(|op| op.join())
        .map_err(failed)?;
    stream.Seek(0).map_err(failed)?;

    let decoder = BitmapDecoder::CreateAsync(&stream)
        .and_then(|op| op.join())
        .map_err(|_| OcrError::BadImage)?;
    let mut width = decoder.PixelWidth().map_err(failed)?;
    let mut height = decoder.PixelHeight().map_err(failed)?;

    // Only the width is shrunk here; a tall image is cut into strips instead,
    // so its text keeps its size.
    let transform = BitmapTransform::new().map_err(failed)?;
    if width > limit {
        let scale = f64::from(limit) / f64::from(width);
        height = ((f64::from(height) * scale).floor() as u32).max(1);
        width = limit;
        transform.SetScaledWidth(width).map_err(failed)?;
        transform.SetScaledHeight(height).map_err(failed)?;
        transform
            .SetInterpolationMode(BitmapInterpolationMode::Fant)
            .map_err(failed)?;
    }
    let data = decoder
        .GetPixelDataTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Straight,
            &transform,
            ExifOrientationMode::IgnoreExifOrientation,
            ColorManagementMode::DoNotColorManage,
        )
        .and_then(|op| op.join())
        .and_then(|provider| provider.DetachPixelData())
        .map_err(|_| OcrError::BadImage)?;
    let _ = stream.Close();

    if data.len() != width as usize * height as usize * 4 {
        return Err(OcrError::BadImage);
    }
    let mut bgra = data.to_vec();
    flatten_on_white(&mut bgra);
    Ok(Pixels {
        width,
        height,
        bgra,
    })
}

// Transparent pixels are usually stored as black, which hides dark text.
fn flatten_on_white(bgra: &mut [u8]) {
    for pixel in bgra.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        for channel in &mut pixel[..3] {
            let ink = u32::from(*channel) * alpha;
            *channel = ((ink + 255 * (255 - alpha) + 127) / 255) as u8;
        }
        pixel[3] = 255;
    }
}

fn engine() -> Result<OcrEngine, OcrError> {
    if let Ok(engine) = OcrEngine::TryCreateFromUserProfileLanguages() {
        return Ok(engine);
    }
    let languages = OcrEngine::AvailableRecognizerLanguages().map_err(failed)?;
    languages
        .into_iter()
        .find_map(|language: Language| OcrEngine::TryCreateFromLanguage(&language).ok())
        .ok_or(OcrError::NoLanguage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use ::windows::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use ::windows::Win32::System::Threading::GetCurrentProcess;
    use ::windows::core::w;
    use std::io::Write;

    // 5x7 glyphs, one bit per pixel, top row first.
    fn glyph(c: char) -> [u8; 7] {
        match c {
            'H' => [0x11, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11],
            'E' => [0x1f, 0x10, 0x10, 0x1e, 0x10, 0x10, 0x1f],
            'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1f],
            'O' => [0x0e, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0e],
            'T' => [0x1f, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
            'S' => [0x0f, 0x10, 0x10, 0x0e, 0x01, 0x01, 0x1e],
            'D' => [0x1e, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1e],
            _ => [0; 7],
        }
    }

    const SCALE: usize = 10;
    const MARGIN: usize = 40;

    fn draw(pixels: &mut [u8], width: usize, text: &str, top: usize) {
        for (index, c) in text.chars().enumerate() {
            let left = MARGIN + index * 7 * SCALE;
            if left + 5 * SCALE > width {
                break;
            }
            for (row, bits) in glyph(c).iter().enumerate() {
                for col in 0..5 {
                    if bits >> (4 - col) & 1 == 0 {
                        continue;
                    }
                    for dy in 0..SCALE {
                        for dx in 0..SCALE {
                            let y = top + row * SCALE + dy;
                            let x = left + col * SCALE + dx;
                            pixels[y * width + x] = 0;
                        }
                    }
                }
            }
        }
    }

    fn text_image(text: &str, width: usize) -> Vec<u8> {
        let height = 7 * SCALE + 2 * MARGIN;
        let mut pixels = vec![255u8; width * height];
        draw(&mut pixels, width, text, MARGIN);
        encode(&pixels, width, height)
    }

    fn lines_image(lines: &[(&str, usize)], width: usize, height: usize) -> Vec<u8> {
        let mut pixels = vec![255u8; width * height];
        for (text, top) in lines {
            draw(&mut pixels, width, text, *top);
        }
        encode(&pixels, width, height)
    }

    fn transparent_image(text: &str, width: usize) -> Vec<u8> {
        let height = 7 * SCALE + 2 * MARGIN;
        let mut gray = vec![255u8; width * height];
        draw(&mut gray, width, text, MARGIN);
        // Ink is opaque black; everything else is fully transparent black.
        let rgba: Vec<u8> = gray
            .iter()
            .flat_map(|&g| if g == 0 { [0, 0, 0, 255] } else { [0, 0, 0, 0] })
            .collect();
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width as u32, height as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("header");
        writer.write_image_data(&rgba).expect("pixels");
        writer.finish().expect("finish");
        out
    }

    fn encode(pixels: &[u8], width: usize, height: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width as u32, height as u32);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("header");
        writer.write_image_data(pixels).expect("pixels");
        writer.finish().expect("finish");
        out
    }

    fn header_only(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = PNG_SIGNATURE.to_vec();
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[8, 0, 0, 0, 0]);
        bytes
    }

    fn private_bytes() -> usize {
        let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
        let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        unsafe {
            GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut counters as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
                size,
            )
        }
        .expect("memory info");
        counters.PrivateUsage
    }

    fn engine_is_loaded() -> bool {
        unsafe { GetModuleHandleW(w!("Windows.Media.Ocr.dll")) }.is_ok()
    }

    fn read_text(text: &str, width: usize) -> String {
        match recognise(&text_image(text, width)) {
            Ok(found) => found,
            Err(OcrError::NoLanguage) => panic!("this machine has no OCR language installed"),
            Err(other) => panic!("recognise failed: {other}"),
        }
    }

    // Sorts before the other tests that reach the engine, so the first call
    // is still ahead of it.
    #[test]
    fn first_call_cost_is_reported() {
        let before = private_bytes();
        let loaded_before = engine_is_loaded();
        let found = read_text("HELLO TEST", 900).to_uppercase();
        let after = private_bytes();
        // Written to the stream directly so the harness does not capture it.
        let _ = writeln!(
            std::io::stderr(),
            "ocr memory: private before {} KiB, after {} KiB, engine dll loaded before {}, after {}",
            before / 1024,
            after / 1024,
            loaded_before,
            engine_is_loaded()
        );
        assert!(found.contains("HELLO"), "got {found:?}");
    }

    #[test]
    fn reads_plain_text() {
        let found = read_text("HELLO TEST", 900).to_uppercase();
        assert!(found.contains("HELLO TEST"), "got {found:?}");
    }

    #[test]
    fn bad_png_is_an_error() {
        assert!(matches!(
            recognise(b"not a picture"),
            Err(OcrError::BadImage)
        ));
        let mut damaged = header_only(40, 40);
        damaged.extend_from_slice(&[
            0, 0, 0, 9, b'I', b'D', b'A', b'T', 1, 2, 3, 4, 5, 6, 7, 8, 9,
        ]);
        assert!(matches!(recognise(&damaged), Err(OcrError::BadImage)));
    }

    #[test]
    fn oversized_image_is_scaled() {
        let limit = OcrEngine::MaxImageDimension().expect("limit") as usize;
        let found = read_text(&"HELLO TEST ".repeat(limit / 770 + 1), limit + 200).to_uppercase();
        assert!(found.contains("HELLO"), "got {found:?}");
    }

    #[test]
    fn dark_text_on_transparent_background_is_read() {
        let found = recognise(&transparent_image("HELLO TEST", 900)).expect("recognise");
        assert!(found.to_uppercase().contains("HELLO TEST"), "got {found:?}");
    }

    #[test]
    fn tall_image_is_read_in_strips_without_repeats() {
        let limit = OcrEngine::MaxImageDimension().expect("limit") as usize;
        // Rows near the first strip boundary fall inside the overlap of two strips.
        let rows = [
            ("HELLO TEST", 100),
            ("HOLD SHED", limit / 2),
            ("TEST HOLD", limit - 700),
            ("SHED HELLO", limit - 300),
            ("HELLO HOLD", limit + 500),
            ("TEST SHED", limit + 1900),
        ];
        let image = lines_image(&rows, 900, limit + 2200);
        let found = recognise(&image).expect("recognise").to_uppercase();
        let wanted: Vec<&str> = rows.iter().map(|(text, _)| *text).collect();
        assert_eq!(found.lines().collect::<Vec<_>>(), wanted, "got {found:?}");
    }

    #[test]
    fn over_100_megapixels_is_refused_from_the_header() {
        assert!(matches!(
            recognise(&header_only(20_000, 20_000)),
            Err(OcrError::BadImage)
        ));
    }

    #[test]
    fn strips_cover_the_image_and_fit_the_limit() {
        assert_eq!(plan_strips(500, 1000, 100).len(), 1);
        let strips = plan_strips(2500, 1000, 100);
        assert_eq!(strips.first().map(|s| s.top), Some(0));
        assert_eq!(strips.last().map(|s| s.bottom), Some(2500));
        for pair in strips.windows(2) {
            assert_eq!(pair[0].own_bottom, pair[1].own_top);
            assert!(pair[1].top < pair[0].bottom, "strips must overlap");
        }
        assert!(strips.iter().all(|s| s.bottom - s.top <= 1000));
    }

    #[test]
    fn transparent_pixels_become_white() {
        let mut pixels = [0, 0, 0, 0, 10, 20, 30, 255, 0, 0, 0, 128];
        flatten_on_white(&mut pixels);
        assert_eq!(pixels[..8], [255, 255, 255, 255, 10, 20, 30, 255]);
        assert!(pixels[8] > 120 && pixels[8] < 135 && pixels[11] == 255);
    }

    #[test]
    fn header_size_is_read() {
        assert_eq!(png_size(&header_only(30, 12)), Some((30, 12)));
        assert_eq!(png_size(&header_only(0, 12)), None);
        assert_eq!(png_size(&header_only(30, 12)[..20]), None);
    }
}
