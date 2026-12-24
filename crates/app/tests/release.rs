// The testing backend lets go of everything by itself, so this draws with the real renderer.

use hoardling::{ClipRow, MainWindow, PreviewData, PreviewKind};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter, update_timers_and_animations};
use slint::{
    ComponentHandle, Image, ModelRc, PhysicalSize, PlatformError, Rgb8Pixel, SharedPixelBuffer,
    VecModel,
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::rc::Rc;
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
    fn draw(&self) {
        update_timers_and_animations();
        let size = self.0.size();
        let mut pixels = vec![Rgb8Pixel::default(); (size.width * size.height) as usize];
        self.0.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, size.width as usize);
        });
    }
}

/// Writing to the pixels copies them if somebody else still holds them.
fn is_free(pixels: &mut SharedPixelBuffer<Rgb8Pixel>) -> bool {
    let before = pixels.as_bytes().as_ptr();
    pixels.make_mut_bytes().as_ptr() == before
}

#[test]
fn a_hidden_window_lets_go_of_what_it_showed() {
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Screen(screen.clone()))).unwrap();
    let screen = Screen(screen);
    let window = MainWindow::new().unwrap();
    screen.0.set_size(PhysicalSize::new(720, 440));

    let mut thumbnail = SharedPixelBuffer::new(32, 20);
    let mut image = SharedPixelBuffer::new(64, 40);
    let row = ClipRow {
        line: "Image".into(),
        thumbnail: Image::from_rgb8(thumbnail.clone()),
        ..Default::default()
    };
    window.set_rows(ModelRc::new(VecModel::from(vec![row])));
    window.set_preview(PreviewData {
        kind: PreviewKind::Image,
        image: Image::from_rgb8(image.clone()),
        ..Default::default()
    });
    window.show().unwrap();
    screen.draw();
    assert!(!is_free(&mut thumbnail.clone()) && !is_free(&mut image.clone()));

    window.hide().unwrap();
    window.set_rows(ModelRc::default());
    window.set_preview(PreviewData::default());
    update_timers_and_animations();
    assert!(is_free(&mut thumbnail), "the thumbnail is still held");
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
