use super::clipboard::{dropped_types, items_for, read_drop, writers};
use super::paste::windows;
use super::window::native;
use crate::Error;
use crate::drag::{Dropped, Ended, Load, OnOver, Over, Picture};
use block2::RcBlock;
use hoardling_core::App;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBitmapFormat, NSBitmapImageRep, NSDeviceRGBColorSpace,
    NSDragOperation, NSDraggingContext, NSDraggingDestination, NSDraggingInfo, NSDraggingItem,
    NSDraggingSession, NSDraggingSource, NSEvent, NSEventModifierFlags, NSEventType, NSImage,
    NSPasteboard, NSPasteboardNameDrag, NSRunningApplication, NSView, NSWindow,
};
use objc2_foundation::{
    NSArray, NSPoint, NSProcessInfo, NSRect, NSRunLoop, NSRunLoopCommonModes, NSSize, NSTimer,
};
use raw_window_handle::WindowHandle;
use std::cell::{Cell, OnceCell};
use std::ptr::{NonNull, null_mut};

/// How often the keys are looked at. The system tells of them only when the pointer moves.
const LOOK_SECONDS: f64 = 0.03;

const FINDER: &str = "com.apple.finder";

type Then = Box<dyn FnOnce(Ended)>;

struct Leaving {
    load: Load,
    window: isize,
    /// Whether the pasteboard has `Load::instead`.
    instead: Cell<bool>,
    /// The window under the pointer, and whether it is one of Finder.
    over: Cell<(isize, bool)>,
    /// What `instead` was when the drag first came over Finder.
    finder_saw: Cell<Option<bool>>,
    then: Cell<Option<Then>>,
    keys: OnceCell<Retained<NSTimer>>,
}

define_class!(
    // SAFETY: NSObject asks nothing of its subclasses, and there is no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Leaving]
    struct Source;

    // SAFETY: nothing to uphold.
    unsafe impl NSObjectProtocol for Source {}

    // SAFETY: the signatures are those of the protocol.
    unsafe impl NSDraggingSource for Source {
        // Never move or delete: the person's file stays where it is.
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn allows(&self, _: &NSDraggingSession, _: NSDraggingContext) -> NSDragOperation {
            NSDragOperation::Copy
        }

        // Command would ask for a move, and with that nobody would take it.
        #[unsafe(method(ignoreModifierKeysForDraggingSession:))]
        fn ignores_keys(&self, _: &NSDraggingSession) -> bool {
            true
        }

        // Between two ticks of the timer the pointer can cross the desktop, which belongs to Finder.
        #[unsafe(method(draggingSession:movedToPoint:))]
        fn moved(&self, _: &NSDraggingSession, at: NSPoint) {
            self.look(at);
        }

        #[unsafe(method(draggingSession:endedAtPoint:operation:))]
        fn ended(&self, _: &NSDraggingSession, at: NSPoint, operation: NSDragOperation) {
            // The timer holds the last reference that is ours.
            let source = self.retain();
            let leaving = source.ivars();
            if let Some(keys) = leaving.keys.get() {
                keys.invalidate();
            }
            let ended = if operation != NSDragOperation::None {
                Ended::Taken {
                    instead: leaving.instead.get(),
                }
            } else if !is_held() && window_at(at, self.mtm()) == leaving.window {
                Ended::Here
            } else {
                Ended::Nowhere
            };
            if let Some(then) = leaving.then.take() {
                then(ended);
            }
        }
    }
);

impl Source {
    /// At the keys, and at what is under the pointer.
    fn look(&self, at: NSPoint) {
        let leaving = self.ivars();
        // Once it is let go of, the other program may be reading.
        if !is_held() {
            return;
        }
        let window = window_at(at, self.mtm());
        if window != leaving.over.get().0 {
            let is_finder = owner_of(window).as_deref() == Some(FINDER);
            leaving.over.set((window, is_finder));
        }
        let now = leaving.instead.get();
        let instead = instead_over(
            leaving.over.get().1,
            wants_instead(),
            now,
            &leaving.finder_saw,
        );
        if instead == now {
            return;
        }
        // `drag` has made sure that both can be written.
        let Ok(items) = items_for(leaving.load.formats_with(instead)) else {
            return;
        };
        // SAFETY: a constant of the framework.
        let board = NSPasteboard::pasteboardWithName(unsafe { NSPasteboardNameDrag });
        if let [item] = &items[..] {
            // The new types come in one step. A program that finds nothing there says no, and that
            // counts until it looks again, so a drop could be lost.
            let types = item.types();
            // SAFETY: nobody has to deliver anything later, since all the data follows at once.
            unsafe { board.declareTypes_owner(&types, None) };
            for ty in types {
                board.setData_forType(item.dataForType(&ty).as_deref(), &ty);
            }
        } else {
            board.clearContents();
            board.writeObjects(&NSArray::from_retained_slice(&writers(items)));
        }
        leaving.instead.set(instead);
    }
}

