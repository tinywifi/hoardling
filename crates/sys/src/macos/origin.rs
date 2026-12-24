use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSRunningApplication, NSWorkspace};
use objc2_application_services::{AXError, AXIsProcessTrusted, AXUIElement};
use objc2_core_foundation::{CFRetained, CFString, CFType};
use objc2_foundation::{
    NSData, NSDictionary, NSPropertyListReadOptions, NSPropertyListSerialization, NSString,
};
use std::ptr::{NonNull, null, null_mut};
use std::time::{Duration, Instant};

use crate::origin::{Origin, clean_address, clean_title};

const SOURCE_TYPE: &str = "org.nspasteboard.source";
/// On what was copied on the user's iPhone, iPad or another Mac.
const REMOTE_TYPE: &str = "com.apple.is-remote-clipboard";
/// Chrome and the browsers built on it.
const CHROMIUM_ADDRESS: &str = "org.chromium.source-url";
/// Safari. The archive holds the copied part and the address of its page.
const WEB_ARCHIVE: &str = "com.apple.webarchive";
const MAX_ARCHIVE_BYTES: usize = 64 << 20;
/// How long a hung app can hold us up.
const TITLE_WAIT: Duration = Duration::from_millis(100);

/// What `look` found, to hand to `origin` on the worker thread.
#[derive(Debug, Clone)]
pub struct Seen {
    front: Option<App>,
    count: isize,
}

#[derive(Debug, Clone)]
struct App {
    pid: i32,
    /// Program and path only.
    origin: Origin,
}

/// Call this on the main thread as soon as the clipboard changes, before focus
/// moves on. It never waits for another app.
pub fn look() -> Seen {
    autoreleasepool(|_| Seen {
        count: NSPasteboard::generalPasteboard().changeCount(),
        front: NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .map(|app| describe(&app))
            .filter(|app| app.pid != own_pid()),
    })
}

/// Adds the window title, the page address, and the owner when the program
/// that copied left its name. macOS does not tell who owns the clipboard, so
/// without that name the result is a guess.
///
/// Call it on the worker thread once `clipboard::read` has returned a clip:
/// that turns away private clips, and any question about reading the clipboard
/// has been answered by then. It waits up to 100 ms for the app to give its
/// title, and only asks for one if we already have the Accessibility
/// permission. Title and address are left out if something else has been
/// copied since `look`.
pub fn origin(seen: Seen) -> Origin {
    autoreleasepool(|_| {
        let clipboard = NSPasteboard::generalPasteboard();
        let origin = ask(&clipboard, seen.front.clone());
        if clipboard.changeCount() == seen.count {
            origin
        } else {
            Origin::settle(None, seen.front.map(|app| app.origin))
        }
    })
}

fn ask(clipboard: &NSPasteboard, front: Option<App>) -> Origin {
    let items: Vec<_> = clipboard
        .pasteboardItems()
        .map(|items| items.iter().collect())
        .unwrap_or_default();
    let front = front.filter(|_| item_with(&items, REMOTE_TYPE).is_none());
    let until = Instant::now() + TITLE_WAIT;
    let titled = |app: App| Origin {
        window_title: title_of(app.pid, until),
        ..app.origin
    };
    let owner = text_of(&items, SOURCE_TYPE)
        .filter(|id| !id.is_empty())
        .map(|id| {
            let in_front = front
                .clone()
                .filter(|app| app.origin.path.as_ref() == Some(&id));
            match in_front.or_else(|| running(&id)) {
                Some(app) => titled(app),
                None => Origin {
                    path: Some(id),
                    ..Origin::default()
                },
            }
        });
    let front = match &owner {
        Some(owner) if owner.window_title.is_some() => None,
        _ => front.map(titled),
    };
    Origin {
        page_address: page_address(&items),
        ..Origin::settle(owner, front)
    }
}

fn own_pid() -> i32 {
    std::process::id().cast_signed()
}

fn describe(app: &NSRunningApplication) -> App {
    App {
        pid: app.processIdentifier(),
        origin: Origin {
            program: app.localizedName().map(|name| name.to_string()),
            path: app.bundleIdentifier().map(|id| id.to_string()),
            ..Origin::default()
        },
    }
}

fn running(id: &str) -> Option<App> {
    let apps =
        NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(id));
    apps.firstObject().map(|app| describe(&app))
}

