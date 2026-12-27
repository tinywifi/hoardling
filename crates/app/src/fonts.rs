//! The font of the window, looked at before the window opens for the first time.

use fontique::{Collection, CollectionOptions, GenericFamily};
use std::thread;
use std::time::Duration;

/// The computer has other things to do right after it has started.
const LATER: Duration = Duration::from_secs(10);

/// The window needs a look into every file of its font. After a start of the computer these come from
/// the disk, and the first opening took 0.2 s instead of 0.02 s. Windows keeps them in its own memory
/// from then on, and nothing of them stays in ours.
pub fn read_ahead() {
    thread::spawn(|| {
        thread::sleep(LATER);
        look();
    });
}

/// Asks for the same as Slint does when it makes the window. Gives the number of fonts.
fn look() -> usize {
    let mut fonts = Collection::new(CollectionOptions {
        shared: false,
        system_fonts: true,
    });
    let family = fonts.generic_families(GenericFamily::SystemUi).next();
    let family = family.and_then(|id| fonts.family(id));
    family.map_or(0, |family| family.fonts().len())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_font_of_the_window_is_found() {
        assert!(super::look() > 0);
    }
}
