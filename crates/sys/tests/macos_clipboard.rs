#![cfg(target_os = "macos")]

// The pasteboard is shared by the whole login session, so run these with
// --test-threads=1 and do not copy anything while they run.

use hoardling_core::{Capture, Format};
use hoardling_sys::macos::clipboard::{self, Listener};
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardItem, NSPasteboardWriting,
};
use objc2_foundation::{NSArray, NSData, NSDate, NSDictionary, NSRunLoop, NSString};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

static SERIAL: Mutex<()> = Mutex::new(());

const PNG_2X2: [u8; 73] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x06, 0x00, 0x00, 0x00, 0x72, 0xb6, 0x0d,
    0x24, 0x00, 0x00, 0x00, 0x10, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x1f, 0x0a, 0x21, 0x14, 0x00, 0x45, 0xcc, 0x07, 0xf9, 0x66, 0xcb, 0xff, 0x39, 0x00, 0x00, 0x00,
    0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

fn lock() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// Puts items on the pasteboard the way another program would: no marker of ours.
fn copy_elsewhere(items: &[&[(&str, &[u8])]]) {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let writers: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = items
        .iter()
        .map(|types| {
            let item = NSPasteboardItem::new();
            for (ty, data) in *types {
                item.setData_forType(&NSData::with_bytes(data), &NSString::from_str(ty));
            }
            ProtocolObject::from_retained(item)
        })
        .collect();
    assert!(pb.writeObjects(&NSArray::from_retained_slice(&writers)));
}

fn first_item_types() -> Vec<String> {
    let pb = NSPasteboard::generalPasteboard();
    let items = pb.pasteboardItems().expect("items");
    let first = items.firstObject().expect("first item");
    first.types().iter().map(|t| t.to_string()).collect()
}

fn read_capture() -> Capture {
    clipboard::read().expect("read").expect("a capture")
}

fn data<'a>(capture: &'a Capture, name: &str) -> Option<&'a [u8]> {
    capture
        .formats
        .iter()
        .find(|f| f.name == name)
        .map(|f| f.data.as_slice())
}

fn spin(seconds: f64) {
    let until = NSDate::dateWithTimeIntervalSinceNow(seconds);
    NSRunLoop::currentRunLoop().runUntilDate(&until);
}

fn png_to(file_type: NSBitmapImageFileType) -> Vec<u8> {
    let png = NSData::with_bytes(&PNG_2X2);
    let rep = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &png).expect("decode png");
    let props = NSDictionary::<NSString, AnyObject>::new();
    // SAFETY: an empty property dictionary is valid for every file type.
    let out = unsafe { rep.representationUsingType_properties(file_type, &props) };
    out.expect("encode").to_vec()
}

#[test]
fn text_round_trip() {
    let _guard = lock();
    let text = "caf\u{e9} \u{1f600} \u{65e5}\u{672c}\n\ttabs and lines";
    copy_elsewhere(&[&[("public.utf8-plain-text", text.as_bytes())]]);
    let capture = read_capture();
    assert_eq!(capture.text(), Some(text));
    assert_eq!(capture.formats.len(), 1);
}

#[test]
fn html_and_rtf_keep_their_names() {
    let _guard = lock();
    copy_elsewhere(&[&[
        ("public.utf8-plain-text", b"hi"),
        ("public.html", b"<b>hi</b>"),
        ("public.rtf", b"{\\rtf1 hi}"),
    ]]);
    let capture = read_capture();
    assert_eq!(data(&capture, "text/html"), Some(&b"<b>hi</b>"[..]));
    assert_eq!(data(&capture, "text/rtf"), Some(&b"{\\rtf1 hi}"[..]));
}

#[test]
fn image_round_trip() {
    let _guard = lock();
    copy_elsewhere(&[&[("public.png", &PNG_2X2)]]);
    let capture = read_capture();
    assert_eq!(data(&capture, "image/png"), Some(&PNG_2X2[..]));
}