/// Title of the app's window that has the keyboard. The app itself has to
/// answer, so this gives up at `until`.
fn title_of(pid: i32, until: Instant) -> Option<String> {
    // SAFETY: a plain query, which never makes the system ask the user.
    if !unsafe { AXIsProcessTrusted() } {
        return None;
    }
    // SAFETY: any process id is allowed.
    let app = unsafe { AXUIElement::new_application(pid) };
    let window = attribute(&app, "AXFocusedWindow", until)?
        .downcast::<AXUIElement>()
        .ok()?;
    let title = attribute(&window, "AXTitle", until)?;
    clean_title(&title.downcast_ref::<CFString>()?.to_string())
}

fn attribute(
    element: &AXUIElement,
    name: &'static str,
    until: Instant,
) -> Option<CFRetained<CFType>> {
    // A limit of zero would bring back the system's own, which is seconds long.
    let left = until.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return None;
    }
    let mut value: *const CFType = null();
    // SAFETY: `value` outlives the call, and a value that was copied for us is
    // ours to release.
    unsafe {
        if element.set_messaging_timeout(left.as_secs_f32()) != AXError::Success {
            return None;
        }
        let name = CFString::from_static_str(name);
        let got = element.copy_attribute_value(&name, NonNull::from(&mut value));
        if got != AXError::Success {
            return None;
        }
        NonNull::new(value.cast_mut()).map(|value| CFRetained::from_raw(value))
    }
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
            null_mut(),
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
    use std::process::Command;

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
            ..Origin::default()
        }
    }

    /// As if the editor was in front when the clipboard changed.
    fn seen_editor() -> Seen {
        Seen {
            front: Some(App {
                // Process 1 always runs and never has a window.
                pid: 1,
                origin: editor(),
            }),
            ..look()
        }
    }

    fn guess() -> Origin {
        Origin {
            guessed: true,
            ..editor()
        }
    }

    #[test]
    fn without_a_declared_owner_the_app_in_front_is_a_guess() {
        copy(&[("public.utf8-plain-text", b"hi")]);
        assert!(origin(seen_editor()) == guess());
    }

    #[test]
    fn a_declared_owner_in_front_is_certain() {
        copy(&[
            ("public.utf8-plain-text", b"hi"),
            (SOURCE_TYPE, b"com.example.editor"),
        ]);
        assert!(origin(seen_editor()) == editor());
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
    fn a_copy_from_another_device_is_not_given_to_the_app_in_front() {
        copy(&[("public.utf8-plain-text", b"hi"), (REMOTE_TYPE, b"1")]);
        assert!(origin(seen_editor()) == Origin::default());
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
    fn a_later_copy_lends_nothing() {
        copy(&[("public.utf8-plain-text", b"hi")]);
        let seen = seen_editor();
        copy(&[
            (CHROMIUM_ADDRESS, b"https://example.com/other"),
            (SOURCE_TYPE, FINDER.as_bytes()),
        ]);
        assert!(origin(seen) == guess());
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
    fn the_title_is_that_of_the_right_app_and_a_hung_app_costs_a_moment() {
        // Past the test harness's capture, since what this can check depends on
        // whether the machine gives it the permission.
        let report = |line: String| {
            let _ = writeln!(std::io::stderr(), "window titles: {line}");
        };
        let ask = |pid| title_of(pid, Instant::now() + TITLE_WAIT);
        if !unsafe { AXIsProcessTrusted() } {
            report("no permission".to_string());
            assert_eq!(running(FINDER).and_then(|finder| ask(finder.pid)), None);
            return;
        }

        let newest = || {
            let found = Command::new("pgrep").args(["-nx", "TextEdit"]).output();
            let found = String::from_utf8(found.unwrap().stdout).unwrap();
            found.trim().parse::<i32>().ok()
        };
        let before = newest();
        let file = std::env::temp_dir().join("hoardling-origin.txt");
        std::fs::write(&file, "hi").unwrap();
        let opened = Command::new("open")
            .args(["-nF", "-a", "TextEdit"])
            .arg(&file)
            .status();
        assert!(opened.unwrap().success());

        let deadline = Instant::now() + Duration::from_secs(30);
        let mut found = None;
        while found.is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
            found = newest()
                .filter(|pid| Some(*pid) != before)
                .and_then(|pid| Some((pid, ask(pid)?)));
        }
        let Some((pid, title)) = found else {
            panic!("TextEdit showed no title, process {:?}", newest());
        };
        unsafe { libc::kill(pid, libc::SIGSTOP) };
        let start = Instant::now();
        let hung = ask(pid);
        let took = start.elapsed();
        unsafe { libc::kill(pid, libc::SIGKILL) };
        let _ = std::fs::remove_file(&file);
        report(format!("{title:?}, and {took:?} for a stopped app"));
        assert!(title.starts_with("hoardling-origin"), "{title}");
        assert_eq!(hung, None);
        assert!(took < Duration::from_millis(300), "took {took:?}");
    }
}
