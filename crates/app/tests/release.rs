// The testing backend lets go of everything by itself, so this draws with the real renderer.

use hoardling::{ClipRow, MainWindow, PreviewData, PreviewKind};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter, WindowEvent, update_timers_and_animations};
use slint::{
    ComponentHandle, Image, LogicalPosition, ModelRc, PhysicalSize, PlatformError, Rgb8Pixel,
    SharedPixelBuffer, VecModel,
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
