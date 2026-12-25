// The testing backend lets go of everything by itself, so this draws with the real renderer.

use hoardling::cues::{spans, wrap_code};
use hoardling::{ClipRow, MainWindow, PreviewData, PreviewFile, PreviewKind, Theme};
use slint::language::ColorScheme;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{
    Platform, WindowAdapter, WindowEvent, duration_until_next_timer_update,
    update_timers_and_animations,
};
use slint::{
    Color, ComponentHandle, Image, LogicalPosition, ModelRc, PhysicalSize, PlatformError,
    Rgb8Pixel, SharedPixelBuffer, VecModel,
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Counting;

static IN_USE: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call goes to the system's allocator as it is.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        IN_USE.fetch_add(layout.size(), Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        IN_USE.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(memory, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

struct Screen(Rc<MinimalSoftwareWindow>);

impl Platform for Screen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
}

impl Screen {
    fn draw(&self) -> Vec<Rgb8Pixel> {
        update_timers_and_animations();
        let size = self.0.size();
        let mut pixels = vec![Rgb8Pixel::default(); (size.width * size.height) as usize];
        self.0.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, size.width as usize);
        });
        pixels
    }
}

fn pixel(colour: Color) -> Rgb8Pixel {
    Rgb8Pixel::new(colour.red(), colour.green(), colour.blue())
}

/// Writing to the pixels copies them if somebody else still holds them.
fn is_free(pixels: &mut SharedPixelBuffer<Rgb8Pixel>) -> bool {
    let before = pixels.as_bytes().as_ptr();
    pixels.make_mut_bytes().as_ptr() == before
}

// The memory in use is counted for all threads.
static ALONE: Mutex<()> = Mutex::new(());

fn open() -> (Screen, MainWindow) {
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Screen(screen.clone()))).unwrap();
    let window = MainWindow::new().unwrap();
    window.on_wrap_code(wrap_code);
    screen.set_size(PhysicalSize::new(720, 440));
    (Screen(screen), window)
}

#[test]
fn text_from_the_right_ends_at_the_right() {
    let _alone = ALONE.lock();
    let (screen, window) = open();
    window.show().unwrap();
    for (text, rtl) in [("abc", false), ("\u{5e9}\u{5dc}\u{5d5}\u{5dd}", true)] {
        window.set_preview(PreviewData {
            kind: PreviewKind::Prose,
            text: text.into(),
            rtl,
            ..Default::default()
        });
        let pixels = screen.draw();
        let at = |x: usize, y: usize| pixels[y * 720 + x];
        let inked = |x: &usize| (88..110).any(|y| at(*x, y) != at(600, 300));
        let found: Vec<usize> = (300..710).filter(inked).collect();
        let (first, last) = (found[0], found[found.len() - 1]);
        assert!(last - first < 60, "{text} from {first} to {last}");
        assert_eq!(first > 600, rtl, "{text} from {first} to {last}");
    }
}

#[test]
fn the_gear_is_sharp_at_every_scale() {
    let _alone = ALONE.lock();
    let (screen, window) = open();
    window.show().unwrap();
    let ink = pixel(window.global::<Theme>().get_quiet());
    for scale_factor in [1.0, 1.25, 1.5, 2.0] {
        let changed = WindowEvent::ScaleFactorChanged { scale_factor };
        window.window().dispatch_event(changed);
        let whole = |length: f32| (length * scale_factor) as usize;
        let size = PhysicalSize::new(whole(720.0) as u32, whole(440.0) as u32);
        screen.0.set_size(size);
        let pixels = screen.draw();
        let at = |x: usize, y: usize| pixels[y * whole(720.0) + x];

        let bare = at(whole(660.0), whole(10.0));
        let drawn: Vec<_> = (whole(4.0)..whole(44.0))
            .flat_map(|y| (whole(670.0)..whole(716.0)).map(move |x| (x, y)))
            .filter(|(x, y)| at(*x, *y) != bare)
            .collect();
        let left = drawn.iter().map(|(x, _)| *x).min().unwrap();
        let right = drawn.iter().map(|(x, _)| *x).max().unwrap();
        let (top, bottom) = (drawn[0].1, drawn[drawn.len() - 1].1);
        let side = right - left;
        assert_eq!(side, bottom - top, "at {scale_factor}");
        assert!((whole(13.0)..=whole(15.0)).contains(&(side + 1)), "{side}");
        // Every tooth is like the others, and none ends in half a pixel.
        for (x, y) in drawn.iter().map(|(x, y)| (x - left, y - top)) {
            let here = at(left + x, top + y);
            for (x, y) in [(side - x, y), (x, side - y), (y, x)] {
                // Slint draws the four quarters of a ring not quite alike.
                let other = at(left + x, top + y);
                let same = here.r.abs_diff(other.r) < 32;
                assert!(same, "{x} {y} at {scale_factor}: {here:?}, {other:?}");
            }
            assert!(y > 0 || here == ink, "{x} at {scale_factor}");
        }
    }
}

