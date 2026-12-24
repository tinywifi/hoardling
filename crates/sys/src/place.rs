use std::marker::PhantomData;

#[cfg(any(windows, target_os = "macos", test))]
use std::{
    sync::atomic::{AtomicBool, Ordering},
    sync::mpsc::{self, TryRecvError},
    thread,
    time::{Duration, Instant},
};

/// Physical pixels. Windows measures the whole desktop in them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Physical {}

/// Logical pixels: a point on macOS, 1/96 inch on Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Logical {}

/// Desktop coordinates. The origin is the top left corner of the main
/// monitor and y grows downwards on both systems, so monitors to the left of
/// it or above it have negative coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point<U> {
    pub x: f64,
    pub y: f64,
    unit: PhantomData<U>,
}

/// `x` and `y` are the top left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect<U> {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    unit: PhantomData<U>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Monitor<U> {
    /// Stays the same when the monitor is unplugged and comes back.
    pub name: String,
    pub area: Rect<U>,
    /// The area without the taskbar, or without the menu bar and the Dock.
    pub work: Rect<U>,
    /// Physical pixels per logical pixel.
    pub scale: f64,
}

impl<U> Point<U> {
    pub fn new(x: f64, y: f64) -> Point<U> {
        Point {
            x,
            y,
            unit: PhantomData,
        }
    }
}

impl<U> Rect<U> {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Rect<U> {
        Rect {
            x,
            y,
            width,
            height,
            unit: PhantomData,
        }
    }

    pub fn right(&self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.height
    }

    // The right and bottom edges belong to the next monitor.
    #[cfg(any(windows, target_os = "macos", test))]
    fn contains(&self, x: f64, y: f64) -> bool {
        (self.x..self.right()).contains(&x) && (self.y..self.bottom()).contains(&y)
    }
}

/// Some apps report a caret that is empty, or far outside every monitor.
#[cfg(any(windows, target_os = "macos", test))]
pub(crate) fn believable<U: Copy>(monitors: &[Monitor<U>], caret: Rect<U>) -> Option<Rect<U>> {
    let fits = |monitor: &Monitor<U>| {
        monitor.area.contains(caret.x, caret.y)
            && (0.0..=monitor.area.width).contains(&caret.width)
            && caret.height > 0.0
            && caret.height <= monitor.area.height
    };
    monitors.iter().any(fits).then_some(caret)
}

/// macOS counts y upwards from the bottom of the main screen, which is
/// `main_height` tall.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn from_bottom_left(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    main_height: f64,
) -> Rect<Logical> {
    Rect::new(x, main_height - (y + height), width, height)
}

/// How long another app may take to say where its caret is. The rest of the
/// 30 ms is for our own calls and for waking up late.
#[cfg(any(windows, target_os = "macos", test))]
pub(crate) const PATIENCE: Duration = Duration::from_millis(20);

/// Asks another app something on a separate thread, because a hung app may
/// never answer. While one question is open, no other is asked.
#[cfg(any(windows, target_os = "macos", test))]
pub(crate) struct Asking(AtomicBool);

#[cfg(any(windows, target_os = "macos", test))]
impl Asking {
    pub(crate) const fn new() -> Asking {
        Asking(AtomicBool::new(false))
    }

    pub(crate) fn ask<T: Send + 'static>(
        &'static self,
        deadline: Instant,
        question: impl FnOnce() -> Option<T> + Send + 'static,
    ) -> Option<T> {
        if self.0.swap(true, Ordering::Acquire) {
            return None;
        }
        let asked = Asked(&self.0);
        let (sender, answer) = mpsc::channel();
        let thread = thread::Builder::new().spawn(move || {
            let found = question();
            // First, so that the caller can ask again as soon as it has the answer.
            drop(asked);
            let _ = sender.send(found);
        });
        thread.ok()?;
        // A wait with a timeout is rounded up to the 15.6 ms clock tick on
        // Windows, while a sleep uses a finer timer.
        loop {
            match answer.try_recv() {
                Ok(found) => return found,
                Err(TryRecvError::Disconnected) => return None,
                Err(TryRecvError::Empty) if Instant::now() >= deadline => return None,
                Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(1)),
            }
        }
    }
}

