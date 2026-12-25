#![cfg(windows)]

use std::cell::Cell;
use std::rc::Rc;
use std::sync::mpsc;
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use hoardling_core::{Capture, Format};
use hoardling_sys::windows::clipboard::{self, Listener};
use hoardling_sys::{Error, Event};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, HWND_MESSAGE, MSG, PM_REMOVE, PeekMessageW,
};
use windows::core::{PCWSTR, w};

const CF_UNICODETEXT: u32 = 13;
const CF_DIBV5: u32 = 17;

// The clipboard belongs to the whole desktop session, so tests take turns.
fn serial() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn format_id(name: &str) -> u32 {
    let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    unsafe { RegisterClipboardFormatW(PCWSTR(name.as_ptr())) }
}

fn utf16z(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn text_format(text: &str) -> Format {
    Format {
        name: "text/plain".into(),
        data: text.as_bytes().to_vec(),
    }
}

fn open_clipboard(owner: Option<HWND>) {
    for _ in 0..100 {
        if unsafe { OpenClipboard(owner) }.is_ok() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("the test could not open the clipboard");
}

fn owner_window() -> HWND {
    unsafe {
        CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            PCWSTR::null(),
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
        .unwrap()
    }
}

// Replaces the clipboard contents without going through the code under test.
fn raw_set(items: &[(u32, Vec<u8>)]) {
    unsafe {
        let owner = owner_window();
        open_clipboard(Some(owner));
        EmptyClipboard().unwrap();
        for (id, data) in items {
            let global = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1)).unwrap();
            let ptr = GlobalLock(global);
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len());
            let _ = GlobalUnlock(global);
            if SetClipboardData(*id, Some(HANDLE(global.0))).is_err() {
                let _ = GlobalFree(Some(global));
                panic!("SetClipboardData failed for format {id}");
            }
        }
        CloseClipboard().unwrap();
        DestroyWindow(owner).unwrap();
    }
}

// Reads back the memory formats that tests care about.
fn raw_formats() -> Vec<(u32, Vec<u8>)> {
    open_clipboard(None);
    let mut out = Vec::new();
    let mut id = 0;
    unsafe {
        loop {
            id = EnumClipboardFormats(id);
            if id == 0 {
                break;
            }
            let memory = matches!(id, CF_UNICODETEXT | 15 | 8 | CF_DIBV5) || id >= 0xC000;
            if !memory {
                continue;
            }
            let Ok(handle) = GetClipboardData(id) else {
                continue;
            };
            let global = HGLOBAL(handle.0);
            let ptr = GlobalLock(global);
            if !ptr.is_null() {
                let bytes = std::slice::from_raw_parts(ptr as *const u8, GlobalSize(global));
                out.push((id, bytes.to_vec()));
                let _ = GlobalUnlock(global);
            }
        }
        CloseClipboard().unwrap();
    }
    out
}

// Re-publishes what we wrote without the marker that makes read() ignore it.
fn strip_own_marker(keep: impl Fn(u32) -> bool) {
    let own = format_id("Hoardling Own");
    let kept: Vec<_> = raw_formats()
        .into_iter()
        .filter(|(id, _)| *id != own && keep(*id))
        .collect();
    raw_set(&kept);
}

fn read_capture() -> Capture {
    clipboard::read()
        .expect("read failed")
        .expect("the clipboard should have a capture")
}

fn data<'a>(capture: &'a Capture, name: &str) -> Option<&'a [u8]> {
    capture
        .formats
        .iter()
        .find(|f| f.name == name)
        .map(|f| f.data.as_slice())
}

fn rgba_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(rgba).unwrap();
    writer.finish().unwrap();
    out
}

fn decode_rgba(png_bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png_bytes))
        .read_info()
        .unwrap();
    let mut buf = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buf).unwrap();
    assert_eq!(info.color_type, png::ColorType::Rgba);
    (info.width, info.height, buf[..info.buffer_size()].to_vec())
}

const PIXELS: [u8; 16] = [
    255, 0, 0, 255, 0, 255, 0, 128, //
    0, 0, 255, 255, 10, 20, 30, 0,
];

#[test]
fn text_round_trip() {
    let _turn = serial();
    let text = "caf\u{e9} \u{1F600} line\r\nsecond";
    clipboard::write(&[text_format(text)]).unwrap();
    let raw = raw_formats();
    let stored = raw.iter().find(|(id, _)| *id == CF_UNICODETEXT).unwrap();
    assert!(stored.1.starts_with(&utf16z(text)));

    strip_own_marker(|_| true);
    assert_eq!(data(&read_capture(), "text/plain"), Some(text.as_bytes()));

    let units: [u16; 4] = [0x61, 0xD800, 0x62, 0];
    let lone: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
    raw_set(&[(CF_UNICODETEXT, lone)]);
    let capture = read_capture();
    assert_eq!(data(&capture, "text/plain"), Some("a\u{FFFD}b".as_bytes()));
    assert!(capture.at > 1_600_000_000_000);
}

