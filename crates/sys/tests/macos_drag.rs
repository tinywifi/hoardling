//! Drags with a real mouse between real windows. The other app is this program, started a second
//! time. All of it belongs to the main thread, which the test harness never gives to a test.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    let mut args = std::env::args().skip(1);
    let role = args.next();
    let kind = args.next().unwrap_or_default();
    match role.as_deref() {
        Some("taker") => macos::taker(&kind),
        Some("giver") => macos::giver(&kind, &args.next().unwrap_or_default()),
        _ => macos::tests(),
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use block2::RcBlock;
    use hoardling_core::Format;
    use hoardling_sys::Platform;
    use hoardling_sys::drag::{Dropped, Ended, Load, Over};
    use hoardling_sys::window::prepare;
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::{NSObjectProtocol, ProtocolObject};
    use objc2::{
        AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    };
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSDragOperation,
        NSDraggingContext, NSDraggingDestination, NSDraggingInfo, NSDraggingItem,
        NSDraggingSession, NSDraggingSource, NSEvent, NSEventMask, NSEventModifierFlags,
        NSPasteboard, NSPasteboardItem, NSPasteboardWriting, NSPopUpMenuWindowLevel, NSScreen,
        NSTextView, NSView, NSWindow, NSWindowStyleMask,
    };
    use objc2_core_foundation::CGPoint;
    use objc2_core_graphics::{
        CGEvent, CGEventFlags, CGEventTapLocation, CGEventType, CGMouseButton,
    };
    use objc2_foundation::{
        NSArray, NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSRunLoop, NSRunLoopCommonModes,
        NSSize, NSString, NSTimer,
    };
    use raw_window_handle::{AppKitWindowHandle, RawWindowHandle, WindowHandle};
    use std::cell::{Cell, RefCell};
    use std::io::{BufRead, BufReader};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::ptr::NonNull;
    use std::rc::Rc;
    use std::sync::mpsc;
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    const TEXT: &str = "public.utf8-plain-text";
    const HTML: &str = "public.html";
    const FILE: &str = "public.file-url";
    const PROMISED: &str = "com.apple.pasteboard.promised-file-url";
    const MARK: &str = "org.nspasteboard.ConcealedType";
    const NAME: &str = "org.nspasteboard.source";
    const FINDER: &str = "com.apple.finder";

    const OURS: NSRect = NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(400.0, 300.0));
    const THEIRS: NSRect = NSRect::new(NSPoint::new(560.0, 100.0), NSSize::new(300.0, 300.0));
    const IN_OURS: NSPoint = NSPoint::new(300.0, 250.0);
    const ALSO_IN_OURS: NSPoint = NSPoint::new(340.0, 220.0);
    const IN_THEIRS: NSPoint = NSPoint::new(700.0, 250.0);
    const ALSO_IN_THEIRS: NSPoint = NSPoint::new(740.0, 220.0);

    const SHIFT: (u16, CGEventFlags) = (0x38, CGEventFlags::MaskShift);
    const CONTROL: (u16, CGEventFlags) = (0x3B, CGEventFlags::MaskControl);
    const OPTION: (u16, CGEventFlags) = (0x3A, CGEventFlags::MaskAlternate);
    const COMMAND: (u16, CGEventFlags) = (0x37, CGEventFlags::MaskCommand);
    const ESC: (u16, CGEventFlags) = (0x35, CGEventFlags(0));

    #[derive(Clone, Copy)]
    enum Do {
        Press(NSPoint),
        Go(NSPoint),
        LetGo,
        Down((u16, CGEventFlags)),
        Up((u16, CGEventFlags)),
        /// So many milliseconds.
        Rest(u64),
    }
    use Do::*;

    /// The mouse and the keys. Nothing is held any more when it is gone.
    struct Hands {
        /// Of the screen, from whose top the events count.
        height: f64,
        at: NSPoint,
        presses: bool,
        held: Vec<(u16, CGEventFlags)>,
    }

    impl Hands {
        fn flags(&self) -> CGEventFlags {
            let flags = self.held.iter().map(|(_, flag)| *flag);
            flags.fold(CGEventFlags(0), |all, flag| all | flag)
        }

        fn mouse(&self, what: CGEventType) {
            let at = CGPoint::new(self.at.x, self.height - self.at.y);
            let event = CGEvent::new_mouse_event(None, what, at, CGMouseButton::Left);
            self.post(&event.expect("an event"));
        }

        fn key(&self, code: u16, down: bool) {
            let event = CGEvent::new_keyboard_event(None, code, down);
            self.post(&event.expect("an event"));
        }

        fn post(&self, event: &CGEvent) {
            CGEvent::set_flags(Some(event), self.flags());
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(event));
            thread::sleep(Duration::from_millis(12));
        }

        fn go(&mut self, to: NSPoint) {
            const STEPS: u32 = 8;
            let from = self.at;
            for step in 1..=STEPS {
                let part = f64::from(step) / f64::from(STEPS);
                let between = |from: f64, to: f64| from + (to - from) * part;
                self.at = NSPoint::new(between(from.x, to.x), between(from.y, to.y));
                self.mouse(match self.presses {
                    true => CGEventType::LeftMouseDragged,
                    false => CGEventType::MouseMoved,
                });
            }
        }

        fn carry_out(&mut self, step: Do) {
            match step {
                Press(at) => {
                    self.at = at;
                    self.mouse(CGEventType::MouseMoved);
                    self.presses = true;
                    self.mouse(CGEventType::LeftMouseDown);
                }
                Go(to) => self.go(to),
                LetGo => {
                    self.presses = false;
                    self.mouse(CGEventType::LeftMouseUp);
                }
                Down(key) => {
                    self.held.push(key);
                    self.key(key.0, true);
                }
                Up(key) => {
                    self.held.retain(|held| *held != key);
                    self.key(key.0, false);
                }
                Rest(ms) => thread::sleep(Duration::from_millis(ms)),
            }
        }
    }

    impl Drop for Hands {
        fn drop(&mut self) {
            for key in self.held.clone() {
                self.carry_out(Up(key));
            }
            if self.presses {
                self.carry_out(LetGo);
            }
        }
    }

    /// Ends together with them, so that no test moves the mouse of the next one.
    struct AtWork(Option<JoinHandle<()>>);

    impl Drop for AtWork {
        fn drop(&mut self) {
            let _ = self.0.take().map(JoinHandle::join);
        }
    }

    fn at_work(steps: &[Do]) -> AtWork {
        let mut hands = Hands {
            height: screen().size.height,
            at: IN_OURS,
            presses: false,
            held: Vec::new(),
        };
        let steps = steps.to_vec();
        AtWork(Some(thread::spawn(move || {
            for step in steps {
                hands.carry_out(step);
            }
        })))
    }

    fn screen() -> NSRect {
        let mtm = MainThreadMarker::new().unwrap();
        NSScreen::screens(mtm).firstObject().unwrap().frame()
    }

    fn is_held() -> bool {
        NSEvent::pressedMouseButtons() & 1 != 0
    }

    fn start_app(policy: NSApplicationActivationPolicy) -> Retained<NSApplication> {
        let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
        app.setActivationPolicy(policy);
        app.finishLaunching();
        app
    }

    fn new_window(frame: NSRect) -> Retained<NSWindow> {
        let mtm = MainThreadMarker::new().unwrap();
        // SAFETY: closing does not release it, as the strong reference expects.
        unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                frame,
                NSWindowStyleMask::Titled | NSWindowStyleMask::Resizable,
                NSBackingStoreType::Buffered,
                false,
            );
            window.setReleasedWhenClosed(false);
            window
        }
    }

    fn run(app: &NSApplication, time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            autoreleasepool(|_| {
                let soon = NSDate::dateWithTimeIntervalSinceNow(0.01);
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

    fn wait_for(app: &NSApplication, mut done: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(5);
        // After a yes it is not asked again, since `says` would take the next line and lose it.
        while !done() {
            if Instant::now() >= end {
                return false;
            }
            run(app, Duration::from_millis(10));
        }
        true
    }

    /// Runs in every mode of the loop until it is dropped.
    struct Ticks(Retained<NSTimer>);

    impl Ticks {
        fn start(each: Duration, on_tick: impl Fn() + 'static) -> Ticks {
            let tick = RcBlock::new(move |_: NonNull<NSTimer>| on_tick());
            // SAFETY: the block only runs on this thread, and the mode is a constant.
            unsafe {
                let timer =
                    NSTimer::timerWithTimeInterval_repeats_block(each.as_secs_f64(), true, &tick);
                NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
                Ticks(timer)
            }
        }
    }

    impl Drop for Ticks {
        fn drop(&mut self) {
            self.0.invalidate();
        }
    }

    fn string(text: &str) -> Retained<NSString> {
        NSString::from_str(text)
    }

    fn names(types: &NSArray<NSString>) -> Vec<String> {
        types.iter().map(|ty| ty.to_string()).collect()
    }

    // The other app.

    struct Taking {
        /// "takes" or "refuses".
        kind: String,
        said: RefCell<String>,
    }

    define_class!(
        // SAFETY: NSView asks nothing of its subclasses that is not kept here, and there is no Drop.
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[ivars = Taking]
        struct Taker;

        // SAFETY: nothing to uphold.
        unsafe impl NSObjectProtocol for Taker {}

        // SAFETY: the signatures are those of the protocol.
        unsafe impl NSDraggingDestination for Taker {
            #[unsafe(method(draggingEntered:))]
            fn entered(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
                self.look_at(info)
            }

            #[unsafe(method(draggingUpdated:))]
            fn updated(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
                self.look_at(info)
            }

            #[unsafe(method(draggingExited:))]
            fn exited(&self, _: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
                self.say("left".into());
            }

            #[unsafe(method(performDragOperation:))]
            fn perform(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
                let items = info.draggingPasteboard().pasteboardItems();
                let items = items.map(|items| items.to_vec()).unwrap_or_default();
                let content = |item: &Retained<NSPasteboardItem>| {
                    let mut types = names(&item.types());
                    types.retain(|ty| [TEXT, HTML, FILE].contains(&ty.as_str()));
                    let types = types.iter().map(|ty| {
                        let data = item.stringForType(&string(ty)).map(|it| it.to_string());
                        format!("{ty}={}", data.unwrap_or_default())
                    });
                    types.collect::<Vec<_>>().join(" ")
                };
                self.say(format!(
                    "took {}",
                    items.iter().map(content).collect::<Vec<_>>().join(" | ")
                ));
                true
            }
        }
    );

    impl Taker {
        fn say(&self, what: String) {
            if *self.ivars().said.borrow() != what {
                println!("{what}");
                self.ivars().said.replace(what);
            }
        }

        fn look_at(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            let types = info.draggingPasteboard().types();
            let types = types.map(|types| names(&types)).unwrap_or_default();
            let mask = info.draggingSourceOperationMask();
            self.say(format!("over {} {}", mask.0, types.join(" ")));
            match self.ivars().kind.as_str() {
                "refuses" => NSDragOperation::None,
                // As every program does.
                _ if types.is_empty() => NSDragOperation::None,
                _ => mask,
            }
        }
    }

    /// Says what comes over it. "text" is a text view, the others are only a target.
    pub fn taker(kind: &str) {
        let app = start_app(NSApplicationActivationPolicy::Accessory);
        let mtm = MainThreadMarker::from(&*app);
        let window = new_window(THEIRS);
        let frame = NSRect::new(NSPoint::ZERO, THEIRS.size);
        let text = NSTextView::initWithFrame(NSTextView::alloc(mtm), frame);
        if kind == "text" {
            window.setContentView(Some(&text));
        } else {
            let view = Taker::alloc(mtm).set_ivars(Taking {
                kind: kind.to_string(),
                said: RefCell::default(),
            });
            // SAFETY: the plain initialiser of NSView.
            let view: Retained<Taker> = unsafe { msg_send![super(view), initWithFrame: frame] };
            let types = [TEXT, HTML, FILE].map(string);
            view.registerForDraggedTypes(&NSArray::from_retained_slice(&types));
            window.setContentView(Some(&view));
        }
        window.setLevel(NSPopUpMenuWindowLevel);
        window.orderFrontRegardless();
        run(&app, Duration::from_millis(200));
        println!("ready");
        let until = Instant::now() + Duration::from_secs(60);
        while Instant::now() < until {
            run(&app, Duration::from_millis(10));
            let got = text.string().to_string();
            if !got.is_empty() {
                println!("text {got}");
                text.setString(&string(""));
            }
        }
    }

    struct Giving {
        kind: String,
        /// The address of a file.
        file: String,
        begun: Cell<bool>,
    }

    define_class!(
        // SAFETY: NSView asks nothing of its subclasses that is not kept here, and there is no Drop.
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[ivars = Giving]
        struct Giver;

        // SAFETY: nothing to uphold.
        unsafe impl NSObjectProtocol for Giver {}

        // SAFETY: the signatures are those of NSView.
        impl Giver {
            #[unsafe(method(acceptsFirstMouse:))]
            fn accepts_first_mouse(&self, _: Option<&NSEvent>) -> bool {
                true
            }

            #[unsafe(method(mouseDown:))]
            fn pressed(&self, _: &NSEvent) {
                self.ivars().begun.set(false);
            }

            #[unsafe(method(mouseDragged:))]
            fn dragged(&self, event: &NSEvent) {
                if self.ivars().begun.replace(true) {
                    return;
                }
                let item = NSPasteboardItem::new();
                let put = |data: &str, ty: &str| {
                    assert!(item.setString_forType(&string(data), &string(ty)));
                };
                match self.ivars().kind.as_str() {
                    "file" => put(&self.ivars().file, FILE),
                    "promise" => put("file:///promised", PROMISED),
                    "broken" => put("no picture", "public.png"),
                    kind => {
                        put("theirs", TEXT);
                        put("<b>theirs</b>", HTML);
                        match kind {
                            "private" => put("", MARK),
                            _ => put(FINDER, NAME),
                        }
                    }
                }
                let writer = ProtocolObject::<dyn NSPasteboardWriting>::from_ref(&*item);
                let item =
                    NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), writer);
                let at = self.convertPoint_fromView(event.locationInWindow(), None);
                item.setDraggingFrame(NSRect::new(at, NSSize::new(20.0, 20.0)));
                self.beginDraggingSessionWithItems_event_source(
                    &NSArray::from_retained_slice(&[item]),
                    event,
                    ProtocolObject::from_ref(self),
                );
                println!("begun");
            }
        }

        // SAFETY: the signatures are those of the protocol.
        unsafe impl NSDraggingSource for Giver {
            #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
            fn allows(&self, _: &NSDraggingSession, _: NSDraggingContext) -> NSDragOperation {
                NSDragOperation::Copy | NSDragOperation::Move | NSDragOperation::Generic
            }

            #[unsafe(method(draggingSession:endedAtPoint:operation:))]
            fn ended(&self, _: &NSDraggingSession, _: NSPoint, operation: NSDragOperation) {
                println!("ended {}", operation.0);
            }
        }
    );

    /// Is dragged out of, and says what became of it.
    pub fn giver(kind: &str, file: &str) {
        let app = start_app(NSApplicationActivationPolicy::Regular);
        let mtm = MainThreadMarker::from(&*app);
        let window = new_window(THEIRS);
        let view = Giver::alloc(mtm).set_ivars(Giving {
            kind: kind.to_string(),
            file: file.to_string(),
            begun: Cell::new(false),
        });
        let frame = NSRect::new(NSPoint::ZERO, THEIRS.size);
        // SAFETY: the plain initialiser of NSView.
        let view: Retained<Giver> = unsafe { msg_send![super(view), initWithFrame: frame] };
        window.setContentView(Some(&view));
        window.setLevel(NSPopUpMenuWindowLevel);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        window.makeKeyAndOrderFront(None);
        run(&app, Duration::from_millis(200));
        println!("ready");
        run(&app, Duration::from_secs(60));
    }

    /// Of the test, who watches the other app.
    struct Other {
        process: Child,
        lines: mpsc::Receiver<String>,
    }

    impl Other {
        fn start(args: &[&str]) -> Other {
            let mut process = Command::new(std::env::current_exe().unwrap())
                .args(args)
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let said = BufReader::new(process.stdout.take().unwrap());
            let (tell, lines) = mpsc::channel();
            thread::spawn(move || {
                for line in said.lines().map_while(Result::ok) {
                    let _ = tell.send(line);
                }
            });
            let other = Other { process, lines };
            let first = other.lines.recv_timeout(Duration::from_secs(10));
            assert_eq!(first.as_deref(), Ok("ready"));
            other
        }

        /// The rest of the next line that begins like this. The ones before it are passed over.
        fn says(&self, app: &NSApplication, start: &str) -> String {
            let mut others = Vec::new();
            let mut found = None;
            wait_for(app, || {
                for line in self.lines.try_iter() {
                    match line.strip_prefix(start) {
                        Some(rest) => {
                            found = Some(rest.trim().to_string());
                            return true;
                        }
                        None => others.push(line),
                    }
                }
                false
            });
            found.unwrap_or_else(|| panic!("no {start:?}, but {others:?}"))
        }
    }

    impl Drop for Other {
        fn drop(&mut self) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }

    // Our own window.

    struct Ours {
        app: Retained<NSApplication>,
        platform: Box<dyn Platform>,
        window: Retained<NSWindow>,
        over: Rc<RefCell<Vec<Over>>>,
    }

    impl Ours {
        fn new() -> Ours {
            let over = Rc::new(RefCell::new(Vec::new()));
            let ours = Ours {
                app: start_app(NSApplicationActivationPolicy::Accessory),
                platform: hoardling_sys::start(|_| {}).unwrap(),
                window: new_window(OURS),
                over: over.clone(),
            };
            prepare(ours.handle()).unwrap();
            ours.show();
            let on = Rc::new(move |what| over.borrow_mut().push(what));
            ours.platform.take_drops(Some(ours.handle()), on).unwrap();
            run(&ours.app, Duration::from_millis(200));
            ours
        }

        fn handle(&self) -> WindowHandle<'_> {
            let view = self.window.contentView().unwrap();
            let raw = AppKitWindowHandle::new(NonNull::from(&*view).cast());
            // SAFETY: the window keeps the view.
            unsafe { WindowHandle::borrow_raw(RawWindowHandle::AppKit(raw)) }
        }

        fn show(&self) {
            self.window.makeKeyAndOrderFront(None);
            self.platform
                .come_forward(Some(self.handle()), true)
                .unwrap();
        }

        /// Drags a clip while the hands do this. They have to press in our window first.
        fn drag(&self, load: Load, steps: &[Do]) -> Ended {
            self.show();
            run(&self.app, Duration::from_millis(100));
            let _at_work = at_work(steps);
            assert!(wait_for(&self.app, is_held), "the button is not down");
            // The app reads the clip first.
            run(&self.app, Duration::from_millis(60));
            let ended = Rc::new(Cell::new(None));
            let then = {
                let ended = ended.clone();
                Box::new(move |how| ended.set(Some(how)))
            };
            let dragged = self.platform.drag(Some(self.handle()), load, then);
            dragged.expect("a drag");
            assert_eq!(ended.get(), None, "it did not return at once");
            assert!(wait_for(&self.app, || ended.get().is_some()), "no end");
            ended.get().unwrap()
        }

        /// What our window hears while the other app is dragged out of like this, and what the
        /// other app is told at the end.
        fn hears(&self, other: &Other, steps: &[Do]) -> (Vec<Over>, String) {
            self.show();
            run(&self.app, Duration::from_millis(100));
            self.over.borrow_mut().clear();
            let at_work = at_work(steps);
            let ended = other.says(&self.app, "ended");
            drop(at_work);
            run(&self.app, Duration::from_millis(100));
            (self.over.take(), ended)
        }
    }

    fn format(name: &str, data: &str) -> Format {
        Format {
            name: name.to_string(),
            data: data.as_bytes().to_vec(),
        }
    }

    fn load(formats: Vec<Format>) -> Load {
        Load {
            formats,
            instead: vec![format("text/plain", "/the/path")],
            file_name: None,
            picture: None,
        }
    }

    fn clip() -> Load {
        load(vec![
            format("text/plain", "the clip"),
            format("text/html", "<i>the clip</i>"),
        ])
    }

    const START: [Do; 2] = [Press(IN_OURS), Rest(200)];
    const DROP: [Do; 5] = [
        Go(IN_THEIRS),
        Rest(150),
        Go(ALSO_IN_THEIRS),
        Rest(100),
        LetGo,
    ];

    fn after_start(rest: &[Do]) -> Vec<Do> {
        [&START[..], rest].concat()
    }

    fn a_text_goes_into_another_app(ours: &Ours) {
        let other = Other::start(&["taker", "text"]);
        let plain = after_start(&DROP);
        assert_eq!(ours.drag(clip(), &plain), Ended::Taken { instead: false });
        assert_eq!(other.says(&ours.app, "text"), "the clip");
    }

    fn with_a_key_the_path_goes_instead(ours: &Ours) {
        let other = Other::start(&["taker", "text"]);
        // Held before the other app has seen anything of it.
        let early = [&START[..], &[Down(SHIFT), Rest(60)], &DROP, &[Rest(250)]].concat();
        let ended = ours.drag(clip(), &early);
        assert_eq!(ended, Ended::Taken { instead: true });
        assert_eq!(other.says(&ours.app, "text"), "/the/path");
        // Pressed over the other app, and the pointer rests from then on.
        for (name, key) in [("Shift", SHIFT), ("Control", CONTROL), ("Command", COMMAND)] {
            let late = after_start(&[
                Go(IN_THEIRS),
                Rest(200),
                Down(key),
                Rest(200),
                LetGo,
                Rest(250),
            ]);
            assert_eq!(
                ours.drag(clip(), &late),
                Ended::Taken { instead: true },
                "{name}"
            );
            assert_eq!(other.says(&ours.app, "text"), "/the/path", "{name}");
        }
        // Let go of again before the drop.
        let not_any_more = after_start(&[
            Down(SHIFT),
            Go(IN_THEIRS),
            Rest(200),
            Up(SHIFT),
            Rest(200),
            LetGo,
        ]);
        let ended = ours.drag(clip(), &not_any_more);
        assert_eq!(ended, Ended::Taken { instead: false });
        assert_eq!(other.says(&ours.app, "text"), "the clip");
    }

    fn no_drop_is_lost_while_the_content_changes(ours: &Ours) {
        let other = Other::start(&["taker", "takes"]);
        for wait in [0, 20, 40, 60, 80] {
            let steps = after_start(&[
                Go(IN_THEIRS),
                Rest(100),
                Down(SHIFT),
                Rest(wait),
                LetGo,
                Rest(150),
            ]);
            let ended = ours.drag(clip(), &steps);
            let took = other.says(&ours.app, "took");
            println!("let go {wait} ms after the key: {ended:?}, {took}");
            let Ended::Taken { instead } = ended else {
                panic!("{ended:?} after {wait} ms");
            };
            assert_eq!(took == format!("{TEXT}=/the/path"), instead);
        }
    }

    fn address(path: &Path) -> String {
        format!("file://{}", path.display())
    }

    fn files_are_only_ever_copied(ours: &Ours) {
        let folder = tempfile::tempdir().unwrap();
        let paths = ["one.txt", "two.txt"].map(|name| folder.path().join(name));
        for path in &paths {
            std::fs::write(path, "mine").unwrap();
        }
        let [one, two] = paths.each_ref().map(|path| address(path));
        let files = || load(vec![format("text/uri-list", &format!("{one}\r\n{two}"))]);
        let other = Other::start(&["taker", "takes"]);
        let held = |key| [&START[..], &[Down(key), Rest(60)], &DROP, &[Rest(250)]].concat();
        for steps in [after_start(&DROP), held(OPTION)] {
            let ended = ours.drag(files(), &steps);
            let over = other.says(&ours.app, "over");
            println!("two files: {over}");
            assert!(over.starts_with("1 "), "{over}");
            let took = other.says(&ours.app, "took");
            assert_eq!(took, format!("{FILE}={one} | {FILE}={two}"));
            assert_eq!(ended, Ended::Taken { instead: false });
        }
        let ended = ours.drag(files(), &held(COMMAND));
        let over = other.says(&ours.app, "over");
        println!("with Command: {over}");
        assert!(over.starts_with("1 ") && !over.contains(FILE), "{over}");
        assert_eq!(other.says(&ours.app, "took"), format!("{TEXT}=/the/path"));
        assert_eq!(ended, Ended::Taken { instead: true });
        for path in &paths {
            assert_eq!(std::fs::read_to_string(path).unwrap(), "mine");
        }
    }

    fn a_drag_that_nobody_takes_ends_nowhere(ours: &Ours) {
        let refuses = Other::start(&["taker", "refuses"]);
        assert_eq!(ours.drag(clip(), &after_start(&DROP)), Ended::Nowhere);
        drop(refuses);
        let _takes = Other::start(&["taker", "takes"]);
        let esc = [Rest(150), Down(ESC), Up(ESC), Rest(400), LetGo];
        let steps = [&START[..], &[Go(IN_THEIRS)], &esc].concat();
        assert_eq!(ours.drag(clip(), &steps), Ended::Nowhere);
        // The system tells of the end once the picture is back, and the button can be up by then.
        let steps = [&START[..], &[Go(ALSO_IN_OURS)], &esc].concat();
        let ended = ours.drag(clip(), &steps);
        assert!(matches!(ended, Ended::Nowhere | Ended::Here), "{ended:?}");
    }

    fn our_own_window_does_not_take_it_back(ours: &Ours) {
        ours.over.borrow_mut().clear();
        let steps = after_start(&[Go(ALSO_IN_OURS), Rest(150), LetGo]);
        assert_eq!(ours.drag(clip(), &steps), Ended::Here);
        assert_eq!(*ours.over.borrow(), []);
    }

    fn without_the_button_nothing_is_dragged(ours: &Ours) {
        ours.show();
        assert!(!is_held());
        let called = Rc::new(Cell::new(false));
        let then = {
            let called = called.clone();
            Box::new(move |_| called.set(true))
        };
        let handle = Some(ours.handle());
        assert!(ours.platform.drag(handle, clip(), then).is_err());
        run(&ours.app, Duration::from_millis(300));
        assert!(!called.get());
    }

    fn a_timer_goes_on_during_a_drag(ours: &Ours) {
        let _other = Other::start(&["taker", "takes"]);
        let last = Rc::new(Cell::new(Instant::now()));
        let longest = Rc::new(Cell::new(Duration::ZERO));
        let ticks = {
            let (last, longest) = (last.clone(), longest.clone());
            Ticks::start(Duration::from_millis(20), move || {
                let now = Instant::now();
                longest.set(longest.get().max(now - last.replace(now)));
            })
        };
        run(&ours.app, Duration::from_millis(200));
        longest.set(Duration::ZERO);
        ours.drag(clip(), &after_start(&DROP));
        println!(
            "longest time between two ticks of 20 ms: {:?}",
            longest.get()
        );
        assert!(longest.get() < Duration::from_millis(300));
        drop(ticks);
    }

    fn a_drag_outlives_our_window(ours: &Ours) {
        let other = Other::start(&["taker", "text"]);
        let app = ours.app.clone();
        let begun = Instant::now();
        let is_hidden = Rc::new(Cell::new(false));
        let hides = {
            let is_hidden = is_hidden.clone();
            Ticks::start(Duration::from_millis(50), move || {
                if begun.elapsed() > Duration::from_millis(700) && !is_hidden.replace(true) {
                    app.hide(None);
                }
            })
        };
        let steps = after_start(&[Go(IN_THEIRS), Rest(1200), Go(ALSO_IN_THEIRS), LetGo]);
        let ended = ours.drag(clip(), &steps);
        assert!(is_hidden.get() && !ours.window.isVisible());
        drop(hides);
        assert_eq!(ended, Ended::Taken { instead: false });
        assert_eq!(other.says(&ours.app, "text"), "the clip");
    }

    const BRING: [Do; 5] = [
        Press(IN_THEIRS),
        Rest(100),
        Go(ALSO_IN_THEIRS),
        Go(IN_OURS),
        Rest(200),
    ];

    fn what_is_dropped_comes_as_a_copy_of_it_would(ours: &Ours) {
        let drops = [&BRING[..], &[LetGo]].concat();
        let text = |private| Dropped {
            formats: vec![
                format("text/plain", "theirs"),
                format("text/html", "<b>theirs</b>"),
            ],
            private,
            from: None,
        };
        let expect = |kind: &str, file: &str, dropped: &Dropped| {
            let other = Other::start(&["giver", kind, file]);
            let (heard, ended) = ours.hears(&other, &drops);
            let [Over::Comes, Over::Gone, Over::Dropped(got)] = &heard[..] else {
                panic!("{kind}: {heard:?}");
            };
            let from = got.from.as_ref().and_then(|app| app.path.as_deref());
            assert_eq!(from, (kind == "text").then_some(FINDER), "{kind}");
            let got = Dropped {
                from: None,
                ..got.clone()
            };
            assert_eq!(got, *dropped, "{kind}");
            assert_eq!(ended, "1", "{kind}: the other app was told something else");
        };
        expect("text", "", &text(false));
        expect("private", "", &text(true));

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("theirs.txt");
        std::fs::write(&path, "theirs").unwrap();
        let file = address(&path);
        let dropped = Dropped {
            formats: vec![format("text/uri-list", &file)],
            private: false,
            from: None,
        };
        expect("file", &file, &dropped);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "theirs");
    }

    fn what_leaves_again_is_not_dropped(ours: &Ours) {
        let other = Other::start(&["giver", "text"]);
        let away = [&BRING[..], &[Go(IN_THEIRS), LetGo]].concat();
        let esc = [&BRING[..], &[Down(ESC), Up(ESC), Rest(400), LetGo]].concat();
        for steps in [away, esc] {
            let (heard, ended) = ours.hears(&other, &steps);
            assert_eq!(heard, [Over::Comes, Over::Gone]);
            assert_eq!(ended, "0");
        }
        drop(other);
        let promise = Other::start(&["giver", "promise"]);
        let drops = [&BRING[..], &[LetGo]].concat();
        let (heard, ended) = ours.hears(&promise, &drops);
        assert_eq!(heard, []);
        assert_eq!(ended, "0");
    }

    fn what_cannot_be_read_is_said(ours: &Ours) {
        let other = Other::start(&["giver", "broken"]);
        let drops = [&BRING[..], &[LetGo]].concat();
        let (heard, ended) = ours.hears(&other, &drops);
        assert_eq!(heard, [Over::Comes, Over::Gone, Over::Failed]);
        assert_eq!(ended, "0");
    }

    fn our_window_can_come_up_during_a_drag(ours: &Ours) {
        let other = Other::start(&["giver", "text"]);
        ours.app.hide(None);
        assert!(wait_for(&ours.app, || !ours.window.isVisible()));
        ours.over.borrow_mut().clear();
        let _at_work = at_work(&[
            Press(IN_THEIRS),
            Rest(100),
            Go(ALSO_IN_THEIRS),
            Rest(1000),
            Go(IN_OURS),
            Rest(200),
            LetGo,
        ]);
        other.says(&ours.app, "begun");
        run(&ours.app, Duration::from_millis(200));
        ours.show();
        run(&ours.app, Duration::from_millis(200));
        println!("our app is active: {}", ours.app.isActive());
        assert!(ours.app.isActive());
        assert_eq!(other.says(&ours.app, "ended"), "1");
        run(&ours.app, Duration::from_millis(100));
        let heard = ours.over.take();
        assert!(
            matches!(heard[..], [Over::Comes, Over::Gone, Over::Dropped(_)]),
            "{heard:?}"
        );
    }

    type Test = fn(&Ours);

    pub fn tests() {
        let started = Instant::now();
        let number = || NSPasteboard::generalPasteboard().changeCount();
        let before = number();
        let ours = Ours::new();
        let tests: [(&str, Test); 13] = [
            ("a_text_goes_into_another_app", a_text_goes_into_another_app),
            (
                "with_a_key_the_path_goes_instead",
                with_a_key_the_path_goes_instead,
            ),
            (
                "no_drop_is_lost_while_the_content_changes",
                no_drop_is_lost_while_the_content_changes,
            ),
            ("files_are_only_ever_copied", files_are_only_ever_copied),
            (
                "a_drag_that_nobody_takes_ends_nowhere",
                a_drag_that_nobody_takes_ends_nowhere,
            ),
            (
                "our_own_window_does_not_take_it_back",
                our_own_window_does_not_take_it_back,
            ),
            (
                "without_the_button_nothing_is_dragged",
                without_the_button_nothing_is_dragged,
            ),
            (
                "a_timer_goes_on_during_a_drag",
                a_timer_goes_on_during_a_drag,
            ),
            ("a_drag_outlives_our_window", a_drag_outlives_our_window),
            (
                "what_is_dropped_comes_as_a_copy_of_it_would",
                what_is_dropped_comes_as_a_copy_of_it_would,
            ),
            (
                "what_leaves_again_is_not_dropped",
                what_leaves_again_is_not_dropped,
            ),
            ("what_cannot_be_read_is_said", what_cannot_be_read_is_said),
            (
                "our_window_can_come_up_during_a_drag",
                our_window_can_come_up_during_a_drag,
            ),
        ];
        let mut failed = false;
        for (name, test) in tests {
            let begun = Instant::now();
            let passed = catch_unwind(AssertUnwindSafe(|| test(&ours))).is_ok();
            let how = if passed { "ok" } else { "FAILED" };
            println!("test {name} ... {how} ({:.1?})", begun.elapsed());
            failed |= !passed;
        }
        let keys =
            NSEvent::modifierFlags_class() & NSEventModifierFlags::DeviceIndependentFlagsMask;
        let left_alone = number() == before && !is_held() && keys.is_empty();
        println!(
            "test the_clipboard_and_the_mouse_are_left_alone ... {} ({:.1?} in all)",
            if left_alone { "ok" } else { "FAILED" },
            started.elapsed()
        );
        std::process::exit((failed || !left_alone).into());
    }
}
