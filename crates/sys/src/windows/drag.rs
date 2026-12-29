use std::borrow::Cow;
use std::cell::Cell;
use std::iter;
use std::mem::{self, ManuallyDrop};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use hoardling_core::text_export::safe_name;
use hoardling_core::windows_formats::NoPng;
use hoardling_core::{App, Format, Wanted};
use raw_window_handle::WindowHandle;
use windows::Win32::Foundation::{
    COLORREF, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC,
    E_NOTIMPL, E_OUTOFMEMORY, HANDLE, HWND, LPARAM, LRESULT, OLE_E_ADVISENOTSUPPORTED, POINT,
    POINTL, S_OK, SIZE, WPARAM,
};
use windows::Win32::Globalization::{CP_ACP, WideCharToMultiByte};
use windows::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DIB_RGB_COLORS, DeleteObject, ScreenToClient,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, COWAIT_DISPATCH_CALLS,
    COWAIT_DISPATCH_WINDOW_MESSAGES, CoCancelCall, CoCreateInstance, CoDisableCallCancellation,
    CoEnableCallCancellation, CoGetCallerTID, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    CoWaitForMultipleHandles, DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject,
    IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, IStream, STGMEDIUM, STGMEDIUM_0,
    STREAM_SEEK_SET, TYMED, TYMED_HGLOBAL, TYMED_ISTREAM,
};
use windows::Win32::System::Ole::{
    DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE, DoDragDrop,
    IDropSource, IDropSource_Impl, IDropTarget, IDropTarget_Impl, OleInitialize, RegisterDragDrop,
    ReleaseStgMedium, RevokeDragDrop,
};
use windows::Win32::System::SystemServices::{
    MK_CONTROL, MK_LBUTTON, MK_SHIFT, MODIFIERKEYS_FLAGS,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcessId, GetCurrentThread, GetCurrentThreadId, GetProcessIdOfThread,
    OpenThread, SetEvent, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
    THREAD_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LBUTTON, VK_RBUTTON, VK_SHIFT,
};
use windows::Win32::UI::Shell::{
    CFSTR_FILECONTENTS, CFSTR_FILEDESCRIPTORW, CLSID_DragDropHelper, FD_FILESIZE, FD_UNICODE,
    FILEGROUPDESCRIPTORW, IDragSourceHelper, IDropTargetHelper, SHCreateStdEnumFmtEtc, SHDRAGIMAGE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GA_PARENT, GA_ROOT, GUITHREADINFO, GetAncestor, GetCursorPos, GetForegroundWindow,
    GetGUIThreadInfo, GetWindowThreadProcessId, IsHungAppWindow, PostMessageW, PostThreadMessageW,
    WM_MOUSEMOVE, WindowFromPoint,
};
use windows::core::{
    BOOL, HRESULT, IUnknownImpl, PCSTR, PCWSTR, Ref, Result as WinResult, implement_decl, w,
};

use super::clipboard::{
    Arrived, Available, CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT, Ids, Items, MAX_FORMATS,
    bytes_in, convert, converted, ids, items_for, memory_with, offers, register, take,
};
use super::origin::app_of;
use super::paste::{class_name, is_down, is_elevated_relative_to_us, is_shell_class};
use super::wake::{Callback, Window, post_woke, run_posted};
use super::window::own_window;
use crate::clipboard::NoData;
use crate::drag::{Dropped, Ended, Load, OnOver, Over, Picture};
use crate::shell::contained;
use crate::{Error, Fields};

const CLASS: PCWSTR = w!("HoardlingDrag");
const CF_TEXT: u32 = 1;
/// How long a program may take to hand over what it lets go of. It waits for us all that time, and
/// our window goes on.
const DEADLINE_MS: u32 = 3000;
/// How long the program under the pointer may take to say that it wants what was let go of before it
/// was asked.
const PATIENCE: Duration = Duration::from_millis(500);
/// How long it may leave open what it wants after it was asked. Then the drag ends without it. This does
/// not end a call that never returns: `watch` does that.
const LIMIT: Duration = Duration::from_secs(3);
/// How long the message that the button is up may take.
const LATE: Duration = Duration::from_millis(100);
/// How often `watch` looks at the keys while the button is down.
const LOOK: Duration = Duration::from_millis(10);

thread_local! {
    /// Whether something of ours is dragged.
    static DRAGS: Cell<bool> = const { Cell::new(false) };
}

