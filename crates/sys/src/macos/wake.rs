use crate::Error;
use crate::shell::contained;
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_app_kit::{NSWorkspace, NSWorkspaceDidWakeNotification};
use objc2_foundation::{NSNotification, NSNotificationCenter};
use std::ptr::NonNull;

/// Dropping it ends the watch.
pub struct Watch {
    observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

/// Main thread only: that is where the system tells about it, and where the
/// callback runs.
pub fn watch(on_wake: Box<dyn Fn()>) -> Result<Watch, Error> {
    let block = RcBlock::new(move |_: NonNull<NSNotification>| contained(&on_wake));
    // SAFETY: without a queue the block runs on the thread that posts, which is
    // the main thread, so it never has to be Send.
    let observer = unsafe {
        center().addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceDidWakeNotification),
            None,
            None,
            &block,
        )
    };
    Ok(Watch { observer })
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: this is the object that adding the observer returned.
        unsafe { center().removeObserver((*self.observer).as_ref()) };
    }
}

fn center() -> Retained<NSNotificationCenter> {
    NSWorkspace::sharedWorkspace().notificationCenter()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn waking_is_reported_until_the_watch_is_dropped() {
        // SAFETY: the name is a constant and nothing is passed along.
        let wake = || unsafe {
            center().postNotificationName_object(NSWorkspaceDidWakeNotification, None);
        };
        let count = Rc::new(Cell::new(0));
        let counter = count.clone();
        let watch = watch(Box::new(move || counter.set(counter.get() + 1))).unwrap();
        wake();
        wake();
        assert_eq!(count.get(), 2);
        drop(watch);
        wake();
        assert_eq!(count.get(), 2);
    }
}
