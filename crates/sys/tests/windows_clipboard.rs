#![cfg(windows)]

use std::cell::{Cell, RefCell};
use std::env;
use std::io::Write;
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, Once};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use hoardling_core::{Capture, Format, Seen, Wanted};
use hoardling_sys::windows::clipboard::{self, Listener};
use hoardling_sys::{Copied, Error, Fields};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::{
    CloseClipboard, CountClipboardFormats, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, HWND_MESSAGE, MSG, PM_REMOVE,
    PeekMessageW, RegisterClassW, WM_RENDERFORMAT, WNDCLASSW,
};
use windows::core::{PCWSTR, w};

const CF_TEXT: u32 = 1;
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
    window_of(w!("STATIC"))
}

fn window_of(class: PCWSTR) -> HWND {
    unsafe {
        CreateWindowExW(
            Default::default(),
            class,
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
            set_data(*id, data);
        }
        CloseClipboard().unwrap();
        DestroyWindow(owner).unwrap();
    }
}

fn set_data(id: u32, data: &[u8]) {
    unsafe {
        let global = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1)).unwrap();
        let ptr = GlobalLock(global);
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len());
        let _ = GlobalUnlock(global);
        if SetClipboardData(id, Some(HANDLE(global.0))).is_err() {
            let _ = GlobalFree(Some(global));
            panic!("SetClipboardData failed for format {id}");
        }
    }
}

type Items = Vec<(u32, Vec<u8>)>;

/// Another program that only promises its data and delivers it when it is asked.
struct Owner {
    asked: Arc<Mutex<Vec<u32>>>,
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

struct Promise {
    items: Items,
    takes: Duration,
    asked: Arc<Mutex<Vec<u32>>>,
}

thread_local! {
    static PROMISE: RefCell<Option<Promise>> = const { RefCell::new(None) };
}

impl Owner {
    /// Promised data that is empty is never delivered.
    fn promise(items: Items) -> Owner {
        Owner::slow(items, Duration::ZERO, Duration::ZERO)
    }

    /// Answers nobody for the time `busy`, and then `takes` that long to deliver.
    fn slow(items: Items, busy: Duration, takes: Duration) -> Owner {
        const CLASS: PCWSTR = w!("HoardlingTestOwner");
        static REGISTERED: Once = Once::new();
        REGISTERED.call_once(|| {
            let class = WNDCLASSW {
                lpfnWndProc: Some(owner_proc),
                lpszClassName: CLASS,
                ..Default::default()
            };
            assert_ne!(unsafe { RegisterClassW(&class) }, 0);
        });

        let asked = Arc::new(Mutex::new(Vec::new()));
        let promise = Promise {
            items,
            takes,
            asked: Arc::clone(&asked),
        };
        let (ready_tx, ready_rx) = mpsc::channel();
        let (stop, stopped) = mpsc::channel();
        let thread = thread::spawn(move || {
            let window = window_of(CLASS);
            open_clipboard(Some(window));
            unsafe {
                EmptyClipboard().unwrap();
                for (id, _) in &promise.items {
                    let _ = SetClipboardData(*id, None);
                }
                CloseClipboard().unwrap();
            }
            PROMISE.set(Some(promise));
            ready_tx.send(()).unwrap();
            thread::sleep(busy);
            let mut msg = MSG::default();
            while stopped.recv_timeout(Duration::from_millis(5)) == Err(RecvTimeoutError::Timeout) {
                while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                    unsafe { DispatchMessageW(&msg) };
                }
            }
            unsafe { DestroyWindow(window) }.unwrap();
        });
        ready_rx.recv().unwrap();
        Owner {
            asked,
            stop: Some(stop),
            thread: Some(thread),
        }
    }

    /// The formats that somebody has asked for.
    fn asked(&self) -> Vec<u32> {
        self.asked.lock().unwrap().clone()
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        drop(self.stop.take());
        let _ = self.thread.take().unwrap().join();
    }
}

unsafe extern "system" fn owner_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message != WM_RENDERFORMAT {
        return unsafe { DefWindowProcW(window, message, wparam, lparam) };
    }
    let wanted = wparam.0 as u32;
    PROMISE.with_borrow(|promise| {
        let promise = promise.as_ref().unwrap();
        promise.asked.lock().unwrap().push(wanted);
        thread::sleep(promise.takes);
        for (id, data) in &promise.items {
            if *id == wanted && !data.is_empty() {
                set_data(*id, data);
            }
        }
    });
    LRESULT(0)
}