#[test]
fn tiff_is_stored_as_png() {
    let _guard = lock();
    let tiff = png_to(NSBitmapImageFileType::TIFF);
    copy_elsewhere(&[&[("public.tiff", &tiff)]]);
    let capture = read_capture();
    let png = data(&capture, "image/png").expect("a png");
    assert_eq!(&png[..8], &PNG_2X2[..8]);
    assert!(data(&capture, "mac:public.tiff").is_none());
}

#[test]
fn files_round_trip() {
    let _guard = lock();
    copy_elsewhere(&[
        &[("public.file-url", b"file:///tmp/one.txt")],
        &[("public.file-url", b"file:///tmp/two%20words.txt")],
    ]);
    let capture = read_capture();
    let list = String::from_utf8(data(&capture, "text/uri-list").expect("uri list").to_vec())
        .expect("utf8");
    let urls: Vec<&str> = list.lines().collect();
    assert_eq!(urls, ["file:///tmp/one.txt", "file:///tmp/two%20words.txt"]);
}

#[test]
fn files_are_written_one_item_each() {
    let _guard = lock();
    let list = b"file:///tmp/one.txt\r\nfile:///tmp/two.txt\r\n";
    clipboard::write(&[Format {
        name: "text/uri-list".to_string(),
        data: list.to_vec(),
    }])
    .expect("write");
    let pb = NSPasteboard::generalPasteboard();
    assert_eq!(pb.pasteboardItems().expect("items").len(), 2);
}

#[test]
fn private_marker_is_skipped() {
    let _guard = lock();
    for marker in [
        "org.nspasteboard.ConcealedType",
        "org.nspasteboard.TransientType",
        "org.nspasteboard.AutoGeneratedType",
    ] {
        copy_elsewhere(&[&[("public.utf8-plain-text", b"secret"), (marker, b"")]]);
        assert_eq!(clipboard::read().expect("read"), None, "{marker}");
    }
}

#[test]
fn own_write_is_ignored() {
    let _guard = lock();
    clipboard::write(&[Format {
        name: "text/plain".to_string(),
        data: b"from us".to_vec(),
    }])
    .expect("write");
    assert_eq!(clipboard::read().expect("read"), None);
    assert!(first_item_types().contains(&"app.hoardling.own".to_string()));
}

#[test]
fn written_formats_use_pasteboard_types() {
    let _guard = lock();
    let formats = [
        ("text/plain", &b"plain"[..]),
        ("text/html", b"<i>x</i>"),
        ("mac:com.example.custom", b"custom"),
        ("win:Something", b"not ours to write"),
    ]
    .map(|(name, data)| Format {
        name: name.to_string(),
        data: data.to_vec(),
    });
    clipboard::write(&formats).expect("write");
    let types = first_item_types();
    for want in [
        "public.utf8-plain-text",
        "public.html",
        "com.example.custom",
    ] {
        assert!(types.iter().any(|t| t == want), "{want} in {types:?}");
    }
    assert!(!types.iter().any(|t| t.contains("Something")));
}

#[test]
fn types_made_up_by_the_system_are_left_out() {
    let _guard = lock();
    copy_elsewhere(&[&[
        ("public.utf8-plain-text", b"hello"),
        ("NSStringPboardType", b"hello"),
        ("public.utf16-external-plain-text", b"h\0e\0"),
        ("com.example.mine", b"kept"),
    ]]);
    let capture = read_capture();
    let mut names: Vec<&str> = capture.formats.iter().map(|f| f.name.as_str()).collect();
    names.sort();
    assert_eq!(names, ["mac:com.example.mine", "text/plain"]);
}

#[test]
fn declared_source_app_is_used() {
    let _guard = lock();
    copy_elsewhere(&[&[
        ("public.utf8-plain-text", b"hello"),
        ("org.nspasteboard.source", b"com.example.editor"),
    ]]);
    let capture = read_capture();
    assert_eq!(capture.source_app.as_deref(), Some("com.example.editor"));
    assert!(capture.formats.iter().all(|f| !f.name.contains("source")));
}

