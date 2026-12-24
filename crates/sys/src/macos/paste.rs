use crate::{Blocked, Error, Pasted};
use objc2::MainThreadMarker;
use objc2::runtime::NSObjectProtocol;
use objc2::{msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSRunningApplication, NSWorkspace,
};
use objc2_application_services::{
    AXIsProcessTrusted, AXIsProcessTrustedWithOptions, kAXTrustedCheckOptionPrompt,
};
use objc2_core_foundation::{CFBoolean, CFData, CFDictionary, CFRetained, CFString, CFType};
use objc2_core_graphics::{
    CGEvent, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
};
use std::ptr::NonNull;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

type Pid = i32;

static TARGET: Mutex<Option<Pid>> = Mutex::new(None);

const POLL: Duration = Duration::from_millis(10);
// Two waits of this length, so about 300 ms in the worst case.
const POLLS: u32 = 15;
const SETTLE: Duration = Duration::from_millis(20);

// Virtual key code of V on a US keyboard, used until a layout has been read.
const ANSI_V: u16 = 9;
static V_KEY: AtomicU16 = AtomicU16::new(ANSI_V);

trait Desktop {
    fn trusted(&self) -> bool;
    fn frontmost(&self) -> Option<Pid>;
    fn running(&self, pid: Pid) -> bool;
    /// False when the system did not take the request.
    fn activate(&self, pid: Pid) -> bool;
    fn send_paste(&self) -> Result<(), Error>;
    fn pause(&self, time: Duration);
}

/// Main thread only: it reads the keyboard layout, which the system insists
/// on being done there.
pub fn remember_target() {
    refresh_v_key();
    if let Some(pid) = System.frontmost().filter(|pid| *pid != own_pid()) {
        *lock_target() = Some(pid);
    }
}

/// Main thread only. Call it when the user picks a clip, before `paste`.
/// Hiding our app hands the front back, and on macOS 14 and later we also
/// yield activation to the remembered app, which newer systems require
/// before they let another app be brought forward.
pub fn give_way() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let target = *lock_target();
    let running = target.and_then(NSRunningApplication::runningApplicationWithProcessIdentifier);
    if let Some(running) = running
        && app.respondsToSelector(sel!(yieldActivationToApplication:))
    {
        app.yieldActivationToApplication(&running);
    }
    app.hide(None);
}

/// For a worker thread, since it waits for the other app to come forward and
/// may block for a fraction of a second. It never reads the layout.
pub fn paste() -> Result<Pasted, Error> {
    let target = *lock_target();
    paste_with(&System, target)
}

/// Shows the system's Accessibility prompt. Returns whether access is already granted.
pub fn request_permission() -> bool {
    let Some(yes) = (unsafe { objc2_core_foundation::kCFBooleanTrue }) else {
        return false;
    };
    let key: &CFString = unsafe { kAXTrustedCheckOptionPrompt };
    let options = CFDictionary::<CFString, CFBoolean>::from_slices(&[key], &[yes]);
    unsafe { AXIsProcessTrustedWithOptions(Some(options.as_opaque())) }
}

fn paste_with(desktop: &dyn Desktop, target: Option<Pid>) -> Result<Pasted, Error> {
    if !desktop.trusted() {
        return Ok(Pasted::OnlyCopied(Blocked::NeedsPermission));
    }
    let Some(pid) = target.filter(|pid| desktop.running(*pid)) else {
        return Ok(Pasted::OnlyCopied(Blocked::NoTarget));
    };
    if !wait_for_front(desktop, pid) {
        // Hiding our app usually did it already; ask directly only if it did not.
        if !desktop.activate(pid) || !wait_for_front(desktop, pid) {
            return Ok(Pasted::OnlyCopied(Blocked::NotInFront));
        }
    }
    desktop.pause(SETTLE);
    desktop.send_paste()?;
    Ok(Pasted::Sent)
}

fn wait_for_front(desktop: &dyn Desktop, pid: Pid) -> bool {
    for _ in 0..POLLS {
        if desktop.frontmost() == Some(pid) {
            return true;
        }
        desktop.pause(POLL);
    }
    false
}

fn lock_target() -> std::sync::MutexGuard<'static, Option<Pid>> {
    TARGET.lock().unwrap_or_else(|e| e.into_inner())
}

fn own_pid() -> Pid {
    std::process::id() as Pid
}

struct System;

impl Desktop for System {
    fn trusted(&self) -> bool {
        unsafe { AXIsProcessTrusted() }
    }

    fn frontmost(&self) -> Option<Pid> {
        let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
        Some(app.processIdentifier())
    }

    fn running(&self, pid: Pid) -> bool {
        NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
            .is_some_and(|app| !app.isTerminated())
    }

