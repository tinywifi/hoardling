use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hoardling_core::{Capture, Format, Origin};
use windows::Win32::Foundation::{
    CloseHandle, GlobalFree, HANDLE, HGLOBAL, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::Globalization::{CP_ACP, MultiByteToWideChar};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, EnumClipboardFormats,
    GetClipboardData, GetClipboardFormatNameW, GetClipboardOwner, GetClipboardSequenceNumber,
    OpenClipboard, RegisterClipboardFormatW, RemoveClipboardFormatListener, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetForegroundWindow,
    GetWindowLongPtrW, GetWindowThreadProcessId, HWND_MESSAGE, IsHungAppWindow, RegisterClassW,
    SetWindowLongPtrW, WM_CLIPBOARDUPDATE, WNDCLASSW,
};
use windows::core::{PCWSTR, PWSTR, w};

use crate::Error;

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_DIBV5: u32 = 17;
const REGISTERED: std::ops::RangeInclusive<u32> = 0xC000..=0xFFFF;

const MAX_FORMAT_BYTES: usize = 64 << 20;
const MAX_TOTAL_BYTES: usize = 128 << 20;
const OPEN_TRIES: u32 = 10;
const OPEN_WAIT: Duration = Duration::from_millis(20);
// Covers the open retries plus a slow owner rendering or releasing its data.
const DEADLINE: Duration = Duration::from_secs(3);
const RETRY_AFTER: Duration = Duration::from_secs(1);

// Process-specific or OLE-only formats that mean nothing once stored.
const SKIPPED_NAMES: &[&str] = &[
    "DataObject",
    "Ole Private Data",
    "OwnerLink",
    "ObjectLink",
    "Link Source",
    "FileContents",
    "FileGroupDescriptor",
    "FileGroupDescriptorW",
    "Preferred DropEffect",
    "Performed DropEffect",
    "Paste Succeeded",
    "Logical Performed DropEffect",
    "DragContext",
    "DragImageBits",
];

struct Ids {
    html: u32,
    rtf: u32,
    png: u32,
    png_mime: u32,
    own: u32,
    exclude: u32,
    viewer_ignore: u32,
    history: u32,
}

fn ids() -> Result<&'static Ids, Error> {
    static IDS: OnceLock<Ids> = OnceLock::new();
    if let Some(ids) = IDS.get() {
        return Ok(ids);
    }
    let ids = Ids {
        html: register("HTML Format"),
        rtf: register("Rich Text Format"),
        png: register("PNG"),
        png_mime: register("image/png"),
        own: register("Hoardling Own"),
        exclude: register("ExcludeClipboardContentFromMonitorProcessing"),
        viewer_ignore: register("Clipboard Viewer Ignore"),
        history: register("CanIncludeInClipboardHistory"),
    };
    // Without the marker ids we could not honour private copies, so give up.
    let all = [
        ids.html,
        ids.rtf,
        ids.png,
        ids.png_mime,
        ids.own,
        ids.exclude,
        ids.viewer_ignore,
        ids.history,
    ];
    if all.contains(&0) {
        return Err(Error::Os("cannot register clipboard formats".into()));
    }
    Ok(IDS.get_or_init(|| ids))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn register(name: &str) -> u32 {
    let name = wide(name);
    unsafe { RegisterClipboardFormatW(PCWSTR(name.as_ptr())) }
}

