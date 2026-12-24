use super::paste::{Desktop, Step, System, TYPING, Typing, lock_target, reach, releases};
use crate::type_text::{Keys, Piece, Typed, drive, refused};
use crate::{Blocked, Error};
use objc2::rc::autoreleasepool;
use objc2_application_services::{AXError, AXUIElement};
use objc2_core_foundation::{CFRetained, CFString, CFType};
use objc2_core_graphics::{
    CGEvent, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
};
use std::ptr::NonNull;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

const RETURN: u16 = 0x24;
const TAB: u16 = 0x30;
const ESCAPE: u16 = 0x35;
const SHIFT: u16 = 0x38;
const OPTION: u16 = 0x3A;

/// A key event and the text it carries, if it types a character.
type Stroke = (Step, Option<Vec<u16>>);

/// Types into the app remembered by `remember_target`, bringing it forward
/// first. Call it from a worker thread, after `give_way` as for a paste. An
/// error before the first key means nothing was typed.
pub fn type_text(text: &str, delay: Duration, stop: &AtomicBool) -> Result<Typed, Error> {
    autoreleasepool(|_| {
        let target = *lock_target();
        reach(&System, target).map_err(refused)?;
        let pid = target.ok_or_else(|| refused(Blocked::NoTarget))?;
        let layout = TYPING.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut keyboard = Keyboard {
            pid,
            window: focused_window(pid),
            layout,
        };
        drive(text, delay, stop, &mut keyboard)
    })
}

struct Keyboard {
    pid: i32,
    // The app staying in front is not enough: another of its windows must not
    // get the rest of the text.
    window: Option<CFRetained<CFType>>,
    layout: Vec<Typing>,
}

impl Keys for Keyboard {
    fn may_go_on(&mut self) -> bool {
        autoreleasepool(|_| {
            !CGEventSource::key_state(CGEventSourceStateID::HIDSystemState, ESCAPE)
                && System.frontmost() == Some(self.pid)
                && focused_window(self.pid) == self.window
        })
    }

    fn press(&mut self, piece: Piece) -> Result<(), Error> {
        let strokes = strokes(piece, &self.layout);
        let chord: Vec<Step> = strokes.iter().map(|(step, _)| *step).collect();
        let held = releases(&chord, |code| {
            CGEventSource::key_state(CGEventSourceStateID::HIDSystemState, code)
        });
        let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState);
        // All are made before the first is posted, so a failure leaves no key down.
        let events = held
            .into_iter()
            .map(|step| (step, None))
            .chain(strokes)
            .map(|(step, text)| {
                let event = CGEvent::new_keyboard_event(source.as_deref(), step.code, !step.up)
                    .ok_or_else(|| Error::Os("could not create a key event".into()))?;
                CGEvent::set_flags(Some(&event), step.flags);
                if let Some(text) = text {
                    // SAFETY: the pointer and length describe `text`, which is copied.
                    unsafe {
                        CGEvent::keyboard_set_unicode_string(
                            Some(&event),
                            text.len() as _,
                            text.as_ptr(),
                        );
                    }
                }
                Ok(event)
            })
            .collect::<Result<Vec<_>, Error>>()?;
        for event in &events {
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(event));
        }
        Ok(())
    }
}

fn focused_window(pid: i32) -> Option<CFRetained<CFType>> {
    // SAFETY: any process id is accepted.
    let app = unsafe { AXUIElement::new_application(pid) };
    let mut value: *const CFType = std::ptr::null();
    // SAFETY: `value` outlives the call.
    let status = unsafe {
        app.copy_attribute_value(
            &CFString::from_static_str("AXFocusedWindow"),
            NonNull::from(&mut value),
        )
    };
    if status != AXError::Success {
        return None;
    }
    // SAFETY: copy rule, so the value is ours to release.
    NonNull::new(value.cast_mut()).map(|value| unsafe { CFRetained::from_raw(value) })
}

fn strokes(piece: Piece, layout: &[Typing]) -> Vec<Stroke> {
    let (code, flags, text) = match piece {
        Piece::Enter => (RETURN, CGEventFlags::empty(), None),
        Piece::Tab => (TAB, CGEventFlags::empty(), None),
        Piece::Char(c) => {
            // A character no key types still has to be sent with some key code.
            let found = layout.iter().find(|(typed, ..)| *typed == c);
            let (code, flags) = found.map_or((0, CGEventFlags::empty()), |f| (f.1, f.2));
            let text = c.encode_utf16(&mut [0; 2]).to_vec();
            (code, flags, Some(text))
        }
    };
    let mut modifiers = Vec::new();
    if flags.contains(CGEventFlags::MaskShift) {
        modifiers.push((SHIFT, CGEventFlags::MaskShift));
    }
    if flags.contains(CGEventFlags::MaskAlternate) {
        modifiers.push((OPTION, CGEventFlags::MaskAlternate));
    }
    let mut down = CGEventFlags::empty();
    let mut steps = Vec::new();
    for &(code, flag) in &modifiers {
        down |= flag;
        let step = Step {
            code,
            up: false,
            flags: down,
        };
        steps.push((step, None));
    }
    for up in [false, true] {
        let step = Step {
            code,
            up,
            flags: down,
        };
        steps.push((step, text.clone()));
    }
    for &(code, flag) in modifiers.iter().rev() {
        down.remove(flag);
        let step = Step {
            code,
            up: true,
            flags: down,
        };
        steps.push((step, None));
    }
    steps
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(code: u16, up: bool, flags: CGEventFlags) -> Step {
        Step { code, up, flags }
    }

    #[test]
    fn a_character_of_the_layout_is_its_key_with_its_modifiers() {
        let shift = CGEventFlags::MaskShift;
        let none = CGEventFlags::empty();
        let layout = [('@', 19, shift)];
        let text = Some(vec![u16::from(b'@')]);
        assert_eq!(
            strokes(Piece::Char('@'), &layout),
            [
                (step(SHIFT, false, shift), None),
                (step(19, false, shift), text.clone()),
                (step(19, true, shift), text),
                (step(SHIFT, true, none), None),
            ]
        );
    }

    #[test]
    fn other_characters_travel_as_text() {
        let sent = strokes(Piece::Char('\u{1f600}'), &[]);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].1, Some(vec![0xd83d, 0xde00]));
        let enter = strokes(Piece::Enter, &[]);
        assert_eq!(enter[0], (step(RETURN, false, CGEventFlags::empty()), None));
    }
}