    fn activate(&self, pid: Pid) -> bool {
        let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) else {
            return false;
        };
        // `activate` arrived in macOS 14, where the options of the old call stopped working.
        if app.respondsToSelector(sel!(activate)) {
            let _: () = unsafe { msg_send![&*app, activate] };
            true
        } else {
            #[allow(deprecated)]
            let options = NSApplicationActivationOptions::ActivateAllWindows
                | NSApplicationActivationOptions::ActivateIgnoringOtherApps;
            app.activateWithOptions(options)
        }
    }

    fn send_paste(&self) -> Result<(), Error> {
        let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState);
        let key = V_KEY.load(Ordering::Relaxed);
        for down in [true, false] {
            let event = CGEvent::new_keyboard_event(source.as_deref(), key, down)
                .ok_or_else(|| Error::Os("could not create the paste key event".into()))?;
            CGEvent::set_flags(Some(&event), CGEventFlags::MaskCommand);
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
        }
        Ok(())
    }

    fn pause(&self, time: Duration) {
        std::thread::sleep(time);
    }
}

// Cmd+V goes to whichever key makes a V while Command is held, which is not
// key 9 on Dvorak, Colemak and similar layouts. Layouts without Latin letters
// fall back to the ASCII-capable layout the system uses for shortcuts.
fn find_v_key(letter_for: impl Fn(u16) -> Option<char>) -> Option<u16> {
    // The letter keys and the punctuation among them all sit below 0x32.
    (0..0x32).find(|code| letter_for(*code).is_some_and(|c| c.eq_ignore_ascii_case(&'v')))
}

fn refresh_v_key() {
    // The input source calls assert that they run on the main thread, and
    // that assertion aborts the process on recent systems.
    if unsafe { pthread_main_np() } == 0 {
        return;
    }
    store_v_key(read_v_key());
}

// A failed lookup drops back to the US key rather than keeping the code of a
// layout the user may have switched away from.
fn store_v_key(found: Option<u16>) {
    V_KEY.store(found.unwrap_or(ANSI_V), Ordering::Relaxed);
}

fn read_v_key() -> Option<u16> {
    let source = NonNull::new(unsafe { TISCopyCurrentASCIICapableKeyboardLayoutInputSource() })?;
    // Copy rule: we own the source and release it when this drops.
    let source: CFRetained<CFType> = unsafe { CFRetained::from_raw(source) };
    let data = unsafe { TISGetInputSourceProperty(&source, kTISPropertyUnicodeKeyLayoutData) };
    let layout = unsafe { data.as_ref()? };
    let bytes = unsafe { layout.as_bytes_unchecked() };
    if bytes.is_empty() {
        return None;
    }
    let keyboard = CGEventSource::keyboard_type(None);
    find_v_key(|code| {
        let mut dead = 0u32;
        let mut length = 0usize;
        let mut text = [0u16; 4];
        let status = unsafe {
            UCKeyTranslate(
                bytes.as_ptr(),
                code,
                KEY_ACTION_DISPLAY,
                COMMAND_STATE,
                keyboard,
                NO_DEAD_KEYS,
                &mut dead,
                text.len(),
                &mut length,
                text.as_mut_ptr(),
            )
        };
        if status != 0 || length != 1 {
            return None;
        }
        char::from_u32(u32::from(text[0]))
    })
}

const KEY_ACTION_DISPLAY: u16 = 3;
// cmdKey is 0x100 in event modifiers, and UCKeyTranslate takes them shifted right by 8.
const COMMAND_STATE: u32 = 1;
const NO_DEAD_KEYS: u32 = 1;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyUnicodeKeyLayoutData: &'static CFString;
    fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> *mut CFType;
    fn TISGetInputSourceProperty(source: &CFType, key: &CFString) -> *const CFData;
    #[allow(clippy::too_many_arguments)]
    fn UCKeyTranslate(
        layout: *const u8,
        key_code: u16,
        key_action: u16,
        modifier_state: u32,
        keyboard_type: u32,
        options: u32,
        dead_key_state: *mut u32,
        max_length: usize,
        actual_length: *mut usize,
        text: *mut u16,
    ) -> i32;
}