impl Load {
    fn formats_with(&self, instead: bool) -> &[hoardling_core::Format] {
        if instead {
            &self.instead
        } else {
            &self.formats
        }
    }
}

/// Finder looks once in a drag and keeps what it saw. With other content at the drop, two files would
/// become one there.
fn instead_over(is_finder: bool, keys: bool, now: bool, finder_saw: &Cell<Option<bool>>) -> bool {
    if !is_finder {
        return keys;
    }
    let saw = finder_saw.get().unwrap_or(now);
    finder_saw.set(Some(saw));
    saw
}

/// The bundle identifier of the program that has this window.
fn owner_of(window: isize) -> Option<String> {
    let (pid, _) = windows()
        .into_iter()
        .find(|(_, id)| *id as isize == window)?;
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
    Some(app.bundleIdentifier()?.to_string())
}

fn wants_instead() -> bool {
    NSEvent::modifierFlags_class().intersects(
        NSEventModifierFlags::Shift | NSEventModifierFlags::Control | NSEventModifierFlags::Command,
    )
}

/// Whether the left button is down at this moment, whatever events are still waiting.
fn is_held() -> bool {
    NSEvent::pressedMouseButtons() & 1 != 0
}

fn window_at(point: NSPoint, mtm: MainThreadMarker) -> isize {
    NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(point, 0, mtm)
}

/// See `Platform::drag`.
pub(super) fn drag(window: WindowHandle<'_>, load: Load, then: Then) -> Result<(), Error> {
    let (window, mtm) = native(window)?;
    let view = window
        .contentView()
        .ok_or_else(|| Error::Os("the window has nothing in it".into()))?;
    let instead = wants_instead();
    items_for(load.formats_with(!instead))?;
    let items = items_for(load.formats_with(instead))?;

    let at = window.mouseLocationOutsideOfEventStream();
    let scale = window.backingScaleFactor();
    let plain = Picture {
        width: 32,
        height: 32,
        rgba: [128, 128, 128, 160].repeat(32 * 32),
        pointer: (16, 16),
    };
    let picture = load.picture.as_ref().unwrap_or(&plain);
    let image = image_of(picture, scale)
        .ok_or_else(|| Error::Os("the picture at the pointer cannot be made".into()))?;
    let image: &AnyObject = &image;
    let frame = view.convertRect_fromView(frame_of(picture, scale, at), None);
    let items = writers(items).into_iter().enumerate().map(|(n, writer)| {
        let item = NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), &writer);
        // One picture stands for all of them.
        let picture = (n == 0).then_some(image);
        // SAFETY: a picture is one of the kinds that it takes.
        unsafe { item.setDraggingFrame_contents(frame, picture) };
        item
    });
    let items = NSArray::from_retained_slice(&items.collect::<Vec<_>>());

    // The one of the press is long gone, and the session only looks at where it was.
    let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDragged,
        at,
        NSEventModifierFlags::empty(),
        NSProcessInfo::processInfo().systemUptime(),
        window.windowNumber(),
        None,
        0,
        1,
        1.0,
    )
    .ok_or_else(|| Error::Os("the system does not start a drag".into()))?;
    // Without this the drag would hang at the pointer until the next click.
    if !is_held() {
        return Err(Error::Os("the button is up already".into()));
    }

    let source = Source::alloc(mtm).set_ivars(Leaving {
        load,
        window: window.windowNumber(),
        instead: Cell::new(instead),
        over: Cell::new((0, false)),
        finder_saw: Cell::new(None),
        then: Cell::new(Some(then)),
        keys: OnceCell::new(),
    });
    // SAFETY: the plain initialiser of NSObject.
    let source: Retained<Source> = unsafe { msg_send![super(source), init] };
    // It also keeps the source, which the system may not do.
    let tick = {
        let source = source.clone();
        RcBlock::new(move |_: NonNull<NSTimer>| {
            autoreleasepool(|_| source.look(NSEvent::mouseLocation()))
        })
    };
    // SAFETY: the block is only run by the run loop of this thread, so it never has to be Send even
    // though the signature asks for it.
    let keys = unsafe { NSTimer::timerWithTimeInterval_repeats_block(LOOK_SECONDS, true, &tick) };
    // SAFETY: the mode is a constant. It stands for all the usual ones, and a drag has its own.
    unsafe { NSRunLoop::currentRunLoop().addTimer_forMode(&keys, NSRunLoopCommonModes) };
    let _ = source.ivars().keys.set(keys);
    view.beginDraggingSessionWithItems_event_source(
        &items,
        &event,
        ProtocolObject::from_ref(&*source),
    );
    Ok(())
}

