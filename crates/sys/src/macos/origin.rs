use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSRunningApplication, NSWorkspace};
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_graphics::{
    CGPreflightScreenCaptureAccess, CGWindowListCopyWindowInfo, CGWindowListOption,
    kCGNullWindowID, kCGWindowLayer, kCGWindowName, kCGWindowOwnerPID,
};
use objc2_foundation::{
    NSData, NSDictionary, NSPropertyListReadOptions, NSPropertyListSerialization, NSString,
};

use crate::origin::{Origin, clean_address, clean_title};

const SOURCE_TYPE: &str = "org.nspasteboard.source";
/// Chrome and the browsers built on it.
const CHROMIUM_ADDRESS: &str = "org.chromium.source-url";
/// Safari. The archive holds the copied part and the address of its page.
const WEB_ARCHIVE: &str = "com.apple.webarchive";
const MAX_ARCHIVE_BYTES: usize = 64 << 20;

/// What `look` found, to hand to `origin` on the worker thread.
#[derive(Debug, Clone)]
pub struct Seen {
    front: Option<Origin>,
    count: isize,
}

/// Call this on the main thread as soon as the clipboard changes, before focus
/// or a title moves on. It never waits for another app.
pub fn look() -> Seen {
    autoreleasepool(|_| {
        let front = NSWorkspace::sharedWorkspace().frontmostApplication();
        Seen {
            count: NSPasteboard::generalPasteboard().changeCount(),
            front: front
                .filter(|app| app.processIdentifier() != own_pid())
                .map(|app| describe(&app)),
        }
    })
}

/// Adds what the clipboard itself tells: the page address, and the owner when
/// the program that copied left its name. macOS does not tell who owns the
/// clipboard, so without that name the result is a guess.
///
/// Call it on the worker thread once `clipboard::read` has returned a clip:
/// that turns away private clips, and any question about reading the clipboard
/// has been answered by then.
pub fn origin(seen: Seen) -> Origin {
    autoreleasepool(|_| {
        let clipboard = NSPasteboard::generalPasteboard();
        let items: Vec<_> = clipboard
            .pasteboardItems()
            .map(|items| items.iter().collect())
            .unwrap_or_default();
        let declared = text_of(&items, SOURCE_TYPE).filter(|id| !id.is_empty());
        let page_address = page_address(&items);
        // By now it may hold another program's copy.
        if clipboard.changeCount() != seen.count {
            return Origin::settle(None, seen.front);
        }
        let owner = declared.map(|id| match &seen.front {
            Some(front) if front.path.as_ref() == Some(&id) => front.clone(),
            _ => describe_bundle(id),
        });
        Origin {
            page_address,
            ..Origin::settle(owner, seen.front)
        }
    })
}

fn own_pid() -> i32 {
    std::process::id().cast_signed()
}

fn describe(app: &NSRunningApplication) -> Origin {
    Origin {
        program: app.localizedName().map(|name| name.to_string()),
        path: app.bundleIdentifier().map(|id| id.to_string()),
        window_title: title_of(app.processIdentifier()),
        ..Origin::default()
    }
}

fn describe_bundle(id: String) -> Origin {
    let running =
        NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(&id));
    let known = running.firstObject().map(|app| describe(&app));
    Origin {
        path: Some(id),
        ..known.unwrap_or_default()
    }
}

/// Title of the app's window nearest the front.
///
/// This asks the window server and never the app, which the Accessibility
/// calls would do. The server only gives titles to programs that are allowed to
/// record the screen, and without that permission we do not even ask.
fn title_of(pid: i32) -> Option<String> {
    if !CGPreflightScreenCaptureAccess() {
        return None;
    }
    windows()
        .into_iter()
        .filter(|window| window.pid == Some(pid) && window.layer == Some(0))
        .find_map(|window| clean_title(&window.title?))
}

struct Window {
    pid: Option<i32>,
    /// Zero for ordinary windows, others for menus, the Dock and the like.
    layer: Option<i32>,
    title: Option<String>,
}

/// Windows on screen, front to back.
fn windows() -> Vec<Window> {
    let options =
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(list) = CGWindowListCopyWindowInfo(options, kCGNullWindowID) else {
        return Vec::new();
    };
    // SAFETY: documented to be an array of dictionaries with string keys.
    let list: CFRetained<CFArray<CFDictionary<CFString, CFType>>> =
        unsafe { CFRetained::cast_unchecked(list) };
    list.iter()
        .map(|window| {
            let number = |key: &CFString| window.get(key)?.downcast_ref::<CFNumber>()?.as_i32();
            // SAFETY: constants of the framework.
            let (pid, layer, name) = unsafe { (kCGWindowOwnerPID, kCGWindowLayer, kCGWindowName) };
            Window {
                pid: number(pid),
                layer: number(layer),
                title: window
                    .get(name)
                    .and_then(|title| Some(title.downcast_ref::<CFString>()?.to_string())),
            }
        })
        .collect()
}

fn item_with<'a>(
    items: &'a [Retained<NSPasteboardItem>],
    ty: &str,
) -> Option<&'a NSPasteboardItem> {
    items
        .iter()
        .find(|item| item.types().iter().any(|t| t.to_string() == ty))
        .map(|item| &**item)
}

fn text_of(items: &[Retained<NSPasteboardItem>], ty: &str) -> Option<String> {
    let text = item_with(items, ty)?.stringForType(&NSString::from_str(ty))?;
    Some(text.to_string())
}

fn page_address(items: &[Retained<NSPasteboardItem>]) -> Option<String> {
    let told = text_of(items, CHROMIUM_ADDRESS).and_then(|address| clean_address(&address));
    told.or_else(|| {
        let archive =
            item_with(items, WEB_ARCHIVE)?.dataForType(&NSString::from_str(WEB_ARCHIVE))?;
        archive_address(&archive)
    })
}