fn os_error(what: &str, err: windows::core::Error) -> Error {
    Error::Os(format!("{what}: {err}"))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

struct OpenClipboardGuard;

impl OpenClipboardGuard {
    fn acquire(owner: Option<HWND>) -> Result<Self, Error> {
        for attempt in 0..OPEN_TRIES {
            if unsafe { OpenClipboard(owner) }.is_ok() {
                return Ok(Self);
            }
            if attempt + 1 < OPEN_TRIES {
                thread::sleep(OPEN_WAIT);
            }
        }
        Err(Error::Busy)
    }
}

impl Drop for OpenClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

struct RawFormat {
    id: u32,
    name: String,
    data: Vec<u8>,
}

struct Snapshot {
    formats: Vec<RawFormat>,
    source_app: Option<String>,
}

struct Available {
    id: u32,
    name: String,
}

/// Meant for the worker thread: blocks for up to a few seconds (more if it
/// has to wait out a stuck owner and retry) when another program holds the
/// clipboard or renders slowly.
pub fn read() -> Result<Option<Capture>, Error> {
    let ids = ids()?;
    let sequence = unsafe { GetClipboardSequenceNumber() };
    let mut attempt =
        run_with_deadline("clipboard-read", move |cancelled| snapshot(ids, cancelled));
    // The clip that started this is lost when the owner was stuck, so look
    // once more unless something newer has been copied since.
    if attempt.is_err() {
        thread::sleep(RETRY_AFTER);
        if unsafe { GetClipboardSequenceNumber() } == sequence {
            attempt =
                run_with_deadline("clipboard-read", move |cancelled| snapshot(ids, cancelled));
        }
    }
    let Some(snapshot) = flatten(attempt)? else {
        return Ok(None);
    };
    let formats = convert_all(snapshot.formats, ids);
    if formats.is_empty() {
        return Ok(None);
    }
    Ok(Some(Capture {
        formats,
        source_app: snapshot.source_app,
        at: now_ms(),
        origin: Origin::default(),
    }))
}

// The clipboard owner did not answer in time.
struct Stuck;

fn flatten<T>(attempt: Result<Result<T, Error>, Stuck>) -> Result<T, Error> {
    attempt.unwrap_or(Err(Error::Busy))
}

fn owner_is_hung() -> bool {
    unsafe {
        GetClipboardOwner()
            .ok()
            .is_some_and(|owner| !owner.0.is_null() && IsHungAppWindow(owner).as_bool())
    }
}

// An owner that renders on demand can block GetClipboardData, and one that is
// asked to give up the clipboard can block EmptyClipboard, for as long as it
// likes. So the clipboard work runs on its own thread that we abandon after
// the deadline. Only one such thread exists at a time, and `work` is told when
// it has been abandoned so that it stops touching the clipboard.
fn run_with_deadline<T: Send + 'static>(
    name: &str,
    work: impl FnOnce(&AtomicBool) -> Result<T, Error> + Send + 'static,
) -> Result<Result<T, Error>, Stuck> {
    static RUNNING: AtomicBool = AtomicBool::new(false);

    struct Running;
    impl Drop for Running {
        fn drop(&mut self) {
            RUNNING.store(false, Ordering::SeqCst);
        }
    }

    if owner_is_hung() || RUNNING.swap(true, Ordering::SeqCst) {
        return Err(Stuck);
    }
    let running = Running;
    let cancelled = Arc::new(AtomicBool::new(false));
    let seen_by_thread = Arc::clone(&cancelled);
    let (tx, rx) = mpsc::channel();
    let spawned = thread::Builder::new().name(name.into()).spawn(move || {
        let result = work(&seen_by_thread);
        // The clipboard is closed by now, so release the slot before replying.
        drop(running);
        let _ = tx.send(result);
    });
    if let Err(err) = spawned {
        return Ok(Err(Error::Os(format!("cannot start {name}: {err}"))));
    }
    match rx.recv_timeout(DEADLINE) {
        Ok(result) => Ok(result),
        Err(RecvTimeoutError::Timeout) => {
            cancelled.store(true, Ordering::SeqCst);
            Err(Stuck)
        }
        Err(RecvTimeoutError::Disconnected) => {
            Ok(Err(Error::Os(format!("{name} stopped unexpectedly"))))
        }
    }
}

fn snapshot(ids: &Ids, cancelled: &AtomicBool) -> Result<Option<Snapshot>, Error> {
    // Without an owner window every opener counts as the same one, so two
    // programs could hold the clipboard at once.
    let owner = OwnerWindow::create()?;
    let _open = OpenClipboardGuard::acquire(Some(owner.0))?;
    let available = list_formats();
    if available.is_empty() {
        return Ok(None);
    }
    let has = |id: u32| available.iter().any(|f| f.id == id);
    if has(ids.exclude) || has(ids.viewer_ignore) || has(ids.own) {
        return Ok(None);
    }
    if has(ids.history) {
        // An unreadable marker counts as private.
        let allowed = copy_format(ids.history, 64)
            .is_some_and(|d| d.first_chunk::<4>().is_some_and(|c| *c != [0; 4]));
        if !allowed {
            return Ok(None);
        }
    }
    let source_app = source_app();
    let mut formats = Vec::new();
    let mut total = 0usize;
    for id in select(&available, ids) {
        let remaining = MAX_TOTAL_BYTES - total;
        if remaining == 0 || cancelled.load(Ordering::SeqCst) {
            break;
        }
        let Some(data) = copy_format(id, remaining.min(MAX_FORMAT_BYTES)) else {
            continue;
        };
        total += data.len();
        let name = available
            .iter()
            .find(|f| f.id == id)
            .map(|f| f.name.clone())
            .unwrap_or_default();
        formats.push(RawFormat { id, name, data });
    }
    Ok(Some(Snapshot {
        formats,
        source_app,
    }))
}

fn list_formats() -> Vec<Available> {
    let mut out = Vec::new();
    let mut id = 0;
    loop {
        id = unsafe { EnumClipboardFormats(id) };
        // A well-behaved clipboard has a few dozen formats at most.
        if id == 0 || out.len() >= 1024 {
            return out;
        }
        let name = if REGISTERED.contains(&id) {
            format_name(id)
        } else {
            String::new()
        };
        out.push(Available { id, name });
    }
}

fn format_name(id: u32) -> String {
    let mut buf = [0u16; 256];
    let len = unsafe { GetClipboardFormatNameW(id, &mut buf) };
    String::from_utf16_lossy(&buf[..len.max(0) as usize])
}