#[test]
fn a_hidden_window_lets_go_of_what_it_showed() {
    let _alone = ALONE.lock();
    let (screen, window) = open();

    let show = |thumbnail: &SharedPixelBuffer<Rgb8Pixel>, image: &SharedPixelBuffer<Rgb8Pixel>| {
        let row = ClipRow {
            thumbnail: Image::from_rgb8(thumbnail.clone()),
            ..Default::default()
        };
        window.set_rows(ModelRc::new(VecModel::from(vec![row; 200])));
        window.set_preview(PreviewData {
            kind: PreviewKind::Image,
            image: Image::from_rgb8(image.clone()),
            ..Default::default()
        });
        window.show().unwrap();
        screen.draw();
    };
    let pixels = || {
        (
            SharedPixelBuffer::new(32, 20),
            SharedPixelBuffer::new(64, 40),
        )
    };
    // The check has to see that these are held. It makes a copy of them, so others go on from here.
    let (mut thumbnail, mut image) = pixels();
    show(&thumbnail, &image);
    assert!(!is_free(&mut thumbnail) && !is_free(&mut image));

    let (mut thumbnail, mut image) = pixels();
    show(&thumbnail, &image);
    // A list that a person has scrolled does not go back to its selection by itself.
    window
        .window()
        .dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(100.0, 200.0),
            delta_x: 0.0,
            delta_y: -1500.0,
        });
    screen.draw();

    window.hide().unwrap();
    window.set_rows(ModelRc::default());
    window.set_preview(PreviewData::default());
    update_timers_and_animations();
    assert!(is_free(&mut thumbnail), "the thumbnails are still held");
    assert!(is_free(&mut image), "the preview is still held");

    let show = |text: &str| {
        window.show().unwrap();
        window.set_preview(PreviewData {
            kind: PreviewKind::Prose,
            text: text.into(),
            ..Default::default()
        });
        screen.draw();
        let shown = IN_USE.load(Ordering::Relaxed);
        window.hide().unwrap();
        window.set_preview(PreviewData::default());
        update_timers_and_animations();
        (shown, IN_USE.load(Ordering::Relaxed))
    };
    // The first text also loads the font, which stays.
    let (_, before) = show("one line");
    let (shown, after) = show(&"one line\n".repeat(2000));
    assert!(shown > before + 1_000_000, "{before} bytes, then {shown}");
    assert!(after < before + 50_000, "{before} bytes, then {after}");
}