/// The HTML format of a page.
fn page(fragment: &str) -> Vec<u8> {
    format!(
        "Version:0.9\r\nSourceURL:https://user:secret@example.com/page\r\n<html><body>\
         <!--StartFragment-->{fragment}<!--EndFragment--></body></html>\0"
    )
    .into_bytes()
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

fn read() -> Result<Option<Copied>, Error> {
    clipboard::read(&|_| Wanted::All, Fields::default())
}

fn read_capture() -> Capture {
    let copied = read().expect("read failed");
    copied.expect("the clipboard should have a capture").capture
}

/// Wants what a formats rule with these two lists chooses.
fn chosen(only: &[&str], without: &[&str]) -> Wanted {
    let list = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
    Wanted::Chosen {
        only: list(only),
        without: list(without),
        judge: false,
    }
}

fn names(capture: &Capture) -> Vec<&str> {
    let formats = capture.formats.iter();
    formats.map(|format| format.name.as_str()).collect()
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
    for text in [
        "caf\u{e9} \u{1F600} line\r\nsecond",
        "\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{5e2}\u{5d5}\u{5dc}\u{5dd}",
        "\u{41f}\u{440}\u{438}\u{432}\u{435}\u{442}, \u{457}\u{436}\u{430}\u{43a}",
        "5 \u{3bc}m and 5 \u{b5}m",
        "\u{feff}a\u{200b}b\u{200d}c\u{200e}d\u{2060}e\u{ad}f",
    ] {
        clipboard::write(&[text_format(text)]).unwrap();
        let raw = raw_formats();
        let stored = raw.iter().find(|(id, _)| *id == CF_UNICODETEXT).unwrap();
        assert!(stored.1.starts_with(&utf16z(text)));

        strip_own_marker(|_| true);
        let capture = read_capture();
        assert_eq!(capture.text(), Some(text));
        assert_eq!(data(&capture, "text/plain"), Some(text.as_bytes()));
    }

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
        read().unwrap().is_some(),
        "control read should see the text"
    );
    let read = || {
        let with = Fields {
            title: true,
            address: true,
        };
        clipboard::read(&|_| panic!("a private copy is nobody's business"), with)
    };

    for marker in [
        "ExcludeClipboardContentFromMonitorProcessing",
        "Clipboard Viewer Ignore",
    ] {
        raw_set(&[secret.clone(), (format_id(marker), vec![1, 0, 0, 0])]);
        assert!(read().unwrap().is_none(), "{marker}");
    }

    let history = format_id("CanIncludeInClipboardHistory");
    raw_set(&[secret.clone(), (history, 0u32.to_le_bytes().to_vec())]);
    assert!(read().unwrap().is_none());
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
fn unread_formats_are_never_requested() {
    let _turn = serial();
    let [html, rtf, png, other] =
        ["HTML Format", "Rich Text Format", "PNG", "Hoardling Test"].map(format_id);
    let promise = || {
        Owner::promise(vec![
            (CF_DIBV5, vec![0; 124]),
            (other, b"other".to_vec()),
            (rtf, b"{\\rtf1 hi}".to_vec()),
            (png, rgba_png(2, 2, &PIXELS)),
            (html, page("<b>hi</b>")),
            (CF_UNICODETEXT, utf16z("hi")),
        ])
    };
    let read = |wanted: Wanted, address| {
        let owner = promise();
        let with = Fields {
            title: false,
            address,
        };
        let copied = clipboard::read(&|_| wanted.clone(), with).unwrap();
        (owner.asked(), copied)
    };

    let rule = String::new();
    let (asked, copied) = read(Wanted::Nothing { rule }, true);
    assert_eq!(asked, []);
    assert!(copied.is_none());

    let (asked, copied) = read(chosen(&["text/plain"], &[]), false);
    assert_eq!(asked, [CF_UNICODETEXT]);
    let copied = copied.unwrap();
    assert_eq!(names(&copied.capture), ["text/plain"]);
    assert_eq!(copied.source.page_address, Seen::Missing);

    let (asked, copied) = read(chosen(&[], &["image/*", "text/rtf"]), false);
    assert_eq!(asked, [CF_UNICODETEXT, html, other]);
    let kept = ["text/plain", "text/html", "win:Hoardling Test"];
    assert_eq!(names(&copied.unwrap().capture), kept);

    // The address stands in the HTML, which is not kept for that.
    let (asked, copied) = read(chosen(&["text/plain"], &[]), true);
    assert_eq!(asked, [CF_UNICODETEXT, html]);
    let copied = copied.unwrap();
    assert_eq!(names(&copied.capture), ["text/plain"]);
    let address = "https://example.com/page".to_string();
    assert!(copied.source.page_address == Seen::Text(address));

    // Of the two pictures only the better one.
    let (asked, _) = read(Wanted::All, false);
    assert_eq!(asked, [CF_UNICODETEXT, html, rtf, png, other]);
}

#[test]
fn a_text_that_is_not_delivered_is_not_left_out_silently() {
    let _turn = serial();
    let html = format_id("HTML Format");
    let owner = Owner::promise(vec![
        (CF_UNICODETEXT, Vec::new()),
        (format_id("PNG"), rgba_png(2, 2, &PIXELS)),
    ]);
    assert!(matches!(read(), Err(Error::Os(_))));
    drop(owner);

    // The plain text is enough to judge a copy by, but the address is not known.
    let owner = Owner::promise(vec![(CF_UNICODETEXT, utf16z("hi")), (html, Vec::new())]);
    let with = Fields {
        title: false,
        address: true,
    };
    let copied = clipboard::read(&|_| Wanted::All, with).unwrap().unwrap();
    assert_eq!(names(&copied.capture), ["text/plain"]);
    assert_eq!(copied.source.page_address, Seen::Unreadable);
    drop(owner);
}

#[test]
fn slow_owner_does_not_block_the_next_copy() {
    let _turn = serial();
    let items = vec![(CF_UNICODETEXT, utf16z("slow"))];
    let busy = Duration::from_millis(1500);
    let owner = Owner::slow(items, busy, Duration::ZERO);
    let reader = thread::spawn(read_capture);
    let started = Instant::now();
    let mut longest = Duration::ZERO;
    while started.elapsed() < Duration::from_secs(1) {
        // As the next program that wants to copy does.
        let opening = Instant::now();
        open_clipboard(None);
        unsafe { CloseClipboard() }.unwrap();
        longest = longest.max(opening.elapsed());
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(owner.asked(), []);
    assert!(longest < Duration::from_millis(300), "took {longest:?}");
    // It is asked once it answers again.
    assert_eq!(reader.join().unwrap().text(), Some("slow"));
}

#[test]
fn owner_that_delivers_too_late_is_asked_again() {
    let _turn = serial();
    let items = vec![(CF_UNICODETEXT, utf16z("late"))];
    let _owner = Owner::slow(items, Duration::ZERO, Duration::from_millis(3300));
    assert_eq!(read_capture().text(), Some("late"));
}

#[test]
fn placeholder_copy_makes_room_for_the_real_one() {
    let _turn = serial();
    let placeholder = "Retrieving data. Wait a few seconds and try to cut or copy again.";
    raw_set(&[(CF_UNICODETEXT, utf16z(placeholder))]);
    let started = Instant::now();
    let reader = thread::spawn(read);
    thread::sleep(Duration::from_millis(1300));
    assert!(!reader.is_finished());
    raw_set(&[(CF_UNICODETEXT, utf16z("A1"))]);
    // The event for the new one brings the next read.
    assert_eq!(reader.join().unwrap().unwrap(), None);
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(read_capture().text(), Some("A1"));
}

#[test]
fn source_is_the_one_at_the_moment_of_the_copy() {
    let _turn = serial();
    let count = Rc::new(Cell::new(0u32));
    let seen = Rc::clone(&count);
    let listener = Listener::new(Box::new(move || seen.set(seen.get() + 1))).unwrap();
    let owner = Owner::promise(vec![(CF_UNICODETEXT, utf16z("hi"))]);
    pump_until(|| count.get() > 0);
    assert_eq!(read_capture().text(), Some("hi"));
    // Its window is gone when the copy is read.
    drop(owner);

    let own = env::current_exe().unwrap();
    let own = own.file_name().unwrap().to_string_lossy().into_owned();
    let copied = read().unwrap().unwrap();
    assert_eq!(copied.source.program.as_deref(), Some(&*own));
    assert_eq!(copied.capture.source_app, copied.source.program);
    assert!(!copied.source.guessed);

    drop(listener);
    assert_ne!(read().unwrap().unwrap().source.program, Some(own));
}

#[test]
fn broken_bitmap_and_html_header_are_skipped() {
    let _turn = serial();
    let mut lying = vec![0; 124];
    for (at, value) in [(0, 124u32), (4, 1000), (8, 1000), (12, 1 | 32 << 16)] {
        lying[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    let header = b"Version:0.9\r\nStartFragment:0000009999\r\nEndFragment:0000000001\r\n";
    raw_set(&[
        (CF_DIBV5, lying.clone()),
        (format_id("PNG"), b"not a picture".to_vec()),
        (format_id("HTML Format"), header.to_vec()),
        (CF_UNICODETEXT, utf16z("hi")),
    ]);
    assert_eq!(names(&read_capture()), ["text/plain"]);

    raw_set(&[(CF_DIBV5, lying)]);
    assert!(read().unwrap().is_none());
}

#[test]
fn one_image_format_is_stored() {
    let _turn = serial();
    let png_bytes = rgba_png(2, 2, &PIXELS);
    let image = Format {
        name: "image/png".into(),
        data: png_bytes.clone(),
    };
    clipboard::write(&[image]).unwrap();
    let own = format_id("Hoardling Own");
    let mut items = raw_formats();
    items.retain(|(id, _)| *id != own);
    let [jfif, gif, jpeg] = ["JFIF", "GIF", "image/jpeg"].map(format_id);
    for id in [jfif, gif, jpeg] {
        items.push((id, vec![1; 16]));
    }
    raw_set(&items);
    let capture = read_capture();
    assert_eq!(names(&capture), ["image/png"]);
    assert_eq!(data(&capture, "image/png"), Some(&*png_bytes));

    // A broken one makes room for the next best, which has its alpha too.
    items
        .iter_mut()
        .find(|(id, _)| *id == format_id("PNG"))
        .unwrap()
        .1 = vec![0; 16];
    raw_set(&items);
    let capture = read_capture();
    assert_eq!(names(&capture), ["image/png"]);
    let (_, _, pixels) = decode_rgba(data(&capture, "image/png").unwrap());
    assert_eq!(pixels, PIXELS);

    raw_set(&[(jfif, vec![1; 16]), (gif, vec![1; 16])]);
    assert_eq!(names(&read_capture()), ["win:JFIF"]);
}

#[test]
fn own_write_is_ignored() {
    let _turn = serial();
    clipboard::write(&[text_format("from hoardling")]).unwrap();
    assert!(read().unwrap().is_none());
}

#[test]
fn own_copy_is_known_from_a_private_one() {
    let _turn = serial();
    let own = format_id("Hoardling Own");
    clipboard::write(&[text_format("ours")]).unwrap();
    let number = clipboard::change_number();
    assert!(clipboard::holds_own_copy());

    // Another program pastes it, also as formats that the system derives.
    raw_formats();
    open_clipboard(None);
    unsafe {
        GetClipboardData(CF_TEXT).unwrap();
        CloseClipboard().unwrap();
    }
    let formats = powershell(
        "Add-Type -AssemblyName System.Windows.Forms
         $data = [System.Windows.Forms.Clipboard]::GetDataObject()
         $data.GetFormats() | ForEach-Object { $null = $data.GetData($_); $_ }",
    );
    assert!(formats.contains("UnicodeText"), "{formats}");
    report(&format!(
        "number {number} after our write, {} after others read it",
        clipboard::change_number()
    ));
    assert!(clipboard::holds_own_copy());
    assert!(read().unwrap().is_none());
    assert!(clipboard::holds_own_copy());

    let private = format_id("ExcludeClipboardContentFromMonitorProcessing");
    raw_set(&[(CF_UNICODETEXT, utf16z("secret")), (private, vec![1])]);
    assert!(read().unwrap().is_none());
    assert!(!clipboard::holds_own_copy());

    // Our mark alone, on what another program has put back.
    raw_set(&[(CF_UNICODETEXT, utf16z("ours")), (own, vec![1])]);
    assert!(!clipboard::holds_own_copy());
    raw_set(&[]);
    assert!(!clipboard::holds_own_copy());

    // A window of ours that delivers its data later.
    let promised = Owner::promise(vec![(CF_UNICODETEXT, utf16z("late")), (own, vec![1])]);
    assert!(clipboard::holds_own_copy());
    raw_formats();
    assert_eq!(promised.asked().len(), 2);
    assert!(clipboard::holds_own_copy());
}

/// Win+V reads every copy at once, and must not make ours look like another one.
#[test]
fn clipboard_history_does_not_take_our_copy_away() {
    const KEY: &str = r"HKCU\Software\Microsoft\Clipboard";
    // It changes a setting of the person who runs the tests.
    if env::var_os("GITHUB_ACTIONS").is_none() {
        return report("history: not tried outside GitHub");
    }
    let _turn = serial();
    let reg = |args: &[&str]| Command::new("reg").args(args).output().unwrap();
    let value = "EnableClipboardHistory";
    reg(&["add", KEY, "/v", value, "/t", "REG_DWORD", "/d", "1", "/f"]);
    thread::sleep(Duration::from_secs(2));
    clipboard::write(&[text_format("ours, for the history")]).unwrap();
    let number = clipboard::change_number();
    thread::sleep(Duration::from_secs(3));
    let history = powershell(
        "Add-Type -AssemblyName System.Runtime.WindowsRuntime
         $board = [Windows.ApplicationModel.DataTransfer.Clipboard,
             Windows.ApplicationModel.DataTransfer, ContentType=WindowsRuntime]
         $items = [Windows.ApplicationModel.DataTransfer.ClipboardHistoryItemsResult,
             Windows.ApplicationModel.DataTransfer, ContentType=WindowsRuntime]
         \"on: $($board::IsHistoryEnabled())\"
         $wait = [System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
             $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and
             $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' }
         $found = $wait[0].MakeGenericMethod($items).Invoke($null, @($board::GetHistoryItemsAsync()))
         $null = $found.Wait(5000)
         \"$($found.Result.Status), items: $($found.Result.Items.Count)\"
         Get-Service cbdhsvc* | ForEach-Object { \"$($_.Name) $($_.Status)\" }",
    );
    report(&format!(
        "history: {}; number {number} after our write, {} three seconds later",
        history.replace("\r\n", "; "),
        clipboard::change_number()
    ));
    let is_ours = clipboard::holds_own_copy();
    reg(&["delete", KEY, "/v", value, "/f"]);
    assert!(is_ours);
}

fn powershell(script: &str) -> String {
    let args = ["-NoProfile", "-STA", "-Command", script];
    let output = Command::new("powershell").args(args).output().unwrap();
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// Past the test harness's capture, for what only a real system can tell.
fn report(line: &str) {
    let _ = writeln!(std::io::stderr(), "clipboard {line}");
}

#[test]
fn empty_write_empties_the_clipboard() {
    let _turn = serial();
    let unknown = Format {
        name: "mac:com.example".into(),
        data: b"x".to_vec(),
    };
    raw_set(&[(CF_UNICODETEXT, utf16z("theirs"))]);
    assert!(clipboard::write(&[unknown]).is_err());
    assert_eq!(read_capture().text(), Some("theirs"));

    clipboard::write(&[]).unwrap();
    assert_eq!(unsafe { CountClipboardFormats() }, 0);
    assert!(read().unwrap().is_none());
    assert!(!clipboard::holds_own_copy());
}

#[test]
fn only_the_copy_with_that_number_is_cleared() {
    let _turn = serial();
    raw_set(&[(CF_UNICODETEXT, utf16z("one"))]);
    let one = clipboard::change_number();
    raw_set(&[(CF_UNICODETEXT, utf16z("two"))]);
    for number in [one, 0, -1, i64::MAX] {
        assert!(!clipboard::clear_if_unchanged(number).unwrap(), "{number}");
    }
    assert_eq!(read_capture().text(), Some("two"));
    let two = clipboard::change_number();
    assert!(clipboard::clear_if_unchanged(two).unwrap());
    assert_eq!(unsafe { CountClipboardFormats() }, 0);
    assert_ne!(clipboard::change_number(), two);

    // What is delivered to us does not make it another copy.
    let _owner = Owner::promise(vec![(CF_UNICODETEXT, utf16z("promised"))]);
    let before = clipboard::change_number();
    assert_eq!(read_capture().text(), Some("promised"));
    assert!(clipboard::clear_if_unchanged(before).unwrap());
    assert_eq!(unsafe { CountClipboardFormats() }, 0);
}

#[test]
fn empty_clipboard_reads_as_none() {
    let _turn = serial();
    raw_set(&[]);
    assert!(read().unwrap().is_none());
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
    let result = read();
    let elapsed = started.elapsed();
    release_tx.send(()).unwrap();
    holder.join().unwrap();

    assert!(matches!(result, Err(Error::Busy)), "got {result:?}");
    assert!(elapsed < Duration::from_millis(500), "took {elapsed:?}");

    // Giving up must not leave the reader stuck.
    assert!(read().unwrap().is_some());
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
