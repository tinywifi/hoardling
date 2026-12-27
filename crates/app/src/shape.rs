//! The size that a look gives the window while it is open.

use crate::opening::{after_change, normal};
use crate::{ClipRow, Clips, LookName, MainWindow, Menu, Theme};
use hoardling_sys::place::{LastPlace, Logical, Monitor, Native, Rect, Size, Unit};
use slint::platform::WindowEvent;
use slint::{
    ComponentHandle, LogicalSize, Model, ModelExt, ModelRc, PhysicalPosition, PhysicalSize,
};

/// The menu of an empty history.
const ONE_SENTENCE: f64 = 120.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Side {
    Left,
    Right,
}

/// Where a preview of that width fits beside the menu without moving it. The right side comes first.
pub fn free_side<U: Unit>(monitors: &[Monitor<U>], menu: Rect<U>, width: f64) -> Option<Side> {
    let name = LastPlace::of(monitors, menu)?.monitor;
    let monitor = monitors.iter().find(|monitor| monitor.name == name)?;
    let width = width * U::per_logical(monitor.scale);
    if menu.right() + width <= monitor.work.right() {
        Some(Side::Right)
    } else {
        (menu.x - width >= monitor.work.x).then_some(Side::Left)
    }
}

/// The rows for a look that has the newest clip at the bottom.
pub fn backwards(rows: ModelRc<ClipRow>) -> ModelRc<ClipRow> {
    ModelRc::new(rows.reverse())
}

/// Takes the look out of a hidden window, which would keep words of the clips. Nobody draws it, and only an
/// event makes Slint drop what is not there any more.
pub fn let_go(window: &MainWindow) {
    window.window().dispatch_event(WindowEvent::PointerExited);
}

/// Does what the window does with a command. A preview that opens or closes with it goes beside the menu.
pub fn run(window: &MainWindow, command: &str) -> bool {
    let clips = window.global::<Clips>();
    let was = clips.get_previewing();
    let known = window.invoke_run(command.into());
    let is = clips.get_previewing();
    if was && !is {
        fold(window);
    } else if is && !was && window.global::<Theme>().get_look() == LookName::Menu {
        // Without a free side it takes the place of the rows.
        if let Some(side) = side_of(window) {
            unfold(window, side);
        }
    }
    known
}

pub fn unfold(window: &MainWindow, side: Side) {
    let (at, size, panel) = (
        window.window().position(),
        window.window().size(),
        panel(window),
    );
    let wide = PhysicalSize::new(size.width + panel, size.height);
    window.window().set_size(wide);
    if side == Side::Left {
        let left = PhysicalPosition::new(at.x - panel as i32, at.y);
        window.window().set_position(left);
    }
    window.global::<Menu>().set_panel_left(side == Side::Left);
    window.global::<Clips>().set_preview_beside(true);
}

/// Takes the preview from beside the menu if there is one.
pub fn fold(window: &MainWindow) {
    let clips = window.global::<Clips>();
    if !clips.get_preview_beside() {
        return;
    }
    let (at, size, panel) = (
        window.window().position(),
        window.window().size(),
        panel(window),
    );
    clips.set_preview_beside(false);
    let menu = PhysicalSize::new(size.width.saturating_sub(panel), size.height);
    window.window().set_size(menu);
    if window.global::<Menu>().get_panel_left() {
        let right = PhysicalPosition::new(at.x + panel as i32, at.y);
        window.window().set_position(right);
    }
}

/// The menu alone, if `rect` has a preview beside it. That one comes and goes.
pub fn without_preview(window: &MainWindow, mut rect: Rect<Native>) -> Rect<Native> {
    if window.global::<Clips>().get_preview_beside() {
        let factor = f64::from(window.window().scale_factor());
        let panel = f64::from(panel(window)) * Native::per_logical(factor) / factor;
        rect.width -= panel;
        if window.global::<Menu>().get_panel_left() {
            rect.x += panel;
        }
    }
    rect
}

/// The window has another look now. Gives the size for it.
pub fn change_look(window: &MainWindow, old: LookName) -> Size<Logical> {
    let theme = window.global::<Theme>();
    let scale = theme.get_scale().into();
    let size = after_change(old, theme.get_look(), scale, now(window));
    set(window, size);
    size
}