/// `None` if the bytes do not fit the size, or there are none.
fn image_of(picture: &Picture, scale: f64) -> Option<Retained<NSImage>> {
    let [wide, high] = [picture.width, picture.height].map(|side| side as usize);
    if picture.rgba.is_empty() || wide.checked_mul(high)?.checked_mul(4)? != picture.rgba.len() {
        return None;
    }
    // SAFETY: without planes the system makes the room itself, and the numbers fit together.
    let pixels = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            null_mut(),
            wide as isize,
            high as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            NSBitmapFormat::AlphaNonpremultiplied,
            wide as isize * 4,
            32,
        )
    }?;
    let room = pixels.bitmapData();
    if room.is_null() {
        return None;
    }
    // SAFETY: it has this many bytes, and nobody else uses them yet.
    unsafe { room.copy_from_nonoverlapping(picture.rgba.as_ptr(), picture.rgba.len()) };
    let image = NSImage::initWithSize(NSImage::alloc(), size_of(picture, scale));
    image.addRepresentation(&pixels);
    Some(image)
}

fn size_of(picture: &Picture, scale: f64) -> NSSize {
    let [wide, high] = [picture.width, picture.height].map(|side| f64::from(side) / scale);
    NSSize::new(wide, high)
}

/// Where the picture is while the pointer is `at`. Both count upwards from the bottom of the window,
/// and the place of the pointer in the picture downwards from its top.
fn frame_of(picture: &Picture, scale: f64, at: NSPoint) -> NSRect {
    let size = size_of(picture, scale);
    let (right, down) = picture.pointer;
    let [right, down] = [right, down].map(|side| f64::from(side) / scale);
    NSRect::new(
        NSPoint::new(at.x - right, at.y - (size.height - down)),
        size,
    )
}

struct Coming {
    on: OnOver,
    is_over: Cell<bool>,
}

define_class!(
    /// Lies over the whole window, draws nothing and lets the mouse through. A view goes before the
    /// window, where winit takes files in its own way.
    // SAFETY: NSView asks nothing of its subclasses that is not kept here, and there is no Drop.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Coming]
    struct Catcher;

    // SAFETY: nothing to uphold.
    unsafe impl NSObjectProtocol for Catcher {}

    // SAFETY: the signature is that of NSView.
    impl Catcher {
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, _: NSPoint) -> Option<Retained<NSView>> {
            None
        }
    }

    // SAFETY: the signatures are those of the protocol.
    unsafe impl NSDraggingDestination for Catcher {
        #[unsafe(method(draggingEntered:))]
        fn entered(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            self.look_at(info)
        }

        // What it brings can change on the way, as ours does.
        #[unsafe(method(draggingUpdated:))]
        fn updated(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            self.look_at(info)
        }

        #[unsafe(method(draggingExited:))]
        fn exited(&self, _: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            self.is_gone();
        }

        #[unsafe(method(draggingEnded:))]
        fn ended(&self, _: &ProtocolObject<dyn NSDraggingInfo>) {
            self.is_gone();
        }

        #[unsafe(method(performDragOperation:))]
        fn perform(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            self.take(&info.draggingPasteboard())
        }
    }
);

impl Catcher {
    fn look_at(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
        // Only a drag of our own program has a source here.
        let is_taken = info.draggingSource().is_none()
            && info
                .draggingSourceOperationMask()
                .contains(NSDragOperation::Copy)
            && info
                .draggingPasteboard()
                .availableTypeFromArray(&dropped_types())
                .is_some();
        if !is_taken {
            self.is_gone();
            return NSDragOperation::None;
        }
        if !self.ivars().is_over.replace(true) {
            (self.ivars().on)(Over::Comes);
        }
        NSDragOperation::Copy
    }