// Decides which formats are worth rendering. Everything else is left alone so
// owners that render lazily are not asked for data we would throw away.
fn select(available: &[Available], ids: &Ids) -> Vec<u32> {
    let has = |id: u32| available.iter().any(|f| f.id == id);
    let mut wanted = Vec::new();
    if has(CF_UNICODETEXT) {
        wanted.push(CF_UNICODETEXT);
    }
    if has(CF_HDROP) {
        wanted.push(CF_HDROP);
    }
    let mut have_png = false;
    for f in available.iter().filter(|f| REGISTERED.contains(&f.id)) {
        let is_png = f.id == ids.png || f.id == ids.png_mime;
        let marker = [ids.own, ids.exclude, ids.viewer_ignore, ids.history].contains(&f.id);
        if marker || SKIPPED_NAMES.contains(&f.name.as_str()) || (is_png && have_png) {
            continue;
        }
        have_png |= is_png;
        wanted.push(f.id);
    }
    if !have_png {
        if has(CF_DIBV5) {
            wanted.push(CF_DIBV5);
        } else if has(CF_DIB) {
            wanted.push(CF_DIB);
        }
    }
    // The byte budget runs out on the last ones, so the useful ones go first.
    wanted.sort_by_key(|&id| match id {
        CF_UNICODETEXT => 0,
        id if id == ids.html => 1,
        id if id == ids.rtf => 2,
        CF_DIBV5 | CF_DIB => 3,
        id if id == ids.png || id == ids.png_mime => 3,
        CF_HDROP => 4,
        _ => 5,
    });
    wanted
}

fn copy_format(id: u32, limit: usize) -> Option<Vec<u8>> {
    unsafe {
        let handle = GetClipboardData(id).ok()?;
        let global = HGLOBAL(handle.0);
        let size = GlobalSize(global);
        if size == 0 || size > limit {
            return None;
        }
        let ptr = GlobalLock(global);
        if ptr.is_null() {
            return None;
        }
        let mut data = Vec::new();
        let copied = data.try_reserve_exact(size).is_ok();
        if copied {
            data.extend_from_slice(std::slice::from_raw_parts(ptr as *const u8, size));
        }
        let _ = GlobalUnlock(global);
        copied.then_some(data)
    }
}

fn source_app() -> Option<String> {
    unsafe {
        let owner = GetClipboardOwner().ok();
        owner
            .and_then(executable_of_window)
            .or_else(|| executable_of_window(GetForegroundWindow()))
    }
}

fn executable_of_window(window: HWND) -> Option<String> {
    if window.0.is_null() {
        return None;
    }
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let queried = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        queried.ok()?;
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        let name = path.rsplit('\\').next()?;
        (!name.is_empty()).then(|| name.to_string())
    }
}

fn convert_all(raw: Vec<RawFormat>, ids: &Ids) -> Vec<Format> {
    let mut out = Vec::new();
    for item in raw {
        let id = item.id;
        let converted: Option<(&str, Vec<u8>)> = if id == CF_UNICODETEXT {
            Some(("text/plain", convert::utf16_text(&item.data).into_bytes()))
        } else if id == CF_HDROP {
            convert::hdrop_to_uris(&item.data, &ansi_to_string)
                .map(|u| ("text/uri-list", u.into_bytes()))
        } else if id == ids.html {
            convert::html_fragment(&item.data).map(|f| ("text/html", f))
        } else if id == ids.rtf {
            let mut data = item.data;
            data.truncate(convert::trim_nul(&data).len());
            Some(("text/rtf", data))
        } else if id == ids.png || id == ids.png_mime {
            convert::is_png(&item.data).then_some(("image/png", item.data))
        } else if id == CF_DIBV5 || id == CF_DIB {
            convert::dib_to_png(&item.data).map(|p| ("image/png", p))
        } else {
            out.push(Format {
                name: format!("win:{}", item.name),
                data: item.data,
            });
            continue;
        };
        if let Some((name, data)) = converted {
            out.push(Format {
                name: name.to_string(),
                data,
            });
        }
    }
    out
}

fn ansi_to_string(bytes: &[u8]) -> String {
    unsafe {
        let len = MultiByteToWideChar(CP_ACP, Default::default(), bytes, None);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize];
        let written = MultiByteToWideChar(CP_ACP, Default::default(), bytes, Some(&mut buf));
        String::from_utf16_lossy(&buf[..written.max(0) as usize])
    }
}

/// Meant for the worker thread: blocks for up to a few seconds while another
/// program holds the clipboard or is slow to give it up, then returns
/// `Error::Busy`. A write that timed out never sets data afterwards, though
/// the clipboard may already have been emptied by then.
pub fn write(formats: &[Format]) -> Result<(), Error> {
    let ids = ids()?;
    let mut items: Vec<(u32, Vec<u8>)> = Vec::new();
    for format in formats {
        prepare(format, ids, &mut items);
    }
    if items.is_empty() {
        return Err(Error::Os("nothing to put on the clipboard".into()));
    }
    let attempt = run_with_deadline("clipboard-write", move |cancelled| {
        put_items(ids, &items, cancelled)
    });
    flatten(attempt)
}

fn put_items(ids: &Ids, items: &[(u32, Vec<u8>)], cancelled: &AtomicBool) -> Result<(), Error> {
    let stopped = || cancelled.load(Ordering::SeqCst);
    // EmptyClipboard only lets us set data when the clipboard has an owner window.
    let owner = OwnerWindow::create()?;
    let _open = OpenClipboardGuard::acquire(Some(owner.0))?;
    if stopped() {
        return Err(Error::Busy);
    }
    // This tells the previous owner it lost the clipboard and waits for it.
    unsafe { EmptyClipboard() }.map_err(|e| os_error("cannot clear the clipboard", e))?;
    for (id, data) in items {
        if stopped() {
            return Err(Error::Busy);
        }
        set_data(*id, data)?;
    }
    set_data(ids.own, &[1])
}

