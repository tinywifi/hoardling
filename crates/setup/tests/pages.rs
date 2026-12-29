//! Set PICTURES to a folder to keep the pages as PNGs.

use slint::language::ColorScheme;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Key, Platform, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, PhysicalSize, PlatformError, Rgb8Pixel, SharedString};
use std::path::PathBuf;
use std::rc::Rc;

slint::include_modules!();

struct Screen(Rc<MinimalSoftwareWindow>);

impl Platform for Screen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
}

fn press(window: &SetupWindow, key: impl Into<SharedString>) {
    let text = key.into();
    window
        .window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window
        .window()
        .dispatch_event(WindowEvent::KeyReleased { text });
    slint::platform::update_timers_and_animations();
}

#[test]
fn pages() {
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Screen(screen.clone()))).unwrap();
    let window = SetupWindow::new().unwrap();
    window.set_version("0.2.0".into());
    window.set_folder(r"C:\Users\Alex\AppData\Local\Programs\Hoardling".into());
    window.show().unwrap();
    screen.set_size(PhysicalSize::new(520, 380));

    for (name, scheme) in [("light", ColorScheme::Light), ("dark", ColorScheme::Dark)] {
        window.global::<Theme>().set_wanted(scheme);
        let draw = |page, title| {
            window.set_page(page);
            slint::platform::update_timers_and_animations();
            screen.request_redraw();
            let size = screen.size();
            let mut pixels = vec![Rgb8Pixel::default(); (size.width * size.height) as usize];
            screen.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, size.width as usize);
            });
            assert!(pixels.iter().any(|p| *p != pixels[0]));
            if let Some(folder) = std::env::var_os("PICTURES") {
                let path = PathBuf::from(folder).join(format!("{title}-{name}.png"));
                let file = std::fs::File::create(path).unwrap();
                let mut picture = png::Encoder::new(file, size.width, size.height);
                picture.set_color(png::ColorType::Rgb);
                let mut picture = picture.write_header().unwrap();
                let bytes: Vec<_> = pixels.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
                picture.write_image_data(&bytes).unwrap();
            }
        };
        window.set_uninstall(false);
        window.set_installed(false);
        window.set_previous("".into());
        window.set_message("".into());
        draw(Page::Welcome, "welcome");
        press(&window, Key::Return);
        assert_eq!(window.get_page(), Page::Progress);
        window.set_message("Copying the files".into());
        window.set_progress(0.6);
        draw(Page::Progress, "progress");
        draw(Page::Question, "question");
        press(&window, Key::Escape);
        assert_eq!(window.get_page(), Page::Progress);
        window.set_message("".into());
        draw(Page::Done, "installed");
        assert!(window.get_start());
        press(&window, Key::Tab);
        press(&window, " ");
        assert!(!window.get_start());
        window.set_start(true);
        window.set_installed(true);
        window.set_previous("0.1.3".into());
        draw(Page::Welcome, "update");
        draw(Page::Done, "updated");
        window.set_previous(window.get_version());
        draw(Page::Welcome, "again");
        window.set_message("Hoardling is still running. Quit it, then run Setup again.".into());
        draw(Page::Failed, "error");
        window.set_uninstall(true);
        window.set_clips_deletable(false);
        draw(Page::Welcome, "keep-clips");
        window.set_clips_deletable(true);
        draw(Page::Welcome, "uninstall");
        assert!(!window.get_delete_clips());
        press(&window, Key::Tab);
        press(&window, Key::Tab);
        press(&window, " ");
        assert!(window.get_delete_clips());
        window.set_delete_clips(false);
        window.set_message("Removing the shortcut".into());
        draw(Page::Progress, "removing");
        window.set_message("".into());
        draw(Page::Done, "removed");
        window.set_message("Your clips and settings are still in C:\\Users\\Alex\\Documents\\Clips.\nWindows will remove the program after a restart.".into());
        draw(Page::Done, "notes");
    }
}