    /// Without a yes the picture goes back to where it came from.
    fn take(&self, board: &NSPasteboard) -> bool {
        self.is_gone();
        let Ok(Some(copied)) = read_drop(board) else {
            (self.ivars().on)(Over::Failed);
            return false;
        };
        let source = copied.source;
        let from = source.path.is_some().then_some(App {
            program: source.program,
            path: source.path,
        });
        (self.ivars().on)(Over::Dropped(Dropped {
            formats: copied.capture.formats,
            private: source.private,
            from,
        }));
        true
    }

    fn is_gone(&self) {
        if self.ivars().is_over.replace(false) {
            (self.ivars().on)(Over::Gone);
        }
    }
}

/// See `Platform::take_drops`.
pub(super) fn take_drops(window: WindowHandle<'_>, on: OnOver) -> Result<(), Error> {
    let (window, mtm) = native(window)?;
    let view = window
        .contentView()
        .ok_or_else(|| Error::Os("the window has nothing in it".into()))?;
    // Of winit, which would say yes to files over the frame, and nothing would come of them.
    window.unregisterDraggedTypes();
    let catcher = Catcher::alloc(mtm).set_ivars(Coming {
        on,
        is_over: Cell::new(false),
    });
    // SAFETY: the plain initialiser of NSView.
    let catcher: Retained<Catcher> =
        unsafe { msg_send![super(catcher), initWithFrame: view.bounds()] };
    catcher.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    catcher.registerForDraggedTypes(&dropped_types());
    view.addSubview(&catcher);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture() -> Picture {
        Picture {
            width: 20,
            height: 10,
            rgba: [200, 0, 0, 128].repeat(200),
            pointer: (4, 2),
        }
    }

    #[test]
    fn the_pointer_keeps_its_place_in_the_picture() {
        let at = NSPoint::new(100.0, 50.0);
        let frame = |scale| frame_of(&picture(), scale, at);
        let rect = |x, y, wide, high| NSRect::new(NSPoint::new(x, y), NSSize::new(wide, high));
        assert_eq!(frame(1.0), rect(96.0, 42.0, 20.0, 10.0));
        assert_eq!(frame(2.0), rect(98.0, 46.0, 10.0, 5.0));
    }

    #[test]
    fn over_finder_the_content_stays_what_finder_saw_first() {
        const KEY: bool = true;
        // Each step is whether it is over Finder, whether a key is held, and what is there then.
        let check = |start: bool, steps: &[(bool, bool, bool)]| {
            let (mut now, finder_saw) = (start, Cell::new(None));
            for (n, (is_finder, keys, expected)) in steps.iter().enumerate() {
                now = instead_over(*is_finder, *keys, now, &finder_saw);
                assert_eq!(now, *expected, "step {n} of {steps:?}");
            }
        };
        // A key there, then on to another program, and back.
        check(
            false,
            &[
                (true, !KEY, false),
                (true, KEY, false),
                (false, KEY, true),
                (true, KEY, false),
                (false, !KEY, false),
            ],
        );
        // The key comes together with Finder, which saw what was there until then.
        check(false, &[(false, !KEY, false), (true, KEY, false)]);
        // Held from the start, and let go of there.
        check(
            true,
            &[
                (true, KEY, true),
                (true, !KEY, true),
                (false, !KEY, false),
                (true, !KEY, true),
            ],
        );
    }

    #[test]
    fn a_picture_has_all_its_pixels_at_two_for_a_point() {
        let image = image_of(&picture(), 2.0).expect("a picture");
        assert_eq!(image.size(), NSSize::new(10.0, 5.0));
        let pixels = image.representations().firstObject().unwrap();
        assert_eq!((pixels.pixelsWide(), pixels.pixelsHigh()), (20, 10));
    }

    #[test]
    fn a_picture_whose_bytes_do_not_fit_is_refused() {
        let with = |width, rgba: &[u8]| Picture {
            width,
            rgba: rgba.to_vec(),
            ..picture()
        };
        assert!(image_of(&with(20, &[0; 799]), 1.0).is_none());
        assert!(image_of(&with(0, &[]), 1.0).is_none());
    }
}