fn prepare(format: &Format, ids: &Ids, items: &mut Vec<(u32, Vec<u8>)>) {
    match format.name.as_str() {
        "text/plain" => {
            let text = String::from_utf8_lossy(&format.data);
            let mut bytes = Vec::with_capacity(text.len() * 2 + 2);
            for unit in text.encode_utf16().chain(Some(0)) {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
            items.push((CF_UNICODETEXT, bytes));
        }
        "text/html" => items.push((ids.html, convert::html_wrap(&format.data))),
        "text/rtf" => {
            let mut bytes = format.data.clone();
            bytes.push(0);
            items.push((ids.rtf, bytes));
        }
        "text/uri-list" => {
            let list = String::from_utf8_lossy(&format.data);
            if let Some(drop) = convert::uris_to_hdrop(&list) {
                items.push((CF_HDROP, drop));
            }
        }
        "image/png" => {
            items.push((ids.png, format.data.clone()));
            if let Some(dib) = convert::png_to_dibv5(&format.data) {
                items.push((CF_DIBV5, dib));
            }
        }
        name => {
            if let Some(native) = name.strip_prefix("win:").filter(|n| !n.is_empty()) {
                let id = register(native);
                if id != 0 {
                    items.push((id, format.data.clone()));
                }
            }
        }
    }
}

fn set_data(id: u32, data: &[u8]) -> Result<(), Error> {
    unsafe {
        let global = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1))
            .map_err(|e| os_error("cannot allocate clipboard memory", e))?;
        let ptr = GlobalLock(global);
        if ptr.is_null() {
            let _ = GlobalFree(Some(global));
            return Err(Error::Os("cannot lock clipboard memory".into()));
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len());
        let _ = GlobalUnlock(global);
        // On success the clipboard owns the memory; on failure it is still ours.
        if let Err(err) = SetClipboardData(id, Some(HANDLE(global.0))) {
            let _ = GlobalFree(Some(global));
            return Err(os_error("cannot set clipboard data", err));
        }
    }
    Ok(())
}

struct OwnerWindow(HWND);

impl OwnerWindow {
    fn create() -> Result<Self, Error> {
        let window = unsafe {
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
        };
        window
            .map(Self)
            .map_err(|e| os_error("cannot create the clipboard owner window", e))
    }
}

impl Drop for OwnerWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

type Callback = Box<dyn Fn()>;

/// Belongs to the main thread: the window is pumped by that thread's message
/// loop and the callback runs there, so keep the callback short.
pub struct Listener {
    window: HWND,
    callback: *mut Callback,
}

impl Listener {
    pub fn new(on_change: Box<dyn Fn()>) -> Result<Listener, Error> {
        let instance = unsafe { GetModuleHandleW(None) }
            .map_err(|e| os_error("cannot find the module handle", e))?;
        let instance = HINSTANCE(instance.0);
        register_window_class(instance)?;

        let callback = Box::into_raw(Box::new(on_change));
        let created = unsafe {
            CreateWindowExW(
                Default::default(),
                LISTENER_CLASS,
                PCWSTR::null(),
                Default::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(instance),
                None,
            )
        };
        let window = match created {
            Ok(window) => window,
            Err(err) => {
                drop(unsafe { Box::from_raw(callback) });
                return Err(os_error("cannot create the clipboard window", err));
            }
        };
        unsafe {
            SetWindowLongPtrW(window, GWLP_USERDATA, callback as isize);
            if let Err(err) = AddClipboardFormatListener(window) {
                SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                let _ = DestroyWindow(window);
                drop(Box::from_raw(callback));
                return Err(os_error("cannot listen for clipboard changes", err));
            }
        }
        Ok(Listener { window, callback })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        unsafe {
            let _ = RemoveClipboardFormatListener(self.window);
            SetWindowLongPtrW(self.window, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.window);
            drop(Box::from_raw(self.callback));
        }
    }
}

const LISTENER_CLASS: PCWSTR = w!("HoardlingClipboardListener");