fn os_error(what: &str, err: windows::core::Error) -> Error {
    Error::Os(format!("{what}: {err}"))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// It stays that way until the thread ends, as the toolkit leaves it too.
fn use_ole() -> Result<(), Error> {
    // SAFETY: takes no pointer.
    unsafe { OleInitialize(None) }.map_err(|e| os_error("cannot set up drag and drop", e))
}

/// The window goes before the callback that it leads to.
struct Waiting(#[allow(dead_code)] Window, #[allow(dead_code)] Rc<Callback>);

/// Runs `work` on this thread when somebody calls `post_woke` for the window, from a message of its
/// own. Whatever goes on here now is over by then.
fn later(work: impl FnOnce() + 'static) -> Result<HWND, Error> {
    let kept: Rc<Cell<Option<Waiting>>> = Rc::default();
    let (keeps, work) = (kept.clone(), Cell::new(Some(work)));
    let callback: Rc<Callback> = Rc::new(Box::new(move || {
        let _until_it_is_done = keeps.take();
        if let Some(work) = work.take() {
            work();
        }
    }));
    let window = Window::create(CLASS, window_proc, &callback)
        .map_err(|e| os_error("cannot create the window for dragging", e))?;
    let handle = window.0;
    kept.set(Some(Waiting(window, callback)));
    Ok(handle)
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: passes on what the system sent.
    unsafe { run_posted(window, message, wparam, lparam) }
}

/// See `Platform::drag`.
pub(super) fn start(load: Load, then: Box<dyn FnOnce(Ended)>) -> Result<(), Error> {
    if DRAGS.get() {
        return Err(Error::Os("something is dragged already".into()));
    }
    use_ole()?;
    let name = load.file_name.as_deref();
    let formats = Arc::new(Goods::new(load.formats, name)?);
    let instead = Arc::new(Goods::new(load.instead, name)?);
    // `DoDragDrop` handles the messages of this thread until the button is up. While the toolkit is
    // in the middle of an event it would only put the next ones aside, and our window would freeze.
    let window = later(move || {
        let ended = run(&formats, &instead, load.picture.as_ref());
        DRAGS.set(false);
        then(ended);
    })?;
    DRAGS.set(true);
    post_woke(window);
    Ok(())
}

/// Each `DoDragDrop` offers one thing: the clip or what Shift and Control give instead, and with a text
/// also the file that it becomes, while the pointer is over a folder. When that changes it ends and the
/// next one begins at once, with the button still down. So a program that reads everything as soon as
/// the pointer comes gets the right thing too, and a drag with files in it can never allow the move
/// into which many programs turn Shift.
fn run(formats: &Arc<Goods>, instead: &Arc<Goods>, picture: Option<&Picture>) -> Ended {
    // The message that would end the drag has been here already.
    if ![VK_LBUTTON, VK_RBUTTON].iter().any(|key| is_held(*key)) {
        return match is_ours(window_at_pointer()) {
            true => Ended::Here,
            false => Ended::Nowhere,
        };
    }
    let mut is_instead = is_held(VK_SHIFT) || is_held(VK_CONTROL);
    let mut let_go = None;
    loop {
        let goods = if is_instead { instead } else { formats };
        let turn = Arc::new(Turn::new(goods, is_instead, let_go));
        let data: IDataObject = Data {
            turn: Arc::clone(&turn),
            extras: Mutex::default(),
        }
        .into();
        if let Some(picture) = picture {
            // Without it there is the usual pointer.
            let _ = hang(picture, &data);
        }
        let source: IDropSource = Button(Arc::clone(&turn)).into();
        let allowed = if goods.has_files() {
            DROPEFFECT_COPY
        } else {
            DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK
        };
        let mut effect = DROPEFFECT_NONE;
        watch(&turn);
        // SAFETY: OLE is set up on this thread, and both objects and the effect outlive the call.
        let result = unsafe {
            // It counts for the calls that begin after it, and makes all of them slower.
            let can_cancel = CoEnableCallCancellation(None).is_ok();
            let result = DoDragDrop(&data, &source, allowed, &mut effect);
            if can_cancel {
                let _ = CoDisableCallCancellation(None);
            }
            result
        };
        turn.is_over.store(true, Ordering::Relaxed);
        if let Some(next) = turn.next.get() {
            is_instead = *next;
            let_go = *lock(&turn.let_go);
            continue;
        }
        // Nobody knows what a program did with it that was given up.
        let is_dropped = result == DRAGDROP_S_DROP && !turn.is_hung.load(Ordering::Relaxed);
        let is_taken = kinds(effect) != 0 || turn.is_moved();
        return match *lock(&turn.let_go) {
            _ if is_dropped && is_taken => Ended::Taken {
                instead: is_instead,
            },
            Some(let_go) if is_dropped && is_ours(HWND(let_go.window as *mut _)) => Ended::Here,
            _ => Ended::Nowhere,
        };
    }
}

/// What the source and the data know about one `DoDragDrop`.
struct Turn {
    goods: Arc<Goods>,
    is_instead: bool,
    has_file: bool,
    /// The `is_instead` of the next one, once this one no longer offers the right thing.
    next: OnceLock<bool>,
    under: Mutex<Under>,
    let_go: Mutex<Option<LetGo>>,
    /// Whether Shift or Control was down when the button was last seen down, and when that was.
    seen: Mutex<(bool, Instant)>,
    /// Since when `DoDragDrop` knows of it.
    up: OnceLock<Instant>,
    /// `DoDragDrop` has heard that it is to drop or to end, and asks no more.
    is_answered: AtomicBool,
    /// Set by `watch`: the program under the pointer hangs.
    is_hung: AtomicBool,
    is_over: AtomicBool,
    /// Whether what is in the file was asked for after the button was let go.
    is_fetched: AtomicBool,
}

/// How it was when the button was let go.
#[derive(Clone, Copy)]
struct LetGo {
    /// The window under the pointer.
    window: usize,
    at: Instant,
    /// Whether Shift or Control was down.
    is_instead: bool,
}

/// What is known of the window under the pointer.
#[derive(Default)]
struct Under {
    window: usize,
    /// The one before it, whose program hears now that the pointer has left.
    before: usize,
    /// Whether the pointer came there with the button down.
    was_held: bool,
    /// How often its program has said what it would do, and what it said last.
    answers: u32,
    effect: u32,
}

/// Once the button is up `DoDragDrop` can wait for ever for the next message of the mouse. Those go to
/// other programs then, and that of the release gets lost while a slow program answers. So this looks
/// at the button itself.
///
/// It looks at the keys too. `DoDragDrop` hears of nothing while the program under the pointer answers,
/// and then of the keys before the button. So a key that changed after the release seems to have
/// changed before it. Explorer takes that long with the first drag after the start.
///
/// It also gives up a program that hangs, or the drag would last for as long as that. A program that only
/// takes long, or asks something as Explorer does, does not count as one.
fn watch(turn: &Arc<Turn>) {
    let turn = Arc::clone(turn);
    // SAFETY: plain query.
    let thread = unsafe { GetCurrentThreadId() };
    // Without it the drag is as it would be for any program.
    let _ = spawn("drag-watch", move || {
        // A busy computer must not make it miss the moment of the release.
        // SAFETY: takes no pointer.
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
        while !turn.is_over.load(Ordering::Relaxed) {
            let is_button_down = turn.look();
            if !is_button_down && is_let_go() {
                let is_late = turn.let_go().at.elapsed() > LATE;
                if is_late && !turn.is_answered.load(Ordering::Relaxed) {
                    move_by_nothing(thread);
                }
                if turn.hangs() {
                    turn.is_hung.store(true, Ordering::Relaxed);
                    // SAFETY: takes no pointer. Without such a call it only fails.
                    let _ = unsafe { CoCancelCall(thread, 0) };
                }
            } else if turn.up.get().is_none() {
                *lock(&turn.let_go) = None;
            }
            thread::sleep(if is_button_down { LOOK } else { LATE / 2 });
        }
    });
}

/// The system says of every key that it is up while a program with more rights is in front, and while
/// it shows another desktop, as when it asks for a password. There it does not tell the pointer either.
fn is_let_go() -> bool {
    // SAFETY: takes nothing.
    let front = unsafe { GetForegroundWindow() };
    let is_hidden = || !front.is_invalid() && is_elevated_relative_to_us(front);
    // SAFETY: the point outlives the call.
    let is_here = || unsafe { GetCursorPos(&mut POINT::default()) }.is_ok();
    !is_down(VK_LBUTTON) && !is_down(VK_RBUTTON) && is_here() && !is_hidden()
}

/// Tells the thread that the pointer is where it is, with the button up.
fn move_by_nothing(thread: u32) {
    let point = |at: POINT| LPARAM((at.y << 16 | at.x & 0xffff) as isize);
    let mut keys = 0;
    for (key, flag) in [(VK_SHIFT, MK_SHIFT), (VK_CONTROL, MK_CONTROL)] {
        keys |= if is_down(key) { flag.0 } else { 0 };
    }
    let keys = WPARAM(keys as usize);
    let mut at = POINT::default();
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: the point and the size are set and outlive the calls. A thread or a window that is gone
    // only makes them fail.
    unsafe {
        let _ = GetCursorPos(&mut at);
        // There is not always a window that has the mouse.
        let _ = PostThreadMessageW(thread, WM_MOUSEMOVE, keys, point(at));
        let _ = GetGUIThreadInfo(thread, &mut info);
        if !info.hwndCapture.is_invalid() {
            let _ = ScreenToClient(info.hwndCapture, &mut at);
            let _ = PostMessageW(Some(info.hwndCapture), WM_MOUSEMOVE, keys, point(at));
        }
    }
}

/// Whether what Shift and Control give is wanted.
fn is_instead_down() -> bool {
    is_down(VK_SHIFT) || is_down(VK_CONTROL)
}

/// Whether the key or button is down as far as the messages of this thread have said.
fn is_held(key: VIRTUAL_KEY) -> bool {
    // SAFETY: plain query.
    unsafe { GetKeyState(key.0.into()) < 0 }
}

fn window_at_pointer() -> HWND {
    let mut at = POINT::default();
    // SAFETY: `at` outlives the call. Without a pointer it stays in the corner.
    unsafe {
        let _ = GetCursorPos(&mut at);
        WindowFromPoint(at)
    }
}

fn is_ours(window: HWND) -> bool {
    let mut process = 0;
    // SAFETY: a stale window is allowed, and the number outlives the call.
    unsafe {
        GetWindowThreadProcessId(window, Some(&mut process));
        process == GetCurrentProcessId()
    }
}

/// Whether Explorer shows a folder there: in a window of its own, on the desktop, or where another
/// program asks for a file.
fn is_folder(window: HWND) -> bool {
    // SAFETY: plain query, and a stale window is allowed.
    let parent = |window: &HWND| Some(unsafe { GetAncestor(*window, GA_PARENT) });
    iter::successors(Some(window), parent)
        .take_while(|window| !window.is_invalid())
        .take(100)
        .any(|window| {
            let class = class_name(window);
            is_shell_class(&class) || ["CabinetWClass", "SHELLDLL_DefView"].contains(&&*class)
        })
}

/// The effect without the sign that the target scrolls.
fn kinds(effect: DROPEFFECT) -> u32 {
    effect.0 & (DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK).0
}

struct Button(Arc<Turn>);

implement_decl! {
    impl Button as Button_Impl: [IDropSource]
}

impl IDropSource_Impl for Button_Impl {
    fn QueryContinueDrag(&self, escaped: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        let turn = &self.0;
        let answer = match escaped.as_bool() {
            true => DRAGDROP_S_CANCEL,
            false => turn.answer(keys),
        };
        turn.is_answered.store(answer != S_OK, Ordering::Relaxed);
        answer
    }

    fn GiveFeedback(&self, effect: DROPEFFECT) -> HRESULT {
        let mut under = lock(&self.0.under);
        under.answers += 1;
        under.effect = kinds(effect);
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

impl Turn {
    fn new(goods: &Arc<Goods>, is_instead: bool, let_go: Option<LetGo>) -> Turn {
        Turn {
            goods: Arc::clone(goods),
            is_instead,
            has_file: goods.becomes_file_in(window_at_pointer()),
            next: OnceLock::new(),
            under: Mutex::default(),
            let_go: Mutex::new(let_go),
            seen: Mutex::new((is_instead, Instant::now())),
            up: OnceLock::new(),
            is_answered: AtomicBool::new(false),
            is_hung: AtomicBool::new(false),
            is_over: AtomicBool::new(false),
            is_fetched: AtomicBool::new(false),
        }
    }

    fn answer(&self, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if self.is_hung.load(Ordering::Relaxed) {
            return DRAGDROP_S_CANCEL;
        }
        let window = window_at_pointer();
        let is_late = lock(&self.let_go).is_some_and(|let_go| let_go.at.elapsed() > PATIENCE);
        let is_held = keys.contains(MK_LBUTTON) && self.up.get().is_none() && !is_late;
        if !is_held {
            self.up.get_or_init(Instant::now);
            if root(HWND(self.let_go().window as *mut _)) != root(window) {
                return DRAGDROP_S_CANCEL;
            }
        }
        let is_instead = match is_held && !is_let_go() {
            true => keys.0 & (MK_SHIFT | MK_CONTROL).0 != 0,
            false => self.let_go().is_instead,
        };
        if is_instead != self.is_instead || self.goods.becomes_file_in(window) != self.has_file {
            let _ = self.next.set(is_instead);
            return DRAGDROP_S_CANCEL;
        }
        let mut under = lock(&self.under);
        if under.window != window.0 as usize {
            *under = Under {
                window: window.0 as usize,
                before: under.window,
                ..Default::default()
            };
        }
        if is_held {
            under.was_held = true;
            return S_OK;
        }
        let waits = self.up.get().map_or(Duration::ZERO, Instant::elapsed);
        // When the pointer comes, Explorer sends back all that we allow. It says what it wants only
        // when it is asked again, and a drop before that may count as taken although it is not.
        if under.answers == 1 && under.effect != 0 {
            return match waits > LIMIT {
                true => DRAGDROP_S_CANCEL,
                false => S_OK,
            };
        }
        if under.was_held || under.effect != 0 || is_ours(window) || waits > PATIENCE {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    fn hangs(&self) -> bool {
        let under = lock(&self.under);
        // SAFETY: plain query, and a stale window is allowed.
        let hangs = |window| unsafe { IsHungAppWindow(HWND(window as *mut _)) }.as_bool();
        hangs(under.window) || hangs(under.before)
    }

    /// With Shift Explorer moves the file, and then answers that it did nothing, so that nobody deletes
    /// what it has moved. If the user takes it back, it never fetches what is in the file.
    fn is_moved(&self) -> bool {
        lock(&self.under).effect == DROPEFFECT_MOVE.0 && self.is_fetched.load(Ordering::Relaxed)
    }

    /// Remembers the keys if the button is down, and says whether it is.
    fn look(&self) -> bool {
        // The button comes last, so that the keys are from before the release.
        let is_instead = is_instead_down();
        let is_button_down = is_down(VK_LBUTTON) || is_down(VK_RBUTTON);
        if is_button_down {
            *lock(&self.seen) = (is_instead, Instant::now());
        }
        is_button_down
    }

    fn let_go(&self) -> LetGo {
        let here = || {
            let (was_instead, seen) = *lock(&self.seen);
            LetGo {
                window: window_at_pointer().0 as usize,
                at: Instant::now(),
                // A key that went down since the last look came together with the release.
                is_instead: was_instead || (seen.elapsed() < LOOK * 2 && is_instead_down()),
            }
        };
        *lock(&self.let_go).get_or_insert_with(here)
    }
}

fn root(window: HWND) -> HWND {
    // SAFETY: plain query, and a stale window is allowed.
    unsafe { GetAncestor(window, GA_ROOT) }
}

/// What the formats of a clip become in the system.
struct Goods {
    items: Items,
    picture: Option<Png>,
    /// The file that a text becomes in a folder: its description and what is in it.
    file: Option<(Vec<u8>, Vec<u8>)>,
}

struct Png {
    data: Vec<u8>,
    /// Made when somebody asks for it.
    bitmap: OnceLock<Option<Vec<u8>>>,
}

struct FileIds {
    descriptor: u32,
    contents: u32,
}

fn file_ids() -> &'static FileIds {
    static IDS: OnceLock<FileIds> = OnceLock::new();
    // SAFETY: both names are static.
    let id = |name: PCWSTR| register(&unsafe { name.to_string() }.unwrap_or_default());
    IDS.get_or_init(|| FileIds {
        descriptor: id(CFSTR_FILEDESCRIPTORW),
        contents: id(CFSTR_FILECONTENTS),
    })
}

impl Goods {
    fn new(formats: Vec<Format>, file_name: Option<&str>) -> Result<Goods, Error> {
        let ids = ids()?;
        let (pictures, others): (Vec<_>, Vec<_>) = formats
            .into_iter()
            .partition(|format| format.name == "image/png");
        let mut items = items_for(&others)?;
        // Only the clipboard goes to other devices.
        items.retain(|(id, _)| *id != ids.cloud);
        let picture = pictures.into_iter().next();
        if items.is_empty() && picture.is_none() {
            return Err(Error::Os("nothing to drag".into()));
        }
        let mut goods = Goods {
            items,
            picture: picture.map(|picture| Png {
                data: picture.data,
                bitmap: OnceLock::new(),
            }),
            file: None,
        };
        let text = others
            .into_iter()
            .find(|format| format.name == "text/plain");
        if let (Some(name), Some(text), false) = (file_name, text, goods.has_files()) {
            let description = description(name, text.data.len());
            goods.file = Some((description, text.data));
        }
        Ok(goods)
    }

    fn item(&self, id: u32) -> Option<&[u8]> {
        let mut items = self.items.iter();
        items.find(|item| item.0 == id).map(|item| &*item.1)
    }

    fn has_files(&self) -> bool {
        self.item(CF_HDROP).is_some()
    }

    fn becomes_file_in(&self, window: HWND) -> bool {
        self.file.is_some() && is_folder(window)
    }

    fn bitmap(&self) -> Option<&[u8]> {
        let picture = self.picture.as_ref()?;
        let bitmap = || convert::png_to_dibv5(&picture.data);
        picture.bitmap.get_or_init(bitmap).as_deref()
    }

    /// The system makes the older text and the older bitmap by itself only for the clipboard.
    fn offers(&self, ids: &Ids, has_file: bool) -> Vec<u32> {
        let mut all: Vec<u32> = self.items.iter().map(|item| item.0).collect();
        if all.contains(&CF_UNICODETEXT) {
            all.push(CF_TEXT);
        }
        if self.picture.is_some() {
            all.extend([ids.png, CF_DIBV5, CF_DIB]);
        }
        if has_file {
            all.extend([file_ids().descriptor, file_ids().contents]);
        }
        all
    }

    fn data(&self, ids: &Ids, id: u32) -> Option<Cow<'_, [u8]>> {
        Some(match id {
            CF_TEXT => ansi(self.item(CF_UNICODETEXT)?).into(),
            CF_DIBV5 => self.bitmap()?.into(),
            CF_DIB => older_bitmap(self.bitmap()?).into(),
            id if id == ids.png => (&*self.picture.as_ref()?.data).into(),
            id if id == file_ids().descriptor => (&*self.file.as_ref()?.0).into(),
            id if id == file_ids().contents => (&*self.file.as_ref()?.1).into(),
            id => self.item(id)?.into(),
        })
    }
}

fn description(name: &str, bytes: usize) -> Vec<u8> {
    let mut group = FILEGROUPDESCRIPTORW {
        cItems: 1,
        ..Default::default()
    };
    // `safe_name` leaves room for the ending and the zero.
    let mut file_name = [0; 260];
    let name = format!("{}.txt", safe_name(name));
    for (to, unit) in file_name.iter_mut().zip(name.encode_utf16()) {
        *to = unit;
    }
    group.fgd[0].dwFlags = (FD_UNICODE.0 | FD_FILESIZE.0) as u32;
    group.fgd[0].nFileSizeLow = bytes as u32;
    group.fgd[0].nFileSizeHigh = (bytes as u64 >> 32) as u32;
    group.fgd[0].cFileName = file_name;
    // SAFETY: plain values without any gap between them, which are copied here.
    unsafe {
        let start = (&raw const group).cast::<u8>();
        std::slice::from_raw_parts(start, size_of_val(&group)).to_vec()
    }
}

/// The text in the letters of old programs, with the zero at its end.
fn ansi(utf16: &[u8]) -> Vec<u8> {
    let units: Vec<u16> = utf16
        .as_chunks::<2>()
        .0
        .iter()
        .map(|unit| u16::from_le_bytes(*unit))
        .collect();
    // SAFETY: the slices are valid for the calls and bring their lengths.
    unsafe {
        let len = WideCharToMultiByte(CP_ACP, 0, &units, None, PCSTR::null(), None);
        let mut out = vec![0; len.max(1) as usize];
        WideCharToMultiByte(CP_ACP, 0, &units, Some(&mut out), PCSTR::null(), None);
        out
    }
}

/// For programs that know only the first form of a bitmap, out of the one from `png_to_dibv5`.
fn older_bitmap(newer: &[u8]) -> Vec<u8> {
    const HEADER: usize = 40;
    const NEWER_HEADER: usize = 124;
    let mut out = newer[..HEADER].to_vec();
    out[..4].copy_from_slice(&(HEADER as u32).to_le_bytes());
    // Without masks, since blue, green and red come in the usual order.
    out[16..20].fill(0);
    out.extend_from_slice(&newer[NEWER_HEADER..]);
    out
}

struct Data {
    turn: Arc<Turn>,
    /// What the shell keeps here for the picture at the pointer.
    extras: Mutex<Vec<(u16, Extra)>>,
}

enum Extra {
    Bytes(Vec<u8>),
    Stream(IStream),
}

// SAFETY: the stream comes from the shell in our own process. Other programs reach the object on the
// thread that it was made on. A target on another thread of our own would call it there, but only the
// file dialog has one, and while that is open our window takes no clicks that could begin a drag.
unsafe impl Send for Extra {}

implement_decl! {
    impl Data as Data_Impl: [IDataObject]
}

impl Data {
    fn offers(&self) -> Vec<u32> {
        // Without the ids there are no goods either.
        let turn = &self.turn;
        ids().map_or(Vec::new(), |ids| turn.goods.offers(ids, turn.has_file))
    }

    fn find(&self, wanted: &FORMATETC) -> WinResult<STGMEDIUM> {
        let allows = |kind: TYMED| wanted.tymed & kind.0 as u32 != 0;
        let extras = lock(&self.extras);
        let extra = extras.iter().find(|extra| extra.0 == wanted.cfFormat);
        if let Some((_, extra)) = extra {
            return match extra {
                Extra::Bytes(bytes) if allows(TYMED_HGLOBAL) => in_memory(bytes),
                Extra::Stream(stream) if allows(TYMED_ISTREAM) => Ok(STGMEDIUM {
                    tymed: TYMED_ISTREAM.0 as u32,
                    u: STGMEDIUM_0 {
                        pstm: ManuallyDrop::new(Some(stream.clone())),
                    },
                    pUnkForRelease: ManuallyDrop::new(None),
                }),
                _ => Err(DV_E_FORMATETC.into()),
            };
        }
        drop(extras);
        let id = u32::from(wanted.cfFormat);
        if !self.has(wanted) {
            return Err(DV_E_FORMATETC.into());
        }
        let data = ids().ok().and_then(|ids| self.turn.goods.data(ids, id));
        let medium = in_memory(&data.ok_or(DV_E_FORMATETC)?)?;
        if id == file_ids().contents && self.turn.up.get().is_some() {
            self.turn.is_fetched.store(true, Ordering::Relaxed);
        }
        Ok(medium)
    }

    fn has(&self, wanted: &FORMATETC) -> bool {
        wanted.tymed & TYMED_HGLOBAL.0 as u32 != 0
            && wanted.dwAspect == DVASPECT_CONTENT.0
            && [-1, 0].contains(&wanted.lindex)
            && self.offers().contains(&wanted.cfFormat.into())
    }
}

fn in_memory(bytes: &[u8]) -> WinResult<STGMEDIUM> {
    let global = memory_with(bytes).map_err(|_| E_OUTOFMEMORY)?;
    Ok(STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 { hGlobal: global },
        pUnkForRelease: ManuallyDrop::new(None),
    })
}

fn format_etc(id: u32, kind: TYMED) -> FORMATETC {
    FORMATETC {
        cfFormat: id as u16,
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: kind.0 as u32,
        ..Default::default()
    }
}

impl IDataObject_Impl for Data_Impl {
    fn GetData(&self, wanted: *const FORMATETC) -> WinResult<STGMEDIUM> {
        // SAFETY: the caller passes a format, which outlives the call.
        self.find(unsafe { &*wanted })
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> WinResult<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, wanted: *const FORMATETC) -> HRESULT {
        // SAFETY: as above.
        let wanted = unsafe { &*wanted };
        let is_extra = |extra: &(u16, Extra)| extra.0 == wanted.cfFormat;
        if self.has(wanted) || lock(&self.extras).iter().any(is_extra) {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }

    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, out: *mut FORMATETC) -> HRESULT {
        // SAFETY: the caller passes a place for a format, in which this may not stay unset.
        unsafe { (*out).ptd = std::ptr::null_mut() };
        E_NOTIMPL
    }

    fn SetData(
        &self,
        format: *const FORMATETC,
        medium: *const STGMEDIUM,
        ours: BOOL,
    ) -> WinResult<()> {
        // SAFETY: the caller passes both, and with `ours` it leaves the medium to us once this works.
        unsafe {
            let (format, medium) = (&*format, &*medium);
            let id = format.cfFormat.into();
            // Or a program that the pointer only crosses could change what the next one gets.
            if ids().is_ok_and(|ids| self.turn.goods.offers(ids, true).contains(&id)) {
                return Err(DV_E_FORMATETC.into());
            }
            let extra = if medium.tymed == TYMED_HGLOBAL.0 as u32 {
                let bytes = bytes_in(medium.u.hGlobal, usize::MAX);
                Extra::Bytes(bytes.map_err(|_| E_OUTOFMEMORY)?)
            } else if medium.tymed == TYMED_ISTREAM.0 as u32 {
                Extra::Stream((*medium.u.pstm).clone().ok_or(DV_E_FORMATETC)?)
            } else {
                return Err(E_NOTIMPL.into());
            };
            let mut extras = lock(&self.extras);
            extras.retain(|extra| extra.0 != format.cfFormat);
            extras.push((format.cfFormat, extra));
            if ours.as_bool() {
                ReleaseStgMedium(&mut medium.clone());
            }
        }
        Ok(())
    }

    fn EnumFormatEtc(&self, direction: u32) -> WinResult<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        let offers = self.offers().into_iter();
        let all: Vec<_> = offers.map(|id| format_etc(id, TYMED_HGLOBAL)).collect();
        // SAFETY: the list is copied.
        unsafe { SHCreateStdEnumFmtEtc(&all) }
    }

    fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Ref<IAdviseSink>) -> WinResult<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _: u32) -> WinResult<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> WinResult<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

/// Has the shell draw the picture at the pointer, over windows that show such pictures.
fn hang(picture: &Picture, data: &IDataObject) -> WinResult<()> {
    let (width, height) = (picture.width as i32, picture.height as i32);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // The first row is the upper one.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    // SAFETY: the bitmap has four bytes for each pixel, and no more are written. It is the shell's
    // once that has taken it, and is freed here otherwise.
    unsafe {
        let helper: IDragSourceHelper =
            CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER)?;
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let size = width as usize * height as usize * 4;
        let pixels = std::slice::from_raw_parts_mut(bits.cast::<u8>(), size);
        let (to, from) = (
            pixels.as_chunks_mut::<4>().0,
            picture.rgba.as_chunks::<4>().0,
        );
        for (to, from) in to.iter_mut().zip(from) {
            let shown = |colour: u8| (u16::from(colour) * u16::from(from[3]) / 255) as u8;
            *to = [shown(from[2]), shown(from[1]), shown(from[0]), from[3]];
        }
        let image = SHDRAGIMAGE {
            sizeDragImage: SIZE {
                cx: width,
                cy: height,
            },
            ptOffset: POINT {
                x: picture.pointer.0,
                y: picture.pointer.1,
            },
            hbmpDragImage: bitmap,
            crColorKey: COLORREF(u32::MAX),
        };
        let hung = helper.InitializeFromBitmap(&image, data);
        if hung.is_err() {
            let _ = DeleteObject(bitmap.into());
        }
        hung
    }
}