#[test]
fn oversized_format_is_skipped() {
    let _guard = lock();
    let big = vec![7u8; (64 << 20) + 1];
    copy_elsewhere(&[&[
        ("public.utf8-plain-text", b"small"),
        ("com.example.big", &big),
    ]]);
    let capture = read_capture();
    assert_eq!(capture.text(), Some("small"));
    assert!(data(&capture, "mac:com.example.big").is_none());
}

#[test]
fn listener_reports_foreign_changes_only() {
    let _guard = lock();
    let hits = Rc::new(Cell::new(0));
    let counter = hits.clone();
    let listener =
        Listener::new(Box::new(move || counter.set(counter.get() + 1))).expect("listener");

    copy_elsewhere(&[&[("public.utf8-plain-text", b"one")]]);
    let deadline = Instant::now() + Duration::from_secs(3);
    while hits.get() == 0 && Instant::now() < deadline {
        spin(0.05);
    }
    assert_eq!(hits.get(), 1);

    clipboard::write(&[Format {
        name: "text/plain".to_string(),
        data: b"ours".to_vec(),
    }])
    .expect("write");
    spin(1.0);
    assert_eq!(hits.get(), 1, "own write was reported");

    drop(listener);
    copy_elsewhere(&[&[("public.utf8-plain-text", b"two")]]);
    spin(1.0);
    assert_eq!(hits.get(), 1, "stopped listener still fired");
}

#[test]
fn marker_on_a_later_item_skips_the_whole_clip() {
    let _guard = lock();
    copy_elsewhere(&[
        &[("public.file-url", b"file:///tmp/one.txt")],
        &[
            ("public.file-url", b"file:///tmp/two.txt"),
            ("org.nspasteboard.ConcealedType", b""),
        ],
    ]);
    assert_eq!(clipboard::read().expect("read"), None);
}

#[test]
fn several_text_items_become_one_text() {
    let _guard = lock();
    copy_elsewhere(&[
        &[("public.utf8-plain-text", b"alpha")],
        &[("public.utf8-plain-text", b"beta")],
    ]);
    assert_eq!(read_capture().text(), Some("alpha\nbeta"));
}

#[test]
fn several_images_survive_a_write_back() {
    let _guard = lock();
    let mut second = PNG_2X2.to_vec();
    second.extend_from_slice(b"second");
    copy_elsewhere(&[&[("public.png", &PNG_2X2)], &[("public.png", &second)]]);
    let capture = read_capture();
    assert_eq!(data(&capture, "image/png"), Some(&PNG_2X2[..]));
    assert_eq!(data(&capture, "mac:public.png#2"), Some(&second[..]));

    clipboard::write(&capture.formats).expect("write");
    let pb = NSPasteboard::generalPasteboard();
    let items = pb.pasteboardItems().expect("items");
    assert_eq!(items.len(), 2);
    let png = NSString::from_str("public.png");
    let stored = items.iter().nth(1).and_then(|i| i.dataForType(&png));
    assert_eq!(stored.map(|d| d.to_vec()), Some(second));
}

#[test]
fn a_copy_right_after_our_write_is_reported() {
    let _guard = lock();
    let hits = Rc::new(Cell::new(0));
    let counter = hits.clone();
    let _listener =
        Listener::new(Box::new(move || counter.set(counter.get() + 1))).expect("listener");
    clipboard::write(&[Format {
        name: "text/plain".to_string(),
        data: b"ours".to_vec(),
    }])
    .expect("write");
    copy_elsewhere(&[&[("public.utf8-plain-text", b"theirs")]]);
    let deadline = Instant::now() + Duration::from_secs(3);
    while hits.get() == 0 && Instant::now() < deadline {
        spin(0.05);
    }
    assert_eq!(hits.get(), 1);
}
