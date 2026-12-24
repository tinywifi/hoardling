//! Hotkeys and the notice only work on the main thread, which
//! the test harness never gives to a test. So this is a program of its own.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    macos::main();
}

#[cfg(target_os = "macos")]
mod macos {
    use hoardling_sys::shell::Shell;
    use hoardling_sys::{Error, HotkeyProblem, notice};
    use objc2::MainThreadMarker;
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSEventMask, NSStatusWindowLevel,
    };
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode};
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

        let tests: [(&str, Test); 2] = [
            ("hotkeys_are_registered_again", hotkeys_are_registered_again),
            (
                "notice_leaves_the_focus_alone",
                notice_leaves_the_focus_alone,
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
        notice::show("1 clip saved").unwrap();
        notice::show(&"wide ".repeat(200)).unwrap();
        run(app, Duration::from_millis(300));
        assert_eq!(shown(), before + 1);
        assert!(!app.isActive());
        assert!(app.keyWindow().is_none());
        run(app, Duration::from_secs(3));
        assert_eq!(shown(), before);
        notice::sound();
    }
}