/// See `Platform::take_drops`. The toolkit takes the target away when it destroys the window.
pub(super) fn take_drops(window: WindowHandle<'_>, on: OnOver) -> Result<(), Error> {
    let window = own_window(window)?;
    use_ole()?;
    // SAFETY: OLE is set up on this thread, to which the window belongs.
    unsafe {
        let target: IDropTarget = Target {
            window,
            on,
            takes: Cell::new(false),
            helper: CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER).ok(),
        }
        .into();
        // Fails if there was none.
        let _ = RevokeDragDrop(window);
        RegisterDragDrop(window, &target)
    }
    .map_err(|e| os_error("cannot take what is dropped on the window", e))
}

struct Target {
    window: HWND,
    on: OnOver,
    /// Whether what is over the window now is something for us.
    takes: Cell<bool>,
    /// Shows the picture at the pointer over our window too.
    helper: Option<IDropTargetHelper>,
}

// SAFETY: OLE calls the target of a window, and lets go of it, only on the thread that registered it.
unsafe impl Send for Target {}
// SAFETY: as above.
unsafe impl Sync for Target {}

implement_decl! {
    impl Target as Target_Impl: [IDropTarget]
}

impl Target {
    /// Nothing but a copy, so that no program deletes what it has given.
    fn effect(&self) -> DROPEFFECT {
        match self.takes.get() {
            true => DROPEFFECT_COPY,
            false => DROPEFFECT_NONE,
        }
    }