#[test]
fn a_match_shows_in_every_row() {
    let _alone = ALONE.lock();
    let (screen, window) = open();
    window.show().unwrap();
    let row = |kind, marked| ClipRow {
        line: "select customer_id".into(),
        matches: spans("select", &[0..1, 2..4]),
        kind,
        marked,
        ..Default::default()
    };
    let (prose, code) = (PreviewKind::Prose, PreviewKind::Code);
    let rows = [(prose, false), (code, false), (prose, true), (code, true)];
    let mut rows: Vec<_> = rows.map(|(kind, marked)| row(kind, marked)).into();
    rows.push(row(code, false));
    window.set_rows(ModelRc::new(VecModel::from(rows)));
    window.set_selected(4);
    for scheme in [ColorScheme::Light, ColorScheme::Dark] {
        let theme = window.global::<Theme>();
        theme.set_wanted(scheme);
        let (plain, marked) = (theme.get_found(), theme.get_found_on_marked());
        let expected = [plain, plain, marked, marked, theme.get_found_on_accent()];
        let pixels = screen.draw();
        for (row, colour) in expected.into_iter().enumerate() {
            let top = 57 + row * 28;
            let band = &pixels[top * 720..(top + 28) * 720];
            let count = band.iter().filter(|p| **p == pixel(colour)).count();
            assert!(count > 40, "{count} pixels in row {row}, {scheme:?}");
        }
    }
}

// Quiet text has less than 4.5 to 1 on a mark.
#[test]
fn a_folder_with_a_match_is_not_quiet() {
    let _alone = ALONE.lock();
    let (screen, window) = open();
    window.show().unwrap();
    let darkest = |matches: &[std::ops::Range<usize>]| {
        let file = PreviewFile {
            folder: "/home/hill/lilli".into(),
            folder_matches: spans("/home/hill/lilli", matches),
            ..Default::default()
        };
        window.set_preview(PreviewData {
            kind: PreviewKind::Files,
            files: ModelRc::new(VecModel::from(vec![file])),
            ..Default::default()
        });
        let pixels = screen.draw();
        let preview = pixels.iter().enumerate();
        let preview = preview.filter(|(at, _)| at % 720 > 300 && (88..110).contains(&(at / 720)));
        preview.map(|(_, pixel)| pixel.r).min().unwrap()
    };
    let (quiet, text) = (darkest(&[]), darkest(&[6..10, 11..16]));
    assert!(quiet > 90 && text < 60, "{quiet}, then {text}");
}

#[test]
fn marks_cost_nothing_once_they_are_gone() {
    let _alone = ALONE.lock();
    let (screen, window) = open();
    let ink = pixel(window.global::<Theme>().get_found());

    let text = "le eleven letters\n".repeat(500);
    let found: Vec<_> = text.match_indices("le").map(|(at, _)| at..at + 2).collect();
    assert_eq!(found.len(), 1500);
    let row = ClipRow {
        line: "le eleven letters".into(),
        matches: spans("le eleven letters", &found[..3]),
        ..Default::default()
    };
    let show = |kind, matches: &[std::ops::Range<usize>]| {
        window.show().unwrap();
        // The cursor of the search blinks as long as the window has the focus.
        let away = WindowEvent::WindowActiveChanged(false);
        window.window().dispatch_event(away);
        window.set_rows(ModelRc::new(VecModel::from(vec![row.clone(); 20])));
        window.set_preview(PreviewData {
            kind,
            text: text.as_str().into(),
            matches: spans(&text, matches),
            ..Default::default()
        });
        let pixels = screen.draw();
        // They are there in the first picture, and without the clock of a cursor.
        let preview = pixels.iter().enumerate().filter(|(at, _)| at % 720 > 300);
        let inked = preview.filter(|(_, pixel)| **pixel == ink).count();
        assert_eq!(duration_until_next_timer_update(), None);

        window.hide().unwrap();
        window.set_rows(ModelRc::default());
        window.set_preview(PreviewData::default());
        update_timers_and_animations();
        assert_eq!(duration_until_next_timer_update(), None);
        (inked, IN_USE.load(Ordering::Relaxed))
    };
    for kind in [PreviewKind::Prose, PreviewKind::Code] {
        // The first time also loads the font, which stays.
        show(kind, &[]);
        let (none, before) = show(kind, &[]);
        let (inked, after) = show(kind, &found);
        assert!(inked > none + 1000, "{none} pixels, then {inked}");
        assert!(after < before + 50_000, "{before} bytes, then {after}");
    }
}
