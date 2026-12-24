use crate::{Blocked, Error, Pasted};
use objc2::runtime::NSObjectProtocol;
use objc2::{msg_send, sel};
use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication, NSWorkspace};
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
const POLLS: u32 = 30;
const SETTLE: Duration = Duration::from_millis(20);

// Virtual key code of V on a US keyboard, used until a layout has been read.
const ANSI_V: u16 = 9;
static V_KEY: AtomicU16 = AtomicU16::new(ANSI_V);

trait Desktop {
    fn trusted(&self) -> bool;
    fn frontmost(&self) -> Option<Pid>;
    /// False when the app is gone or refuses to be activated.
    fn activate(&self, pid: Pid) -> bool;
    fn send_paste(&self) -> Result<(), Error>;
    fn pause(&self, time: Duration);
}

pub fn remember_target() {
    refresh_v_key();
    if let Some(pid) = System.frontmost().filter(|pid| *pid != own_pid()) {
        *lock_target() = Some(pid);
    }
}

pub fn paste() -> Result<Pasted, Error> {
    refresh_v_key();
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
    let Some(pid) = target else {
        return Ok(Pasted::OnlyCopied(Blocked::NoTarget));
    };
    if !bring_to_front(desktop, pid) {
        return Ok(Pasted::OnlyCopied(Blocked::NoTarget));
    }
    desktop.pause(SETTLE);
    desktop.send_paste()?;
    Ok(Pasted::Sent)
}

fn bring_to_front(desktop: &dyn Desktop, pid: Pid) -> bool {
    if desktop.frontmost() == Some(pid) {
        return true;
    }
    if !desktop.activate(pid) {
        return false;
    }
    for _ in 0..POLLS {
        desktop.pause(POLL);
        if desktop.frontmost() == Some(pid) {
            return true;
        }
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

    fn activate(&self, pid: Pid) -> bool {
        let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) else {
            return false;
        };
        if app.isTerminated() {
            return false;
        }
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
    if let Some(code) = read_v_key() {
        V_KEY.store(code, Ordering::Relaxed);
    }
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

    struct Fake {
        trusted: bool,
        gone: bool,
        // Number of frontmost() calls after activation before the target shows up.
        front_after: Option<u32>,
        front: Cell<Option<Pid>>,
        calls_since_activate: Cell<Option<u32>>,
        log: RefCell<Vec<&'static str>>,
        slept: Cell<Duration>,
    }

    impl Fake {
        fn new() -> Fake {
            Fake {
                trusted: true,
                gone: false,
                front_after: Some(3),
                front: Cell::new(Some(1)),
                calls_since_activate: Cell::new(None),
                log: RefCell::new(Vec::new()),
                slept: Cell::new(Duration::ZERO),
            }
        }

        fn log(&self) -> Vec<&'static str> {
            self.log.borrow().clone()
        }
    }

    const TARGET_PID: Pid = 42;

    impl Desktop for Fake {
        fn trusted(&self) -> bool {
            self.trusted
        }

        fn frontmost(&self) -> Option<Pid> {
            if let Some(n) = self.calls_since_activate.get() {
                self.calls_since_activate.set(Some(n + 1));
                if self.front_after.is_some_and(|after| n + 1 >= after) {
                    self.front.set(Some(TARGET_PID));
                }
            }
            self.front.get()
        }

        fn activate(&self, _pid: Pid) -> bool {
            self.log.borrow_mut().push("activate");
            self.calls_since_activate.set(Some(0));
            !self.gone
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
    fn pastes_once_the_target_is_in_front() {
        let fake = Fake::new();
        let result = paste_with(&fake, Some(TARGET_PID)).unwrap();
        assert_eq!(result, Pasted::Sent);
        assert_eq!(fake.log(), ["activate", "paste"]);
    }

    #[test]
    fn already_in_front_is_not_activated_again() {
        let fake = Fake::new();
        fake.front.set(Some(TARGET_PID));
        assert_eq!(paste_with(&fake, Some(TARGET_PID)).unwrap(), Pasted::Sent);
        assert_eq!(fake.log(), ["paste"]);
    }

    #[test]
    fn target_that_never_comes_forward_gets_no_keystroke() {
        let mut fake = Fake::new();
        fake.front_after = None;
        let result = paste_with(&fake, Some(TARGET_PID)).unwrap();
        assert_eq!(result, Pasted::OnlyCopied(Blocked::NoTarget));
        assert_eq!(fake.log(), ["activate"]);
        assert!(fake.slept.get() <= Duration::from_millis(350));
    }

    #[test]
    fn closed_target_gives_no_target() {
        let mut fake = Fake::new();
        fake.gone = true;
        let result = paste_with(&fake, Some(TARGET_PID)).unwrap();
        assert_eq!(result, Pasted::OnlyCopied(Blocked::NoTarget));
        assert_eq!(fake.log(), ["activate"]);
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
    fn refreshing_keeps_a_key_from_the_main_block() {
        // Runs the real layout lookup when the test happens to be on the main thread.
        refresh_v_key();
        assert!(V_KEY.load(Ordering::Relaxed) < 0x32);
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