    fn tell(&self, over: Over) {
        contained(|| (self.on)(over));
    }

    /// Reads on a thread of its own, since the other program can let us wait. `Over::Dropped` comes
    /// later, when a bitmap has become a PNG, or `Over::Failed` if nothing came of it.
    fn take(&self, data: &IDataObject) -> Result<bool, Error> {
        let ids = ids()?;
        let from = source_app();
        let failed = |e| os_error("cannot take what was dropped", e);
        // SAFETY: the event is new, and nobody else closes it.
        let done = unsafe {
            let event = CreateEventW(None, true, false, PCWSTR::null()).map_err(failed)?;
            OwnedHandle::from_raw_handle(event.0)
        };
        let reading = Arc::new(Reading {
            arrived: Mutex::default(),
            is_private: AtomicBool::new(true),
            stays_here: AtomicBool::new(true),
            is_whole: AtomicBool::new(false),
            is_cancelled: AtomicBool::new(false),
            done,
        });
        let for_thread = Arc::clone(&reading);
        let data = windows::core::AgileReference::new(data).map_err(failed)?;
        spawn("drop-read", move || for_thread.fill(ids, data))?;
        let flags = (COWAIT_DISPATCH_CALLS.0 | COWAIT_DISPATCH_WINDOW_MESSAGES.0) as u32;
        // SAFETY: the event lives as long as `reading`.
        let _ = unsafe {
            let event = HANDLE(reading.done.as_raw_handle());
            CoWaitForMultipleHandles(flags, DEADLINE_MS, &[event])
        };
        reading.is_cancelled.store(true, Ordering::SeqCst);
        let arrived = mem::take(&mut *lock(&reading.arrived));
        let is_enough = match reading.is_whole.load(Ordering::SeqCst) {
            true => !arrived.formats.is_empty(),
            false => arrived.is_enough(&Wanted::All),
        };
        // Without its text a copy is not saved either.
        if !is_enough || arrived.lacks_text() {
            return Ok(false);
        }
        let private = reading.is_private.load(Ordering::SeqCst);
        let stays_here = reading.stays_here.load(Ordering::SeqCst);
        let (send, dropped) = mpsc::channel();
        let on = self.on.clone();
        let window = later(move || {
            on(dropped.try_recv().map_or(Over::Failed, Over::Dropped));
        })?;
        let window = window.0 as usize;
        let spawned = spawn("drop-convert", move || {
            let most = Fields::default().max_bytes;
            // The other program is no longer asked for the older bitmap.
            let older = |_| Err(NoPng::Broken);
            let mut formats = converted(arrived.formats, ids, most, older, &mut Vec::new());
            if !formats.is_empty() {
                formats.extend(stays_here.then(|| Format {
                    name: "win:CanUploadToCloudClipboard".into(),
                    data: vec![0; 4],
                }));
                let _ = send.send(Dropped {
                    formats,
                    private,
                    from,
                });
            }
            post_woke(HWND(window as *mut _));
        });
        if spawned.is_err() {
            post_woke(HWND(window as *mut _));
        }
        Ok(true)
    }
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> Result<(), Error> {
    let spawned = thread::Builder::new().name(name.into()).spawn(work);
    let failed = |e| Error::Os(format!("cannot start {name}: {e}"));
    spawned.map(drop).map_err(failed)
}

/// The app of the thread that drags, which is the one that OLE calls us from.
fn source_app() -> Option<App> {
    // SAFETY: plain queries, and the handle is closed when it goes.
    let process = unsafe {
        let thread = OpenThread(
            THREAD_QUERY_LIMITED_INFORMATION,
            false,
            CoGetCallerTID().ok()?,
        );
        let thread = OwnedHandle::from_raw_handle(thread.ok()?.0);
        GetProcessIdOfThread(HANDLE(thread.as_raw_handle()))
    };
    Some(app_of(process)).filter(|app| app.program.is_some())
}

/// What the thread that reads shares with the one that waits.
struct Reading {
    arrived: Mutex<Arrived>,
    is_private: AtomicBool,
    /// Whether its program keeps it out of the cloud.
    stays_here: AtomicBool,
    is_whole: AtomicBool,
    is_cancelled: AtomicBool,
    done: OwnedHandle,
}

impl Reading {
    fn fill(&self, ids: &Ids, data: windows::core::AgileReference<IDataObject>) {
        // SAFETY: COM is only released if it was set up here, after everything of it is gone.
        unsafe {
            let com = CoInitializeEx(None, COINIT_MULTITHREADED);
            if let Ok(data) = data.resolve() {
                self.read(ids, &data);
            }
            drop(data);
            if com.is_ok() {
                CoUninitialize();
            }
            let _ = SetEvent(HANDLE(self.done.as_raw_handle()));
        }
    }