unsafe extern "C" {
    fn pthread_main_np() -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    const TARGET_PID: Pid = 42;

    struct Fake {
        trusted: bool,
        running: bool,
        // Target shows up in front on this call of frontmost(), if ever.
        comes_by_itself_on_call: Option<u32>,
        activation_works: bool,
        front: Cell<Option<Pid>>,
        calls: Cell<u32>,
        log: RefCell<Vec<&'static str>>,
        slept: Cell<Duration>,
    }

    impl Fake {
        fn new() -> Fake {
            Fake {
                trusted: true,
                running: true,
                comes_by_itself_on_call: None,
                activation_works: true,
                front: Cell::new(Some(1)),
                calls: Cell::new(0),
                log: RefCell::new(Vec::new()),
                slept: Cell::new(Duration::ZERO),
            }
        }

        fn log(&self) -> Vec<&'static str> {
            self.log.borrow().clone()
        }
    }

    impl Desktop for Fake {
        fn trusted(&self) -> bool {
            self.trusted
        }

        fn frontmost(&self) -> Option<Pid> {
            self.calls.set(self.calls.get() + 1);
            if self.comes_by_itself_on_call == Some(self.calls.get()) {
                self.front.set(Some(TARGET_PID));
            }
            self.front.get()
        }

        fn running(&self, _pid: Pid) -> bool {
            self.running
        }

        fn activate(&self, _pid: Pid) -> bool {
            self.log.borrow_mut().push("activate");
            if self.activation_works {
                self.front.set(Some(TARGET_PID));
            }
            self.activation_works
        }

        fn send_paste(&self) -> Result<(), Error> {
            self.log.borrow_mut().push("paste");
            Ok(())
        }

        fn pause(&self, time: Duration) {
            self.slept.set(self.slept.get() + time);
        }
    }

    #[test]
    fn already_in_front_is_pasted_without_activating() {
        let fake = Fake::new();
        fake.front.set(Some(TARGET_PID));
        assert_eq!(paste_with(&fake, Some(TARGET_PID)).unwrap(), Pasted::Sent);
        assert_eq!(fake.log(), ["paste"]);
    }

    #[test]
    fn target_that_comes_forward_after_give_way_is_not_activated() {
        let mut fake = Fake::new();
        fake.comes_by_itself_on_call = Some(4);
        assert_eq!(paste_with(&fake, Some(TARGET_PID)).unwrap(), Pasted::Sent);
        assert_eq!(fake.log(), ["paste"]);
    }

    #[test]
    fn activates_only_when_waiting_did_not_work() {
        let fake = Fake::new();
        assert_eq!(paste_with(&fake, Some(TARGET_PID)).unwrap(), Pasted::Sent);
        assert_eq!(fake.log(), ["activate", "paste"]);
    }

    #[test]
    fn refusal_gives_not_in_front_and_no_keystroke() {
        let mut fake = Fake::new();
        fake.activation_works = false;
        let result = paste_with(&fake, Some(TARGET_PID)).unwrap();
        assert_eq!(result, Pasted::OnlyCopied(Blocked::NotInFront));
        assert_eq!(fake.log(), ["activate"]);
        assert!(fake.slept.get() <= Duration::from_millis(350));
    }

    #[test]
    fn closed_target_gives_no_target_without_waiting() {
        let mut fake = Fake::new();
        fake.running = false;
        let result = paste_with(&fake, Some(TARGET_PID)).unwrap();
        assert_eq!(result, Pasted::OnlyCopied(Blocked::NoTarget));
        assert!(fake.log().is_empty());
        assert_eq!(fake.slept.get(), Duration::ZERO);
    }

    #[test]
    fn nothing_remembered_gives_no_target() {
        let fake = Fake::new();
        let result = paste_with(&fake, None).unwrap();
        assert_eq!(result, Pasted::OnlyCopied(Blocked::NoTarget));
        assert!(fake.log().is_empty());
    }

    #[test]
    fn without_trust_nothing_is_activated_or_typed() {
        let mut fake = Fake::new();
        fake.trusted = false;
        let result = paste_with(&fake, Some(TARGET_PID)).unwrap();
        assert_eq!(result, Pasted::OnlyCopied(Blocked::NeedsPermission));
        assert!(fake.log().is_empty());
    }

    #[test]
    fn v_key_follows_the_layout() {
        let qwerty = |code| (code == 9).then_some('v');
        assert_eq!(find_v_key(qwerty), Some(9));
        // Dvorak puts V where US keyboards have the period.
        let dvorak = |code| (code == 47).then_some('V');
        assert_eq!(find_v_key(dvorak), Some(47));
        assert_eq!(find_v_key(|_| None), None);
        assert_eq!(find_v_key(|_| Some('x')), None);
    }

    #[test]
    fn a_failed_lookup_resets_to_the_us_key() {
        store_v_key(Some(47));
        assert_eq!(V_KEY.load(Ordering::Relaxed), 47);
        store_v_key(None);
        assert_eq!(V_KEY.load(Ordering::Relaxed), ANSI_V);
    }

    #[test]
    fn remembered_target_is_never_us() {
        remember_target();
        let remembered = *lock_target();
        assert_ne!(remembered, Some(own_pid()));
    }

    #[test]
    fn real_paste_with_nothing_remembered_types_nothing() {
        let result = paste_with(&System, None).unwrap();
        assert_ne!(result, Pasted::Sent);
    }
}