fn archive_address(archive: &NSData) -> Option<String> {
    if archive.length() > MAX_ARCHIVE_BYTES {
        return None;
    }
    // SAFETY: the format is not asked for, so its pointer may be null.
    let archive = unsafe {
        NSPropertyListSerialization::propertyListWithData_options_format_error(
            archive,
            NSPropertyListReadOptions::Immutable,
            std::ptr::null_mut(),
        )
    }
    .ok()?;
    let archive = archive.downcast::<NSDictionary>().ok()?;
    let page = archive.objectForKey(&NSString::from_str("WebMainResource"))?;
    let page = page.downcast::<NSDictionary>().ok()?;
    let address = page.objectForKey(&NSString::from_str("WebResourceURL"))?;
    clean_address(&address.downcast::<NSString>().ok()?.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::NSPasteboardWriting;
    use objc2_foundation::NSArray;
    use std::io::Write;

    const FINDER: &str = "com.apple.finder";

    fn archive(address: &str) -> Vec<u8> {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <plist version=\"1.0\"><dict><key>WebMainResource</key><dict>\
             <key>WebResourceData</key><data>aGk=</data>\
             <key>WebResourceURL</key><string>{address}</string>\
             </dict></dict></plist>"
        )
        .into_bytes()
    }

    fn copy(types: &[(&str, &[u8])]) {
        let item = NSPasteboardItem::new();
        for (ty, data) in types {
            item.setData_forType(&NSData::with_bytes(data), &NSString::from_str(ty));
        }
        let clipboard = NSPasteboard::generalPasteboard();
        clipboard.clearContents();
        let writers = [ProtocolObject::<dyn NSPasteboardWriting>::from_retained(
            item,
        )];
        assert!(clipboard.writeObjects(&NSArray::from_retained_slice(&writers)));
    }

    fn editor() -> Origin {
        Origin {
            program: Some("Editor".to_string()),
            path: Some("com.example.editor".to_string()),
            window_title: Some("Letter".to_string()),
            ..Origin::default()
        }
    }

    /// As if the editor was in front when the clipboard changed.
    fn seen_editor() -> Seen {
        Seen {
            front: Some(editor()),
            ..look()
        }
    }

    #[test]
    fn without_a_declared_owner_the_app_in_front_is_a_guess() {
        copy(&[("public.utf8-plain-text", b"hi")]);
        let guess = Origin {
            guessed: true,
            ..editor()
        };
        assert_eq!(origin(seen_editor()), guess);
    }

    #[test]
    fn a_declared_owner_in_front_is_certain() {
        copy(&[
            ("public.utf8-plain-text", b"hi"),
            (SOURCE_TYPE, b"com.example.editor"),
        ]);
        assert_eq!(origin(seen_editor()), editor());
    }

    #[test]
    fn a_declared_owner_that_is_not_running_keeps_its_identifier() {
        copy(&[
            ("public.utf8-plain-text", b"hi"),
            (SOURCE_TYPE, b"com.example.dictation"),
        ]);
        let origin = origin(seen_editor());
        assert_eq!(origin.program, None);
        assert_eq!(origin.path.as_deref(), Some("com.example.dictation"));
        assert_eq!(origin.window_title.as_deref(), Some("Letter"));
        assert!(origin.guessed);
    }

    #[test]
    fn a_declared_owner_behind_the_window_in_front_is_named() {
        copy(&[
            ("public.utf8-plain-text", b"hi"),
            (SOURCE_TYPE, FINDER.as_bytes()),
        ]);
        let origin = origin(seen_editor());
        assert_eq!(origin.program.as_deref(), Some("Finder"));
        assert_eq!(origin.path.as_deref(), Some(FINDER));
    }

    #[test]
    fn the_address_comes_from_chrome_or_from_a_web_archive() {
        let page = Some("https://example.com/page");
        copy(&[(CHROMIUM_ADDRESS, b"https://ann:secret@example.com/page")]);
        assert_eq!(origin(look()).page_address.as_deref(), page);
        copy(&[(WEB_ARCHIVE, &archive("https://ann:secret@example.com/page"))]);
        assert_eq!(origin(look()).page_address.as_deref(), page);
        copy(&[("public.url", b"https://example.com/link")]);
        assert_eq!(origin(look()).page_address, None);
    }

    #[test]
    fn a_later_copy_does_not_lend_its_address() {
        copy(&[("public.utf8-plain-text", b"hi")]);
        let seen = look();
        copy(&[(CHROMIUM_ADDRESS, b"https://example.com/other")]);
        assert_eq!(origin(seen).page_address, None);
    }

    #[test]
    fn a_broken_web_archive_has_no_address() {
        for bytes in [
            &b""[..],
            b"bplist00\xff\xff",
            b"<plist version=\"1.0\"><array/></plist>",
            b"<plist version=\"1.0\"><dict><key>WebMainResource</key><string>x</string></dict></plist>",
        ] {
            assert_eq!(archive_address(&NSData::with_bytes(bytes)), None);
        }
    }

    #[test]
    fn titles_follow_the_screen_recording_permission() {
        let allowed = CGPreflightScreenCaptureAccess();
        let windows = windows();
        let titled = windows.iter().filter(|w| w.title.is_some()).count();
        // Past the test harness's capture, since what this checks depends on the machine.
        let _ = writeln!(
            std::io::stderr(),
            "screen recording allowed: {allowed}, windows: {}, with a title: {titled}",
            windows.len()
        );
        assert!(windows.iter().all(|w| w.pid.is_some() && w.layer.is_some()));
        if !allowed {
            assert!(windows.iter().all(|w| title_of(w.pid.unwrap()).is_none()));
        }
    }
}