    fn read(&self, ids: &Ids, data: &IDataObject) {
        let available = formats_of(data);
        let copy = |id, limit| copy_format(data, id, limit);
        self.stays_here
            .store(forbids(&available, ids.cloud, copy), Ordering::SeqCst);
        // It is the last mark. As long as it is not read, what is dropped counts as private.
        self.is_private
            .store(is_private(&available, ids, copy), Ordering::SeqCst);
        let offers = offers(&available, ids);
        let with = Fields::default();
        let cancelled = &self.is_cancelled;
        take(
            ids,
            offers,
            copy,
            &Wanted::All,
            with,
            &self.arrived,
            cancelled,
        );
        self.is_whole.store(true, Ordering::SeqCst);
    }
}

/// Has it one of the marks with which programs keep a copy out of the history?
fn is_private(
    available: &[Available],
    ids: &Ids,
    copy: impl Fn(u32, usize) -> Result<Vec<u8>, NoData>,
) -> bool {
    let has = |id: u32| available.iter().any(|format| format.id == id);
    has(ids.exclude) || has(ids.viewer_ignore) || forbids(available, ids.history, copy)
}

/// Has it this mark, with a zero in it? An unreadable one counts, as on the clipboard.
fn forbids(
    available: &[Available],
    id: u32,
    copy: impl Fn(u32, usize) -> Result<Vec<u8>, NoData>,
) -> bool {
    let allows = |mark: Vec<u8>| mark.first_chunk::<4>().is_some_and(|mark| *mark != [0; 4]);
    available.iter().any(|format| format.id == id) && !copy(id, 64).is_ok_and(allows)
}

/// Without the names, so that `offers` finds only the texts, files and pictures. What else there is
/// in a drag is mostly about the drag itself.
fn formats_of(data: &IDataObject) -> Vec<Available> {
    let mut all = Vec::new();
    // SAFETY: the list and the number outlive the calls, and what comes with a format is ours to free.
    unsafe {
        let Ok(formats) = data.EnumFormatEtc(DATADIR_GET.0 as u32) else {
            return all;
        };
        while all.len() < MAX_FORMATS {
            let (mut next, mut got) = ([FORMATETC::default()], 0);
            if formats.Next(&mut next, Some(&mut got)) != S_OK || got == 0 {
                break;
            }
            CoTaskMemFree(Some(next[0].ptd as *const _));
            all.push(Available {
                id: next[0].cfFormat.into(),
                name: String::new(),
            });
        }
    }
    all
}

fn copy_format(data: &IDataObject, id: u32, limit: usize) -> Result<Vec<u8>, NoData> {
    if limit == 0 {
        return Err(NoData::TooLarge(None));
    }
    // SAFETY: the format outlives the call, and the medium is ours.
    let bytes = unsafe {
        let ask = |kind| data.GetData(&format_etc(id, kind)).ok();
        let medium = ask(TYMED_HGLOBAL).or_else(|| ask(TYMED_ISTREAM));
        bytes_of_medium(medium.ok_or(NoData::Missing)?, limit)?
    };
    (!bytes.is_empty()).then_some(bytes).ok_or(NoData::Missing)
}

/// # Safety
/// The medium has to be a whole one, and nobody else releases it.
unsafe fn bytes_of_medium(mut medium: STGMEDIUM, limit: usize) -> Result<Vec<u8>, NoData> {
    // SAFETY: the tag says which part of the union counts.
    unsafe {
        let bytes = if medium.tymed == TYMED_HGLOBAL.0 as u32 {
            bytes_in(medium.u.hGlobal, limit)
        } else if medium.tymed == TYMED_ISTREAM.0 as u32 {
            let stream = medium.u.pstm.as_ref().ok_or(NoData::Missing);
            stream.and_then(|stream| bytes_of_stream(stream, limit))
        } else {
            // Nobody asked for it, and to release a file would delete it.
            return Err(NoData::Missing);
        };
        ReleaseStgMedium(&mut medium);
        bytes
    }
}

fn bytes_of_stream(stream: &IStream, limit: usize) -> Result<Vec<u8>, NoData> {
    let mut bytes = Vec::new();
    let mut part = vec![0; 1 << 20];
    // SAFETY: the part has as many bytes as is said, and outlives the calls.
    unsafe {
        let _ = stream.Seek(0, STREAM_SEEK_SET, None);
        loop {
            let mut got = 0;
            let read = stream.Read(part.as_mut_ptr().cast(), part.len() as u32, Some(&mut got));
            if read.is_err() {
                return Err(NoData::Missing);
            }
            if got == 0 {
                return Ok(bytes);
            }
            bytes.extend_from_slice(&part[..got as usize]);
            if bytes.len() > limit {
                return Err(NoData::TooLarge(None));
            }
        }
    }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        at: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        // SAFETY: the caller passes what it allows, and takes our answer from there.
        let allowed = unsafe { *effect };
        // Not our own clips.
        let is_foreign = !DRAGS.get() && allowed.contains(DROPEFFECT_COPY);
        let is_for_us =
            |data: &IDataObject| ids().is_ok_and(|ids| !offers(&formats_of(data), ids).is_empty());
        self.takes
            .set(is_foreign && data.as_ref().is_some_and(is_for_us));
        // SAFETY: as above, and the point outlives the call.
        unsafe {
            *effect = self.effect();
            if let Some(helper) = &self.helper {
                let _ = helper.DragEnter(self.window, data.as_ref(), &point(at), *effect);
            }
        }
        if self.takes.get() {
            self.tell(Over::Comes);
        }
        Ok(())
    }

