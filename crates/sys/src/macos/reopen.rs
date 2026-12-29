use crate::Event;
use crate::shell::contained;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol};
use objc2::{AnyThread, DefinedClass, define_class, msg_send, sel};
use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager};
use std::rc::Rc;

/// `kCoreEventClass` and `kAEReopenApplication`. The Finder, Spotlight and the Dock send it when
/// somebody opens an app that runs already.
const REOPEN: (u32, u32) = (u32::from_be_bytes(*b"aevt"), u32::from_be_bytes(*b"rapp"));

define_class!(
    // SAFETY: NSObject has no subclassing rules, and the class has no Drop.
    #[unsafe(super(NSObject))]
    #[name = "HoardlingReopenHandler"]
    #[ivars = Rc<dyn Fn(Event)>]
    struct Handler;

    unsafe impl NSObjectProtocol for Handler {}

    impl Handler {
        #[unsafe(method(reopen:withReply:))]
        fn reopen(
            &self,
            _event: Option<&NSAppleEventDescriptor>,
            _reply: Option<&NSAppleEventDescriptor>,
        ) {
            contained(|| (self.ivars())(Event::OpenedAgain));
        }
    }
);

/// Dropping it ends the watch.
pub(super) struct Watch {
    // The system does not keep it alive.
    _handler: Retained<Handler>,
}

/// Call on the main thread once the app has launched, or AppKit puts its own handler over this one. That
/// one would only ask the application delegate, which is winit's and has no answer.
pub(super) fn watch(on_event: Rc<dyn Fn(Event)>) -> Watch {
    let handler = Handler::alloc().set_ivars(on_event);
    // SAFETY: the plain initialiser of NSObject.
    let handler: Retained<Handler> = unsafe { msg_send![super(handler), init] };
    let manager = NSAppleEventManager::sharedAppleEventManager();
    let (class, id) = REOPEN;
    // SAFETY: the handler has this method with the two arguments that the manager passes, and it lives
    // until `drop` takes it out again.
    unsafe {
        let () = msg_send![
            &*manager,
            setEventHandler: &*handler,
            andSelector: sel!(reopen:withReply:),
            forEventClass: class,
            andEventID: id,
        ];
    }
    Watch { _handler: handler }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let manager = NSAppleEventManager::sharedAppleEventManager();
        let (class, id) = REOPEN;
        // SAFETY: the method takes two four-letter codes.
        unsafe {
            let () = msg_send![&*manager, removeEventHandlerForEventClass: class, andEventID: id];
        }
    }
}
