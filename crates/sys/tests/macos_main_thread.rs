//! Hotkeys, the notice and the watch for waking only work on the main thread,
//! which the test harness never gives to a test. So this is a program of its own.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    macos::main();
}

#[cfg(target_os = "macos")]
mod macos {
    use hoardling_sys::shell::Shell;
    use hoardling_sys::{Error, Event, HotkeyProblem, contrast, notice, session_end, wake};
    use objc2::MainThreadMarker;
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSApplicationWillTerminateNotification,
        NSEventMask, NSPasteboard, NSPasteboardTypeString, NSStatusWindowLevel, NSWorkspace,
        NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
        NSWorkspaceDidWakeNotification,
    };
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSNotificationCenter, NSString};
    use std::cell::Cell;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    type Test = fn(&NSApplication);

    pub fn main() {
        let mtm = MainThreadMarker::new().unwrap();
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        app.finishLaunching();
        run(&app, Duration::from_millis(200));

        let tests: [(&str, Test); 6] = [
            ("hotkeys_are_registered_again", hotkeys_are_registered_again),
            (
                "notice_leaves_the_focus_alone",
                notice_leaves_the_focus_alone,
            ),
            (
                "waking_is_reported_until_the_watch_is_dropped",
                waking_is_reported_until_the_watch_is_dropped,
            ),
            (
                "the_end_is_reported_until_the_watch_is_dropped",
                the_end_is_reported_until_the_watch_is_dropped,
            ),
            (
                "contrast_that_stayed_the_same_is_not_reported",
                contrast_that_stayed_the_same_is_not_reported,
            ),
            (
                "a_change_during_a_pause_is_not_reported_after_it",
                a_change_during_a_pause_is_not_reported_after_it,
            ),
        ];
        let mut failed = false;
        for (name, test) in tests {
            let passed = catch_unwind(AssertUnwindSafe(|| test(&app))).is_ok();
            println!("test {name} ... {}", if passed { "ok" } else { "FAILED" });
            failed |= !passed;
        }
        std::process::exit(failed.into());
    }

    fn a_change_during_a_pause_is_not_reported_after_it(app: &NSApplication) {
        let count = Rc::new(Cell::new(0u32));
        let seen = count.clone();
        let platform = hoardling_sys::start(move |event| {
            if event == Event::ClipboardChanged {
                seen.set(seen.get() + 1);
            }
        })
        .unwrap();
        let copy = |text: &str| {
            let board = NSPasteboard::generalPasteboard();
            board.clearContents();
            // SAFETY: the type is a constant.
            let kind = unsafe { NSPasteboardTypeString };
            assert!(board.setString_forType(&NSString::from_str(text), kind));
        };

        platform.set_paused(true).unwrap();
        copy("secret");
        platform.set_paused(false).unwrap();
        run(app, Duration::from_secs(1));
        assert_eq!(count.get(), 0);

        copy("later");
        run(app, Duration::from_secs(1));
        assert!(count.get() > 0, "no change was reported");
    }

    fn run(app: &NSApplication, time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            autoreleasepool(|_| {
                let soon = NSDate::dateWithTimeIntervalSinceNow(0.02);
                // SAFETY: the mode is a constant.
                let mode = unsafe { NSDefaultRunLoopMode };
                let event = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                    NSEventMask::Any,
                    Some(&soon),
                    mode,
                    true,
                );
                if let Some(event) = event {
                    app.sendEvent(&event);
                }
            });
        }
    }

    fn hotkeys_are_registered_again(_: &NSApplication) {
        let shell = Shell::new(Rc::new(|_| {})).unwrap();
        shell.set_hotkey(1, "Cmd+Ctrl+Alt+Shift+F9").unwrap();
        shell.set_hotkey(2, "Cmd+Ctrl+Alt+Shift+K").unwrap();
        assert!(shell.register_again().is_empty());
        match shell.set_hotkey(3, "Cmd+Ctrl+Alt+Shift+K") {
            Err(Error::Hotkey(_, HotkeyProblem::Taken)) => {}
            other => panic!("{other:?}"),
        }
        match shell.set_hotkey(3, "Ctrl+MediaPlayPause") {
            Err(Error::Hotkey(_, HotkeyProblem::NotAKey)) => {}
            other => panic!("{other:?}"),
        }
        shell.clear_hotkey(2).unwrap();
        shell.set_hotkey(3, "Cmd+Ctrl+Alt+Shift+K").unwrap();
    }

    fn notice_leaves_the_focus_alone(app: &NSApplication) {
        let shown = || {
            let windows = app.windows();
            let on_top = windows
                .iter()
                .filter(|window| window.isVisible() && window.level() == NSStatusWindowLevel);
            on_top.count()
        };
        run(app, Duration::from_millis(200));
        let before = shown();
        let number = || {
            let windows = app.windows();
            let mut on_top = windows
                .iter()
                .filter(|window| window.isVisible() && window.level() == NSStatusWindowLevel);
            on_top.next().map(|window| window.windowNumber())
        };
        notice::show("1 clip saved").unwrap();
        run(app, Duration::from_millis(100));
        let first = number();
        notice::show(&"wide ".repeat(200)).unwrap();
        assert_eq!(number(), first, "the second notice has a window of its own");
        run(app, Duration::from_millis(300));
        assert_eq!(shown(), before + 1);
        assert!(!app.isActive());
        assert!(app.keyWindow().is_none());
        run(app, Duration::from_secs(3));
        assert_eq!(shown(), before);
        notice::sound();
    }

    fn waking_is_reported_until_the_watch_is_dropped(_: &NSApplication) {
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        // SAFETY: the name is a constant and nothing is passed along.
        let wake = || unsafe {
            center.postNotificationName_object(NSWorkspaceDidWakeNotification, None);
        };
        let count = Rc::new(Cell::new(0));
        let counter = count.clone();
        let watch = wake::watch(Box::new(move || counter.set(counter.get() + 1))).unwrap();
        wake();
        wake();
        assert_eq!(count.get(), 2);
        drop(watch);
        wake();
        assert_eq!(count.get(), 2);
    }

    // The setting itself cannot be changed on a runner.
    fn contrast_that_stayed_the_same_is_not_reported(_: &NSApplication) {
        let count = Rc::new(Cell::new(0));
        let counter = count.clone();
        let _watch = contrast::watch(Box::new(move |_| counter.set(counter.get() + 1))).unwrap();
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        let name = unsafe { NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification };
        // SAFETY: nothing is passed along.
        unsafe { center.postNotificationName_object(name, None) };
        assert_eq!(count.get(), 0);
    }

    fn the_end_is_reported_until_the_watch_is_dropped(_app: &NSApplication) {
        let count = Rc::new(Cell::new(0));
        let counter = count.clone();
        let wake = wake::watch(Box::new(|| {})).unwrap();
        let watch = session_end::watch(&wake, Box::new(move || counter.set(counter.get() + 1)));
        let watch = watch.unwrap();
        // SAFETY: a notification of AppKit, posted without an object.
        let post = || unsafe {
            NSNotificationCenter::defaultCenter()
                .postNotificationName_object(NSApplicationWillTerminateNotification, None)
        };
        post();
        assert_eq!(count.get(), 1);
        drop(watch);
        post();
        assert_eq!(count.get(), 1);
    }
}