    fn DragOver(
        &self,
        _: MODIFIERKEYS_FLAGS,
        at: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        // SAFETY: as above.
        unsafe {
            *effect = self.effect();
            if let Some(helper) = &self.helper {
                let _ = helper.DragOver(&point(at), *effect);
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> WinResult<()> {
        if let Some(helper) = &self.helper {
            // SAFETY: takes nothing.
            let _ = unsafe { helper.DragLeave() };
        }
        if self.takes.replace(false) {
            self.tell(Over::Gone);
        }
        Ok(())
    }

    fn Drop(
        &self,
        data: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        at: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        // The window, and with it this target, can go while `take` waits.
        let _until_the_end = self.to_object();
        // SAFETY: as above.
        unsafe {
            *effect = self.effect();
            if let Some(helper) = &self.helper {
                let _ = helper.Drop(data.as_ref(), &point(at), *effect);
            }
        }
        if self.takes.replace(false) {
            self.tell(Over::Gone);
            let is_taken = data
                .as_ref()
                .is_some_and(|data| self.take(data).unwrap_or(false));
            if !is_taken {
                // SAFETY: as above.
                unsafe { *effect = DROPEFFECT_NONE };
                self.tell(Over::Failed);
            }
        }
        Ok(())
    }
}

fn point(at: &POINTL) -> POINT {
    POINT { x: at.x, y: at.y }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::TYMED_FILE;
    use windows::Win32::UI::Shell::SHStrDupW;
    use windows::core::HSTRING;

    #[test]
    fn a_file_that_nobody_asked_for_is_not_deleted() {
        let file = tempfile::NamedTempFile::new().unwrap();
        // SAFETY: the medium owns the copy of the name, as one from another program would.
        let bytes = unsafe {
            let name = SHStrDupW(&HSTRING::from(file.path())).unwrap();
            let medium = STGMEDIUM {
                tymed: TYMED_FILE.0 as u32,
                u: STGMEDIUM_0 { lpszFileName: name },
                pUnkForRelease: ManuallyDrop::new(None),
            };
            bytes_of_medium(medium, 100)
        };
        assert!(bytes.is_err());
        assert!(file.path().exists());
    }

    #[test]
    fn a_program_adds_to_what_is_dragged_and_changes_nothing() {
        let text = Format {
            name: "text/plain".into(),
            data: b"ours".into(),
        };
        let goods = Arc::new(Goods::new(vec![text], None).unwrap());
        let data: IDataObject = Data {
            turn: Arc::new(Turn::new(&goods, false, None)),
            extras: Mutex::default(),
        }
        .into();
        let set = |id| {
            let mut medium = in_memory(b"theirs\0\0").unwrap();
            // SAFETY: both outlive the call, and it leaves the medium to us.
            unsafe {
                let set = data.SetData(&format_etc(id, TYMED_HGLOBAL), &medium, false);
                ReleaseStgMedium(&mut medium);
                set
            }
        };
        assert!(set(CF_UNICODETEXT).is_err());
        assert!(set(CF_TEXT).is_err());
        let starts = |id, with: &[u8]| {
            copy_format(&data, id, 100).is_ok_and(|bytes| bytes.starts_with(with))
        };
        assert!(starts(CF_UNICODETEXT, b"o\0u\0r\0s\0\0\0"));

        let theirs = register("Hoardling Test");
        set(theirs).unwrap();
        assert!(starts(theirs, b"theirs"));
    }
}