fn register_window_class(instance: HINSTANCE) -> Result<(), Error> {
    static REGISTERED_OK: OnceLock<bool> = OnceLock::new();
    let ok = *REGISTERED_OK.get_or_init(|| {
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: LISTENER_CLASS,
            ..Default::default()
        };
        unsafe { RegisterClassW(&class) != 0 }
    });
    if ok {
        Ok(())
    } else {
        Err(Error::Os(
            "cannot register the clipboard window class".into(),
        ))
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_CLIPBOARDUPDATE {
        let callback = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const Callback;
        // Null while the window is being created or torn down.
        if let Some(callback) = unsafe { callback.as_ref() } {
            callback();
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

// Pure data conversion, kept free of Win32 calls so it can be tested anywhere.
mod convert {
    use std::fmt::Write as _;

    const MAX_PIXELS: u64 = 32 << 20;
    const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

    pub fn is_png(data: &[u8]) -> bool {
        data.starts_with(&PNG_SIGNATURE)
    }

    pub fn trim_nul(data: &[u8]) -> &[u8] {
        let end = data.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        &data[..end]
    }

    fn u16_at(d: &[u8], at: usize) -> Option<u16> {
        Some(u16::from_le_bytes(*d.get(at..)?.first_chunk()?))
    }

    fn u32_at(d: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_le_bytes(*d.get(at..)?.first_chunk()?))
    }

    fn i32_at(d: &[u8], at: usize) -> Option<i32> {
        Some(i32::from_le_bytes(*d.get(at..)?.first_chunk()?))
    }

    pub fn utf16_text(data: &[u8]) -> String {
        let units: Vec<u16> = data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .take_while(|&u| u != 0)
            .collect();
        String::from_utf16_lossy(&units)
    }

    const HTML_PREFIX: &str = "<html><body>\r\n<!--StartFragment-->";
    const HTML_SUFFIX: &str = "<!--EndFragment-->\r\n</body>\r\n</html>";

    fn html_header(start_html: usize, end_html: usize, start: usize, end: usize) -> String {
        format!(
            "Version:0.9\r\nStartHTML:{start_html:010}\r\nEndHTML:{end_html:010}\r\n\
             StartFragment:{start:010}\r\nEndFragment:{end:010}\r\n"
        )
    }

    pub fn html_wrap(fragment: &[u8]) -> Vec<u8> {
        let header_len = html_header(0, 0, 0, 0).len();
        let start = header_len + HTML_PREFIX.len();
        let end = start + fragment.len();
        let total = end + HTML_SUFFIX.len();
        let mut out = html_header(header_len, total, start, end).into_bytes();
        out.extend_from_slice(HTML_PREFIX.as_bytes());
        out.extend_from_slice(fragment);
        out.extend_from_slice(HTML_SUFFIX.as_bytes());
        out.push(0);
        out
    }

    fn header_number(data: &[u8], key: &str) -> Option<usize> {
        let head = &data[..data.len().min(1024)];
        let at = head.windows(key.len()).position(|w| w == key.as_bytes())? + key.len();
        let digits: Vec<u8> = head[at..]
            .iter()
            .copied()
            .skip_while(|b| *b == b' ')
            .take_while(u8::is_ascii_digit)
            .collect();
        std::str::from_utf8(&digits).ok()?.parse().ok()
    }

    fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
        hay.windows(needle.len()).position(|w| w == needle)
    }

    pub fn html_fragment(data: &[u8]) -> Option<Vec<u8>> {
        let data = trim_nul(data);
        let by_offsets = header_number(data, "StartFragment:")
            .zip(header_number(data, "EndFragment:"))
            .filter(|(s, e)| s <= e && *e <= data.len())
            .map(|(s, e)| &data[s..e]);
        let fragment = by_offsets.or_else(|| {
            const START: &[u8] = b"<!--StartFragment-->";
            let from = find(data, START)? + START.len();
            let len = find(&data[from..], b"<!--EndFragment-->")?;
            Some(&data[from..from + len])
        })?;
        Some(String::from_utf8_lossy(fragment).into_owned().into_bytes())
    }

    pub fn hdrop_to_uris(data: &[u8], ansi: &dyn Fn(&[u8]) -> String) -> Option<String> {
        let list_at = u32_at(data, 0)? as usize;
        let wide = u32_at(data, 16)? != 0;
        if list_at < 20 || list_at > data.len() {
            return None;
        }
        let list = &data[list_at..];
        let mut paths = Vec::new();
        if wide {
            let units: Vec<u16> = list
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            for path in units.split(|&u| u == 0).take_while(|p| !p.is_empty()) {
                paths.push(String::from_utf16_lossy(path));
            }
        } else {
            for path in list.split(|&b| b == 0).take_while(|p| !p.is_empty()) {
                paths.push(ansi(path));
            }
        }
        if paths.is_empty() {
            return None;
        }
        let uris: Vec<String> = paths.iter().map(|p| path_to_uri(p)).collect();
        Some(uris.join("\r\n"))
    }

    pub fn uris_to_hdrop(list: &str) -> Option<Vec<u8>> {
        let paths: Vec<String> = list
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .filter_map(uri_to_path)
            .collect();
        if paths.is_empty() {
            return None;
        }
        let mut out = Vec::new();
        out.extend_from_slice(&20u32.to_le_bytes());
        out.extend_from_slice(&[0; 8]);
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        for path in &paths {
            for unit in path.encode_utf16().chain(Some(0)) {
                out.extend_from_slice(&unit.to_le_bytes());
            }
        }
        out.extend_from_slice(&[0, 0]);
        Some(out)
    }

    fn percent_encode(text: &str, out: &mut String) {
        for b in text.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                    out.push(b as char)
                }
                _ => {
                    let _ = write!(out, "%{b:02X}");
                }
            }
        }
    }

    fn percent_decode(text: &str) -> Option<String> {
        let bytes = text.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        let decoded = String::from_utf8(out).ok()?;
        (!decoded.contains('\0')).then_some(decoded)
    }

    pub fn path_to_uri(path: &str) -> String {
        let slashed = path.replace('\\', "/");
        let mut uri = String::from("file:");
        if let Some(unc) = slashed.strip_prefix("//") {
            uri.push_str("//");
            percent_encode(unc, &mut uri);
            return uri;
        }
        uri.push_str("///");
        let bytes = slashed.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            uri.push_str(&slashed[..2]);
            percent_encode(&slashed[2..], &mut uri);
        } else {
            percent_encode(&slashed, &mut uri);
        }
        uri
    }

    pub fn uri_to_path(uri: &str) -> Option<String> {
        let uri = uri.trim();
        if !uri.get(..7)?.eq_ignore_ascii_case("file://") {
            return None;
        }
        let rest = &uri[7..];
        let slash = rest.find('/')?;
        let (host, path) = rest.split_at(slash);
        let path = percent_decode(path)?;
        if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
            let b = path.as_bytes();
            let drive = b.len() >= 3 && b[1].is_ascii_alphabetic() && b[2] == b':';
            let path = if drive { &path[1..] } else { path.as_str() };
            Some(path.replace('/', "\\"))
        } else {
            Some(format!(
                "\\\\{}{}",
                percent_decode(host)?,
                path.replace('/', "\\")
            ))
        }
    }

    struct Masks {
        red: u32,
        green: u32,
        blue: u32,
        alpha: u32,
    }

    fn scale(value: u32, mask: u32) -> u8 {
        if mask == 0 {
            return 0;
        }
        let shift = mask.trailing_zeros();
        let max = (1u64 << (mask >> shift).count_ones()) - 1;
        let part = u64::from((value & mask) >> shift);
        ((part * 255 + max / 2) / max).min(255) as u8
    }

    pub fn dib_to_png(d: &[u8]) -> Option<Vec<u8>> {
        let header = u32_at(d, 0)? as usize;
        if !matches!(header, 40 | 52 | 56 | 108 | 124) {
            return None;
        }
        let width = i32_at(d, 4)?;
        let height = i32_at(d, 8)?;
        let bpp = u32::from(u16_at(d, 14)?);
        let compression = u32_at(d, 16)?;
        let colors_used = u64::from(u32_at(d, 32)?);
        if width <= 0
            || height == 0
            || height == i32::MIN
            || !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32)
        {
            return None;
        }
        let top_down = height < 0;
        let (w, h) = (width as u32 as u64, u64::from(height.unsigned_abs()));
        if w * h > MAX_PIXELS {
            return None;
        }

        let masks = match compression {
            0 => match bpp {
                16 => Masks {
                    red: 0x7C00,
                    green: 0x03E0,
                    blue: 0x001F,
                    alpha: 0,
                },
                32 => Masks {
                    red: 0xFF0000,
                    green: 0xFF00,
                    blue: 0xFF,
                    alpha: 0,
                },
                _ => Masks {
                    red: 0,
                    green: 0,
                    blue: 0,
                    alpha: 0,
                },
            },
            3 if bpp == 16 || bpp == 32 => {
                let alpha = if header >= 56 { u32_at(d, 52)? } else { 0 };
                let masks = Masks {
                    red: u32_at(d, 40)?,
                    green: u32_at(d, 44)?,
                    blue: u32_at(d, 48)?,
                    alpha,
                };
                if masks.red == 0 || masks.green == 0 || masks.blue == 0 {
                    return None;
                }
                masks
            }
            _ => return None,
        };

        let mask_bytes = if header == 40 && compression == 3 {
            12
        } else {
            0
        };
        let entries = match colors_used {
            0 if bpp <= 8 => 1u64 << bpp,
            n => n,
        };
        let palette_at = (header + mask_bytes) as u64;
        let pixels_at = palette_at + entries * 4;
        let stride = (w * u64::from(bpp)).div_ceil(32) * 4;
        if pixels_at + stride * h > d.len() as u64 {
            return None;
        }
        let palette: Vec<&[u8]> = if bpp <= 8 {
            let table = &d[palette_at as usize..pixels_at as usize];
            table
                .as_chunks::<4>()
                .0
                .iter()
                .take(1 << bpp)
                .map(|c| c.as_slice())
                .collect()
        } else {
            Vec::new()
        };

        let (w, h) = (w as usize, h as usize);
        let (stride, pixels_at) = (stride as usize, pixels_at as usize);
        let mut rgba = Vec::new();
        rgba.try_reserve_exact(w * h * 4).ok()?;
        let mut saw_alpha = false;
        for y in 0..h {
            let source = if top_down { y } else { h - 1 - y };
            let row = &d[pixels_at + source * stride..][..stride];
            for x in 0..w {
                let pixel = match bpp {
                    1 | 4 | 8 => {
                        let bit = x * bpp as usize;
                        let shift = 8 - bpp as usize - bit % 8;
                        let index = usize::from(row[bit / 8] >> shift) & ((1 << bpp) - 1);
                        let c = palette.get(index).copied().unwrap_or(&[0, 0, 0, 0]);
                        [c[2], c[1], c[0], 255]
                    }
                    24 => [row[x * 3 + 2], row[x * 3 + 1], row[x * 3], 255],
                    _ => {
                        let value = if bpp == 16 {
                            u32::from(u16::from_le_bytes([row[x * 2], row[x * 2 + 1]]))
                        } else {
                            u32::from_le_bytes([
                                row[x * 4],
                                row[x * 4 + 1],
                                row[x * 4 + 2],
                                row[x * 4 + 3],
                            ])
                        };
                        let alpha = if masks.alpha != 0 {
                            scale(value, masks.alpha)
                        } else {
                            255
                        };
                        saw_alpha |= alpha != 0;
                        [
                            scale(value, masks.red),
                            scale(value, masks.green),
                            scale(value, masks.blue),
                            alpha,
                        ]
                    }
                };
                rgba.extend_from_slice(&pixel);
            }
        }
        // Many programs leave the alpha byte of a 32-bit bitmap at zero.
        if masks.alpha != 0 && !saw_alpha {
            rgba.as_chunks_mut::<4>()
                .0
                .iter_mut()
                .for_each(|p| p[3] = 255);
        }
        encode_png(w as u32, h as u32, rgba)
    }

    fn encode_png(width: u32, height: u32, rgba: Vec<u8>) -> Option<Vec<u8>> {
        let opaque = rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255);
        let (color, data) = if opaque {
            let rgb = rgba
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[1], p[2]])
                .collect();
            (png::ColorType::Rgb, rgb)
        } else {
            (png::ColorType::Rgba, rgba)
        };
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(color);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&data).ok()?;
        writer.finish().ok()?;
        Some(out)
    }

    pub fn png_to_dibv5(data: &[u8]) -> Option<Vec<u8>> {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(data));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().ok()?;
        let (w, h) = {
            let info = reader.info();
            (info.width as usize, info.height as usize)
        };
        if w == 0 || h == 0 || (w as u64) * (h as u64) > MAX_PIXELS {
            return None;
        }
        let mut buf = vec![0; reader.output_buffer_size()?];
        let frame = reader.next_frame(&mut buf).ok()?;
        let channels = match frame.color_type {
            png::ColorType::Grayscale => 1,
            png::ColorType::GrayscaleAlpha => 2,
            png::ColorType::Rgb => 3,
            png::ColorType::Rgba => 4,
            png::ColorType::Indexed => return None,
        };
        let mut out = Vec::with_capacity(124 + w * h * 4);
        let mut put = |value: u32| out.extend_from_slice(&value.to_le_bytes());
        put(124);
        put(w as u32);
        put(h as u32);
        put(1 | (32 << 16)); // one plane, 32 bits
        put(3); // BI_BITFIELDS
        put((w * h * 4) as u32);
        for _ in 0..4 {
            put(0); // resolution and palette counts
        }
        for mask in [0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000] {
            put(mask);
        }
        put(0x7352_4742); // sRGB
        for _ in 0..12 {
            put(0); // endpoints and gamma
        }
        put(4); // intent: pictures
        for _ in 0..3 {
            put(0); // profile data, profile size, reserved
        }
        // DIB rows run bottom to top.
        for row in buf[..frame.buffer_size()].chunks_exact(w * channels).rev() {
            for px in row.chunks_exact(channels) {
                let bgra = match channels {
                    1 => [px[0], px[0], px[0], 255],
                    2 => [px[0], px[0], px[0], px[1]],
                    3 => [px[2], px[1], px[0], 255],
                    _ => [px[2], px[1], px[0], px[3]],
                };
                out.extend_from_slice(&bgra);
            }
        }
        Some(out)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn png_of(w: u32, h: u32, color: png::ColorType, data: &[u8]) -> Vec<u8> {
            let mut out = Vec::new();
            let mut enc = png::Encoder::new(&mut out, w, h);
            enc.set_color(color);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            writer.write_image_data(data).unwrap();
            writer.finish().unwrap();
            out
        }

        fn decode(data: &[u8]) -> (png::OutputInfo, Vec<u8>) {
            let mut reader = png::Decoder::new(std::io::Cursor::new(data))
                .read_info()
                .unwrap();
            let mut buf = vec![0; reader.output_buffer_size().unwrap()];
            let info = reader.next_frame(&mut buf).unwrap();
            buf.truncate(info.buffer_size());
            (info, buf)
        }

        #[test]
        fn dibv5_keeps_alpha_and_row_order() {
            // Top row red, bottom row translucent green.
            let rgba = [
                255, 0, 0, 255, 0, 0, 255, 255, 0, 255, 0, 128, 0, 255, 0, 128,
            ];
            let dib = png_to_dibv5(&png_of(2, 2, png::ColorType::Rgba, &rgba)).unwrap();
            assert_eq!(u32_at(&dib, 0), Some(124));
            let back = dib_to_png(&dib).unwrap();
            let (info, pixels) = decode(&back);
            assert_eq!(info.color_type, png::ColorType::Rgba);
            assert_eq!(pixels, rgba);
        }

        #[test]
        fn opaque_dib_becomes_rgb_png() {
            let rgb = [1, 2, 3, 4, 5, 6];
            let dib = png_to_dibv5(&png_of(2, 1, png::ColorType::Rgb, &rgb)).unwrap();
            let (info, pixels) = decode(&dib_to_png(&dib).unwrap());
            assert_eq!(info.color_type, png::ColorType::Rgb);
            assert_eq!(pixels, rgb);
        }

        fn bgr_dib(width: i32, height: i32, bpp: u16, pixels: &[u8]) -> Vec<u8> {
            let mut d = Vec::new();
            d.extend_from_slice(&40u32.to_le_bytes());
            d.extend_from_slice(&width.to_le_bytes());
            d.extend_from_slice(&height.to_le_bytes());
            d.extend_from_slice(&1u16.to_le_bytes());
            d.extend_from_slice(&bpp.to_le_bytes());
            d.extend_from_slice(&[0; 24]);
            d.extend_from_slice(pixels);
            d
        }

        #[test]
        fn plain_24_bit_dib_is_opaque_and_padded() {
            // One pixel per row, rows padded to four bytes, bottom row first.
            let dib = bgr_dib(1, 2, 24, &[3, 2, 1, 0, 6, 5, 4, 0]);
            let (_, pixels) = decode(&dib_to_png(&dib).unwrap());
            assert_eq!(pixels, [4, 5, 6, 1, 2, 3]);
        }

        #[test]
        fn zero_alpha_32_bit_bitfields_is_treated_as_opaque() {
            let mut d = bgr_dib(1, 1, 32, &[]);
            d[16..20].copy_from_slice(&3u32.to_le_bytes());
            for mask in [0xFF0000u32, 0xFF00, 0xFF] {
                d.extend_from_slice(&mask.to_le_bytes());
            }
            d.extend_from_slice(&[30, 20, 10, 0]);
            let (info, pixels) = decode(&dib_to_png(&d).unwrap());
            assert_eq!(info.color_type, png::ColorType::Rgb);
            assert_eq!(pixels, [10, 20, 30]);
        }

        #[test]
        fn eight_bit_palette_is_resolved() {
            let mut d = bgr_dib(2, 1, 8, &[]);
            d[32..36].copy_from_slice(&2u32.to_le_bytes());
            d.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]);
            d.extend_from_slice(&[1, 0, 0, 0]);
            let (_, pixels) = decode(&dib_to_png(&d).unwrap());
            assert_eq!(pixels, [0, 0, 255, 255, 0, 0]);
        }

        #[test]
        fn short_or_lying_dibs_are_rejected() {
            assert!(dib_to_png(&[]).is_none());
            assert!(dib_to_png(&bgr_dib(1000, 1000, 32, &[0; 16])).is_none());
            assert!(dib_to_png(&bgr_dib(i32::MAX, i32::MIN, 32, &[0; 16])).is_none());
            assert!(dib_to_png(&bgr_dib(0, 1, 24, &[0; 8])).is_none());
            let mut huge_palette = bgr_dib(1, 1, 8, &[0; 8]);
            huge_palette[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
            assert!(dib_to_png(&huge_palette).is_none());
        }

        #[test]
        fn text_stops_at_nul_and_replaces_lone_surrogates() {
            let units: [u16; 6] = [0x61, 0xD800, 0xD83D, 0xDE00, 0, 0x62];
            let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
            assert_eq!(utf16_text(&bytes), "a\u{FFFD}\u{1F600}");
            assert_eq!(utf16_text(&[0x61]), "");
        }

        #[test]
        fn html_round_trips_through_the_wrapper() {
            let wrapped = html_wrap("<b>h\u{e9}llo</b>".as_bytes());
            assert_eq!(
                html_fragment(&wrapped).unwrap(),
                "<b>h\u{e9}llo</b>".as_bytes()
            );
            let text = String::from_utf8_lossy(&wrapped);
            let start: usize = text.split("StartHTML:").nth(1).unwrap()[..10]
                .parse()
                .unwrap();
            assert!(text[start..].starts_with("<html>"));
        }

        #[test]
        fn html_with_bad_offsets_falls_back_to_markers() {
            let data = b"Version:0.9\r\nStartFragment:0000009999\r\nEndFragment:0000000001\r\n<!--StartFragment-->x<!--EndFragment-->";
            assert_eq!(html_fragment(data).unwrap(), b"x");
            assert!(html_fragment(b"StartFragment:5\r\nEndFragment:99999\r\nno markers").is_none());
        }

        #[test]
        fn file_lists_round_trip() {
            let drop = uris_to_hdrop(
                "file:///C:/a%20b/%C3%A9.txt\r\n# c\r\nfile://srv/share/x.txt\r\nhttp://no\r\n",
            )
            .unwrap();
            let uris = hdrop_to_uris(&drop, &|_| String::new()).unwrap();
            assert_eq!(
                uris,
                "file:///C:/a%20b/%C3%A9.txt\r\nfile://srv/share/x.txt"
            );
            assert!(uris_to_hdrop("http://example.com").is_none());
        }

        #[test]
        fn hdrop_offsets_are_checked() {
            assert!(hdrop_to_uris(&[], &|_| String::new()).is_none());
            let mut bad = vec![0u8; 20];
            bad[0..4].copy_from_slice(&500u32.to_le_bytes());
            assert!(hdrop_to_uris(&bad, &|_| String::new()).is_none());
            bad[0..4].copy_from_slice(&4u32.to_le_bytes());
            assert!(hdrop_to_uris(&bad, &|_| String::new()).is_none());
        }

        #[test]
        fn ansi_hdrop_uses_the_decoder() {
            let mut d = vec![0u8; 20];
            d[0..4].copy_from_slice(&20u32.to_le_bytes());
            d.extend_from_slice(b"C:\\a.txt\0\0");
            let uris = hdrop_to_uris(&d, &|b| String::from_utf8_lossy(b).into_owned()).unwrap();
            assert_eq!(uris, "file:///C:/a.txt");
        }
    }
}