#[test]
fn image_round_trip() {
    let _turn = serial();
    let png_bytes = rgba_png(2, 2, &PIXELS);
    let image = Format {
        name: "image/png".into(),
        data: png_bytes.clone(),
    };
    clipboard::write(&[image]).unwrap();
    assert!(
        raw_formats()
            .iter()
            .any(|(id, d)| *id == CF_DIBV5 && d.len() >= 124 + 16)
    );

    strip_own_marker(|_| true);
    assert_eq!(
        data(&read_capture(), "image/png"),
        Some(png_bytes.as_slice())
    );
}

#[test]
fn dibv5_alone_is_read_as_png_with_alpha() {
    let _turn = serial();
    let image = Format {
        name: "image/png".into(),
        data: rgba_png(2, 2, &PIXELS),
    };
    clipboard::write(&[image]).unwrap();
    strip_own_marker(|id| id == CF_DIBV5);

    let capture = read_capture();
    let (w, h, pixels) = decode_rgba(data(&capture, "image/png").unwrap());
    assert_eq!((w, h), (2, 2));
    assert_eq!(pixels, PIXELS);
}

#[test]
fn files_round_trip() {
    let _turn = serial();
    let list = "file:///C:/Users/a%20b/%C3%A9.txt\r\nfile://server/share/d.txt";
    let files = Format {
        name: "text/uri-list".into(),
        data: list.as_bytes().to_vec(),
    };
    clipboard::write(&[files]).unwrap();
    strip_own_marker(|_| true);
    assert_eq!(
        data(&read_capture(), "text/uri-list"),
        Some(list.as_bytes())
    );
}

#[test]
fn other_formats_round_trip() {
    let _turn = serial();
    let formats = [
        Format {
            name: "text/html".into(),
            data: b"<p>hi <b>there</b></p>".to_vec(),
        },
        Format {
            name: "text/rtf".into(),
            data: b"{\\rtf1 hi}".to_vec(),
        },
        Format {
            name: "win:Hoardling Test Format".into(),
            data: vec![1, 2, 3, 0, 4],
        },
    ];
    clipboard::write(&formats).unwrap();
    strip_own_marker(|_| true);
    let capture = read_capture();
    for format in &formats {
        assert_eq!(
            data(&capture, &format.name),
            Some(format.data.as_slice()),
            "{}",
            format.name
        );
    }
}

#[test]
fn private_marker_is_skipped() {
    let _turn = serial();
    let secret = (CF_UNICODETEXT, utf16z("secret"));
    raw_set(std::slice::from_ref(&secret));
    assert!(
        clipboard::read().unwrap().is_some(),
        "control read should see the text"
    );

    for marker in [
        "ExcludeClipboardContentFromMonitorProcessing",
        "Clipboard Viewer Ignore",
    ] {
        raw_set(&[secret.clone(), (format_id(marker), vec![1, 0, 0, 0])]);
        assert!(clipboard::read().unwrap().is_none(), "{marker}");
    }

    let history = format_id("CanIncludeInClipboardHistory");
    raw_set(&[secret.clone(), (history, 0u32.to_le_bytes().to_vec())]);
    assert!(clipboard::read().unwrap().is_none());
    raw_set(&[secret.clone(), (history, 1u32.to_le_bytes().to_vec())]);
    let capture = read_capture();
    assert_eq!(data(&capture, "text/plain"), Some(b"secret".as_slice()));
    assert!(
        capture
            .formats
            .iter()
            .all(|f| !f.name.starts_with("win:CanInclude"))
    );
}

#[test]
fn own_write_is_ignored() {
    let _turn = serial();
    clipboard::write(&[text_format("from hoardling")]).unwrap();
    assert!(clipboard::read().unwrap().is_none());
}

#[test]
fn empty_clipboard_reads_as_none() {
    let _turn = serial();
    raw_set(&[]);
    assert!(clipboard::read().unwrap().is_none());
}

#[test]
fn huge_format_is_skipped_but_the_rest_is_kept() {
    let _turn = serial();
    let big = format_id("Hoardling Test Huge");
    raw_set(&[
        (CF_UNICODETEXT, utf16z("small")),
        (big, vec![7; (64 << 20) + 1]),
    ]);
    let capture = read_capture();
    assert_eq!(data(&capture, "text/plain"), Some(b"small".as_slice()));
    assert!(data(&capture, "win:Hoardling Test Huge").is_none());
}