/// The menu of an empty history is one sentence high, unless the person chose its size. Gives the size
/// if it is another one now. `now` is the size that the window has or has just been asked to take, which
/// it tells only later.
pub fn follow_history(window: &MainWindow, now: Size<Logical>) -> Option<Size<Logical>> {
    let theme = window.global::<Theme>();
    let clips = window.global::<Clips>();
    let searches = !window.get_query().is_empty() || clips.get_place() != "all";
    if theme.get_look() != LookName::Menu || searches || clips.get_loading() {
        return None;
    }
    let scale = f64::from(theme.get_scale());
    let normal = normal(LookName::Menu, scale);
    let low = Size::new(normal.width, ONE_SENTENCE * scale);
    let (from, to) = match clips.get_rows().row_count() {
        0 => (normal, low),
        _ => (low, normal),
    };
    crate::opening::alike(now, from).then(|| {
        set(window, to);
        to
    })
}

pub fn now(window: &MainWindow) -> Size<Logical> {
    let factor = window.window().scale_factor();
    let size = window.window().size().to_logical(factor);
    Size::new(size.width.into(), size.height.into())
}

fn set(window: &MainWindow, size: Size<Logical>) {
    let window = window.window();
    let at = window.position();
    window.set_size(LogicalSize::new(size.width as f32, size.height as f32));
    // There the lower edge stays where it is.
    if cfg!(target_os = "macos") {
        window.set_position(at);
    }
}

fn panel(window: &MainWindow) -> u32 {
    let width = window.global::<Menu>().get_panel();
    (width * window.window().scale_factor()).round() as u32
}

#[cfg(any(windows, target_os = "macos"))]
fn side_of(window: &MainWindow) -> Option<Side> {
    let (at, size) = (window.window().position(), window.window().size());
    let width = f64::from(window.global::<Menu>().get_panel());
    #[cfg(windows)]
    let (monitors, unit) = (hoardling_sys::windows::place::monitors(), 1.0);
    #[cfg(target_os = "macos")]
    let (monitors, unit) = (
        hoardling_sys::macos::place::monitors(),
        f64::from(window.window().scale_factor()),
    );
    let menu = Rect::new(
        f64::from(at.x) / unit,
        f64::from(at.y) / unit,
        f64::from(size.width) / unit,
        f64::from(size.height) / unit,
    );
    free_side(&monitors, menu, width)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn side_of(_: &MainWindow) -> Option<Side> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use hoardling_sys::place::Physical;

    // With a taskbar at the left, and one of twice the scaling to the right of it.
    fn monitors() -> Vec<Monitor<Physical>> {
        vec![
            Monitor {
                name: "main".into(),
                area: Rect::new(0.0, 0.0, 1920.0, 1080.0),
                work: Rect::new(60.0, 0.0, 1860.0, 1080.0),
                scale: 1.0,
            },
            Monitor {
                name: "right".into(),
                area: Rect::new(1920.0, 0.0, 2000.0, 1200.0),
                work: Rect::new(1920.0, 0.0, 2000.0, 1200.0),
                scale: 2.0,
            },
        ]
    }

    #[test]
    fn the_preview_goes_where_there_is_room_on_the_same_monitor() {
        let side = |x, width| {
            let factor = if x < 1920.0 { 1.0 } else { 2.0 };
            free_side(
                &monitors(),
                Rect::new(x, 100.0, 380.0 * factor, 460.0 * factor),
                width,
            )
        };
        assert_eq!(side(100.0, 400.0), Some(Side::Right));
        assert_eq!(side(1140.0, 400.0), Some(Side::Right), "to the very edge");
        assert_eq!(side(1141.0, 400.0), Some(Side::Left));
        // The taskbar takes 60 of it, and the other monitor does not count.
        assert_eq!(side(459.0, 1100.0), None);
        assert_eq!(side(460.0, 1100.0), None);
        assert_eq!(side(1160.0, 1100.0), Some(Side::Left));
        assert_eq!(side(1940.0, 400.0), Some(Side::Right));
        assert_eq!(side(2500.0, 400.0), None);
        assert_eq!(side(2720.0, 400.0), Some(Side::Left));
        assert_eq!(
            free_side::<Physical>(&[], Rect::new(0.0, 0.0, 1.0, 1.0), 1.0),
            None
        );
    }
}