#[cfg(any(windows, target_os = "macos", test))]
struct Asked(&'static AtomicBool);

#[cfg(any(windows, target_os = "macos", test))]
impl Drop for Asked {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen<U>(name: &str, area: Rect<U>, work: Rect<U>, scale: f64) -> Monitor<U> {
        Monitor {
            name: name.into(),
            area,
            work,
            scale,
        }
    }

    // A main monitor with the taskbar at the bottom, and a larger one to the
    // left of it and higher up, with the taskbar on its left.
    fn two_monitors() -> Vec<Monitor<Physical>> {
        vec![
            screen(
                "main",
                Rect::new(0.0, 0.0, 1920.0, 1080.0),
                Rect::new(0.0, 0.0, 1920.0, 1032.0),
                1.0,
            ),
            screen(
                "left",
                Rect::new(-3840.0, -600.0, 3840.0, 2160.0),
                Rect::new(-3744.0, -600.0, 3744.0, 2160.0),
                2.0,
            ),
        ]
    }

    #[test]
    fn a_caret_on_any_monitor_is_believed() {
        let monitors = two_monitors();
        for caret in [
            Rect::new(300.0, 400.0, 1.0, 17.0),
            Rect::new(300.0, 400.0, 0.0, 17.0),
            Rect::new(-3000.0, -500.0, 2.0, 40.0),
        ] {
            assert_eq!(believable(&monitors, caret), Some(caret));
        }
    }

    #[test]
    fn an_empty_or_faraway_caret_is_not_believed() {
        let monitors = two_monitors();
        for caret in [
            Rect::new(0.0, 0.0, 0.0, 0.0),
            Rect::new(300.0, 400.0, 1.0, -17.0),
            Rect::new(-32000.0, -32000.0, 1.0, 17.0),
            Rect::new(1920.0, 100.0, 1.0, 17.0),
            Rect::new(10.0, 10.0, 1.0, 90000.0),
            Rect::new(10.0, 10.0, f64::INFINITY, 17.0),
            Rect::new(f64::NAN, 10.0, 1.0, 17.0),
            Rect::new(10.0, 10.0, 1.0, f64::NAN),
        ] {
            assert_eq!(believable(&monitors, caret), None, "{caret:?}");
        }
        assert_eq!(
            believable(&[], Rect::<Logical>::new(1.0, 1.0, 1.0, 9.0)),
            None
        );
    }

    #[test]
    fn mac_coordinates_are_turned_over() {
        // The main screen without its 25 point menu bar and 70 point Dock.
        assert_eq!(
            from_bottom_left(0.0, 70.0, 1440.0, 805.0, 900.0),
            Rect::new(0.0, 25.0, 1440.0, 805.0)
        );
        // A screen above the main one, and one below it.
        assert_eq!(
            from_bottom_left(-200.0, 900.0, 1920.0, 1080.0, 900.0),
            Rect::new(-200.0, -1080.0, 1920.0, 1080.0)
        );
        assert_eq!(
            from_bottom_left(0.0, -1080.0, 1920.0, 1080.0, 900.0),
            Rect::new(0.0, 900.0, 1920.0, 1080.0)
        );
    }

    #[test]
    fn an_answer_in_time_is_passed_on() {
        static APP: Asking = Asking::new();
        let deadline = || Instant::now() + Duration::from_secs(5);
        assert_eq!(APP.ask(deadline(), || Some(7)), Some(7));
        assert_eq!(APP.ask(deadline(), || None::<u32>), None);
        assert_eq!(APP.ask(deadline(), || Some(8)), Some(8));
    }

    #[test]
    fn a_silent_app_is_given_up_on_and_not_asked_twice() {
        static APP: Asking = Asking::new();
        let (answer, wait) = mpsc::channel::<u32>();
        let started = Instant::now();
        assert_eq!(APP.ask(started + PATIENCE, move || wait.recv().ok()), None);
        assert!(started.elapsed() >= PATIENCE);
        assert!(started.elapsed() < Duration::from_secs(1));

        for _ in 0..50 {
            let far = Instant::now() + Duration::from_secs(60);
            let second = APP.ask(far, || -> Option<u32> { panic!("asked twice") });
            assert_eq!(second, None);
        }

        answer.send(1).unwrap();
        let limit = Instant::now() + Duration::from_secs(5);
        while APP.ask(limit, || Some(2)) != Some(2) {
            assert!(Instant::now() < limit, "never free again");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_question_that_panics_does_not_block_the_next() {
        static APP: Asking = Asking::new();
        let deadline = || Instant::now() + Duration::from_secs(5);
        assert_eq!(
            APP.ask(deadline(), || -> Option<u32> { panic!("on purpose") }),
            None
        );
        assert_eq!(APP.ask(deadline(), || Some(3)), Some(3));
    }
}