#[test]
fn busy_clipboard_gives_up() {
    let _turn = serial();
    raw_set(&[(CF_UNICODETEXT, utf16z("held"))]);

    let (held_tx, held_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let holder = thread::spawn(move || {
        let owner = owner_window();
        open_clipboard(Some(owner));
        held_tx.send(()).unwrap();
        let _ = release_rx.recv();
        unsafe {
            CloseClipboard().unwrap();
            DestroyWindow(owner).unwrap();
        }
    });
    held_rx.recv().unwrap();

    let started = Instant::now();
    let result = clipboard::read();
    let elapsed = started.elapsed();
    release_tx.send(()).unwrap();
    holder.join().unwrap();

    assert!(matches!(result, Err(Error::Busy)), "got {result:?}");
    assert!(elapsed < Duration::from_millis(500), "took {elapsed:?}");

    // Giving up must not leave the reader stuck.
    assert!(clipboard::read().unwrap().is_some());
}

#[test]
fn listener_reports_changes_until_dropped() {
    let _turn = serial();
    let count = Rc::new(Cell::new(0u32));
    let seen = Rc::clone(&count);
    let listener = Listener::new(Box::new(move || seen.set(seen.get() + 1))).unwrap();

    raw_set(&[(CF_UNICODETEXT, utf16z("one"))]);
    pump_until(|| count.get() > 0);
    assert!(count.get() > 0, "no change was reported");

    drop(listener);
    let before = count.get();
    raw_set(&[(CF_UNICODETEXT, utf16z("two"))]);
    pump_until(|| false);
    assert_eq!(count.get(), before);
}

#[test]
fn a_change_during_a_pause_is_not_reported_after_it() {
    let _turn = serial();
    let count = Rc::new(Cell::new(0u32));
    let seen = Rc::clone(&count);
    let platform = hoardling_sys::start(move |event| {
        if event == Event::ClipboardChanged {
            seen.set(seen.get() + 1);
        }
    })
    .unwrap();

    platform.set_paused(true).unwrap();
    raw_set(&[(CF_UNICODETEXT, utf16z("secret"))]);
    platform.set_paused(false).unwrap();
    pump_until(|| false);
    assert_eq!(count.get(), 0);

    raw_set(&[(CF_UNICODETEXT, utf16z("later"))]);
    pump_until(|| count.get() > 0);
    assert!(count.get() > 0, "no change was reported");
}

#[test]
fn copy_by_another_program_after_our_write_is_reported() {
    let _turn = serial();
    let count = Rc::new(Cell::new(0u32));
    let seen = Rc::clone(&count);
    let listener = Listener::new(Box::new(move || seen.set(seen.get() + 1))).unwrap();

    clipboard::write(&[text_format("ours")]).unwrap();
    raw_set(&[(CF_UNICODETEXT, utf16z("theirs"))]);
    pump_until(|| count.get() > 0);
    assert!(count.get() > 0, "no change was reported");
    drop(listener);

    assert_eq!(
        data(&read_capture(), "text/plain"),
        Some(b"theirs".as_slice())
    );
}

// The previous owner gets a message when we empty the clipboard. Here it owns
// the clipboard but does not pump messages for a while.
#[test]
fn write_gives_up_on_an_owner_that_does_not_answer() {
    let _turn = serial();
    let (ready_tx, ready_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let owner = thread::spawn(move || {
        let window = owner_window();
        open_clipboard(Some(window));
        unsafe {
            EmptyClipboard().unwrap();
            let _ = SetClipboardData(CF_UNICODETEXT, None);
            CloseClipboard().unwrap();
        }
        ready_tx.send(()).unwrap();
        let _ = release_rx.recv();
        pump_until(|| false);
        unsafe { DestroyWindow(window).unwrap() };
    });
    ready_rx.recv().unwrap();

    let started = Instant::now();
    let result = clipboard::write(&[text_format("late")]);
    let elapsed = started.elapsed();
    release_tx.send(()).unwrap();
    owner.join().unwrap();

    assert!(
        matches!(result, Ok(()) | Err(Error::Busy)),
        "got {result:?}"
    );
    assert!(elapsed < Duration::from_secs(5), "took {elapsed:?}");
    if result.is_err() {
        // The abandoned write must not put anything on the clipboard later.
        thread::sleep(Duration::from_millis(500));
        let own = format_id("Hoardling Own");
        assert!(raw_formats().iter().all(|(id, _)| *id != own));
    }
    // The slot is free again.
    clipboard::write(&[text_format("after")]).unwrap();
}

fn pump_until(done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut msg = MSG::default();
    while Instant::now() < deadline && !done() {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
}
