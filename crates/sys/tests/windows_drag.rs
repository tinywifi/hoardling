//! Drags with the real mouse, between a window of ours and those of other programs. Some of these are
//! this program, started once more.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
#[path = "windows_drag/hand.rs"]
mod hand;

#[cfg(windows)]
fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("editor") => others::editor(),
        Some("stand-in") => others::stand_in(0, false),
        Some("slow") => others::stand_in(120, false),
        Some("hangs") => others::stand_in(20_000, false),
        Some("undecided") => others::stand_in(800, true),
        Some("bare") => others::bare(),
        Some(needs) if needs.parse::<u64>().is_ok() => {
            others::stand_in(needs.parse().unwrap(), false);
        }
        _ => system::tests(),
    }
}

/// The programs that something is dropped on.
#[cfg(windows)]
mod others {
    use crate::hand::{open, rest};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINTL, WPARAM};
    use windows::Win32::System::Com::{
        DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IDataObject, TYMED_HGLOBAL,
    };
    use windows::Win32::System::DataExchange::GetClipboardFormatNameW;
    use windows::Win32::System::LibraryLoader::LoadLibraryW;
    use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
    use windows::Win32::System::Ole::{
        DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_MOVE, DROPEFFECT_NONE, IDropTarget,
        IDropTarget_Impl, OleInitialize, RegisterDragDrop, ReleaseStgMedium,
    };
    use windows::Win32::System::SystemServices::{MK_SHIFT, MODIFIERKEYS_FLAGS};
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{PCWSTR, Ref, Result, implement_decl, w};

    unsafe extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        // SAFETY: passes on what the system sent.
        unsafe { DefWindowProcW(h, m, w, l) }
    }

    fn window() -> HWND {
        // SAFETY: takes no pointer.
        unsafe { OleInitialize(None) }.unwrap();
        open(w!("HoardlingDragOther"), plain, (500, 60))
    }

    fn run(window: HWND) {
        println!("{}", window.0 as isize);
        let mut msg = MSG::default();
        // SAFETY: `msg` outlives the calls.
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    /// Takes nothing.
    pub fn bare() {
        run(window());
    }

    /// The field in which many programs edit text.
    pub fn editor() {
        let parent = window();
        // SAFETY: the strings are static, and the library stays loaded.
        let field = unsafe {
            LoadLibraryW(w!("Msftedit.dll")).unwrap();
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("RICHEDIT50W"),
                PCWSTR::null(),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_MULTILINE as u32),
                0,
                0,
                300,
                300,
                Some(parent),
                None,
                None,
                None,
            )
            .unwrap()
        };
        run(field);
    }

    /// Says what it is offered and what it gets. As many programs do, it moves with Shift and copies
    /// otherwise, and takes nothing if that is not allowed. It needs so many milliseconds each time.
    /// An undecided one refuses everything, but as Explorer does it says so only when it is asked again.
    pub fn stand_in(needs: u64, is_undecided: bool) {
        let window = window();
        let target: IDropTarget = StandIn {
            needs,
            is_undecided,
        }
        .into();
        // SAFETY: OLE is set up on this thread, to which the window belongs.
        unsafe { RegisterDragDrop(window, &target) }.unwrap();
        run(window);
    }

    struct StandIn {
        needs: u64,
        is_undecided: bool,
    }

    implement_decl! {
        impl StandIn as StandIn_Impl: [IDropTarget]
    }

    fn answer(allowed: DROPEFFECT, keys: MODIFIERKEYS_FLAGS) -> DROPEFFECT {
        let wanted = match keys.contains(MK_SHIFT) {
            true => DROPEFFECT_MOVE,
            false => DROPEFFECT_COPY,
        };
        match allowed.contains(wanted) {
            true => wanted,
            false => DROPEFFECT_NONE,
        }
    }

    fn names(data: &IDataObject) -> String {
        let mut names = Vec::new();
        // SAFETY: the list and the numbers outlive the calls.
        unsafe {
            let list = data.EnumFormatEtc(DATADIR_GET.0 as u32).unwrap();
            loop {
                let (mut next, mut got) = ([FORMATETC::default()], 0);
                let _ = list.Next(&mut next, Some(&mut got));
                if got == 0 {
                    break;
                }
                let mut name = [0; 100];
                let id = next[0].cfFormat;
                let len = GetClipboardFormatNameW(id.into(), &mut name);
                names.push(match len {
                    0 => id.to_string(),
                    _ => String::from_utf16_lossy(&name[..len as usize]),
                });
            }
        }
        names.join(",")
    }

    fn content(data: &IDataObject) -> String {
        let format = |id| FORMATETC {
            cfFormat: id,
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
            ..Default::default()
        };
        // SAFETY: the media are ours until they are released. A file list has a first file, and a text
        // ends with a zero.
        unsafe {
            if let Ok(mut files) = data.GetData(&format(15)) {
                let mut path = [0; 500];
                let len = DragQueryFileW(HDROP(files.u.hGlobal.0), 0, Some(&mut path));
                ReleaseStgMedium(&mut files);
                return format!("file={}", String::from_utf16_lossy(&path[..len as usize]));
            }
            let Ok(mut text) = data.GetData(&format(13)) else {
                return "nothing".into();
            };
            let start = GlobalLock(text.u.hGlobal);
            let read = PCWSTR(start.cast()).to_string().unwrap();
            let _ = GlobalUnlock(text.u.hGlobal);
            ReleaseStgMedium(&mut text);
            format!("text={read}")
        }
    }

    impl IDropTarget_Impl for StandIn_Impl {
        fn DragEnter(
            &self,
            data: Ref<IDataObject>,
            keys: MODIFIERKEYS_FLAGS,
            _: &POINTL,
            effect: *mut DROPEFFECT,
        ) -> Result<()> {
            // SAFETY: the system passes a place for the effect.
            let effect = unsafe { &mut *effect };
            println!("enter allowed={} {}", effect.0, names(data.ok()?));
            rest(self.needs);
            if !self.is_undecided {
                *effect = answer(*effect, keys);
            }
            Ok(())
        }

        fn DragOver(
            &self,
            keys: MODIFIERKEYS_FLAGS,
            _: &POINTL,
            effect: *mut DROPEFFECT,
        ) -> Result<()> {
            // SAFETY: as above.
            let effect = unsafe { &mut *effect };
            rest(self.needs);
            *effect = match self.is_undecided {
                true => DROPEFFECT_NONE,
                false => answer(*effect, keys),
            };
            Ok(())
        }

        fn DragLeave(&self) -> Result<()> {
            println!("leave");
            rest(self.needs);
            Ok(())
        }

        fn Drop(
            &self,
            data: Ref<IDataObject>,
            keys: MODIFIERKEYS_FLAGS,
            _: &POINTL,
            effect: *mut DROPEFFECT,
        ) -> Result<()> {
            // SAFETY: as above.
            let effect = unsafe { &mut *effect };
            if !self.is_undecided {
                *effect = answer(*effect, keys);
            }
            println!("drop effect={} {}", effect.0, content(data.ok()?));
            Ok(())
        }
    }
}

#[cfg(windows)]
mod system {
    use crate::hand::*;
    use hoardling_core::Format;
    use hoardling_sys::drag::{Dropped, Ended, Load, Over, Picture};
    use hoardling_sys::window::raise;
    use std::fs;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::path::{Path, PathBuf};
    use std::process::{Command, exit};
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};
    use tempfile::TempDir;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_ESCAPE, VK_F9, VK_LBUTTON, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, PostMessageW, SW_HIDE, SW_SHOWNOACTIVATE, SetForegroundWindow,
        ShowWindow, WM_CLOSE,
    };

    const TAKEN: Ended = Ended::Taken { instead: false };
    const INSTEAD: Ended = Ended::Taken { instead: true };

    type Test<'a> = (&'a str, &'a dyn Fn(&Ours));

    pub fn tests() {
        // A drag that never ends would keep the button, and this program, for ever.
        give_up_after(150_000);
        // SAFETY: plain query.
        let copies = || unsafe { GetClipboardSequenceNumber() };
        let before = copies();
        let ours = Ours::open();
        ours.listen();
        let tests: [Test; 20] = [
            // The first one, since what it does to OLE could show in the others.
            (
                "a_target_that_hangs_does_not_keep_the_drag",
                &a_target_that_hangs_does_not_keep_the_drag,
            ),
            ("an_editor_gets_the_clip", &an_editor_gets_the_clip),
            (
                "keys_that_change_on_the_way_count",
                &keys_that_change_on_the_way_count,
            ),
            ("a_file_can_only_be_copied", &a_file_can_only_be_copied),
            (
                "a_picture_with_a_file_is_offered_whole",
                &a_picture_with_a_file_is_offered_whole,
            ),
            ("a_folder_gets_the_file", &a_folder_gets_the_file),
            (
                "a_folder_makes_a_file_of_a_text",
                &a_folder_makes_a_file_of_a_text,
            ),
            ("nobody_takes_it", &nobody_takes_it),
            (
                "a_drag_after_the_button_is_up_ends_at_once",
                &a_drag_after_the_button_is_up_ends_at_once,
            ),
            (
                "our_own_window_takes_nothing",
                &our_own_window_takes_nothing,
            ),
            (
                "our_window_goes_on_during_a_drag",
                &our_window_goes_on_during_a_drag,
            ),
            ("what_others_drag_comes_in", &what_others_drag_comes_in),
            (
                "the_hotkey_during_a_foreign_drag",
                &the_hotkey_during_a_foreign_drag,
            ),
            (
                "a_program_that_hangs_does_not_stop_us",
                &a_program_that_hangs_does_not_stop_us,
            ),
            (
                "a_slow_program_gets_what_is_let_go_of",
                &a_slow_program_gets_what_is_let_go_of,
            ),
            (
                "a_key_after_the_button_is_up_does_not_count",
                &a_key_after_the_button_is_up_does_not_count,
            ),
            (
                "what_is_refused_late_is_not_taken",
                &what_is_refused_late_is_not_taken,
            ),
            (
                "another_window_comes_to_the_front",
                &another_window_comes_to_the_front,
            ),
            (
                "another_desktop_is_no_release",
                &another_desktop_is_no_release,
            ),
            // The last one, since this thread never hears that the button is up.
            (
                "a_release_that_nobody_tells_us_ends_the_drag",
                &a_release_that_nobody_tells_us_ends_the_drag,
            ),
        ];
        let mut failed = false;
        for (name, test) in tests {
            let started = Instant::now();
            let passed = catch_unwind(AssertUnwindSafe(|| test(&ours))).is_ok();
            drop(Released);
            let said = if passed { "ok" } else { "FAILED" };
            println!(
                "test {name} ... {said} ({} ms)",
                started.elapsed().as_millis()
            );
            failed |= !passed;
            overs();
        }
        drop(ours);
        for key in [VK_LBUTTON, VK_SHIFT, VK_CONTROL, VK_ESCAPE] {
            // SAFETY: plain query.
            assert!(
                unsafe { GetAsyncKeyState(key.0.into()) } >= 0,
                "{key:?} is held"
            );
        }
        assert_eq!(copies(), before, "the clipboard was touched");
        exit(failed.into());
    }

    fn other(kind: &str) -> Other {
        Other::start(Command::new(std::env::current_exe().unwrap()).arg(kind))
    }

    /// A file, and a clip of it.
    fn a_file(dir: &Path) -> (PathBuf, Format) {
        let path = dir.join("a file.txt");
        fs::write(&path, "in the file").unwrap();
        let uri = path
            .to_str()
            .unwrap()
            .replace('\\', "/")
            .replace(' ', "%20");
        (path, format("text/uri-list", &format!("file:///{uri}")))
    }

    fn a_picture() -> Picture {
        Picture {
            width: 40,
            height: 20,
            rgba: [200, 30, 30, 200].repeat(800),
            pointer: (5, 5),
        }
    }

    fn there_and_let_go() {
        go(THERE);
        let_go();
    }

    fn an_editor_gets_the_clip(ours: &Ours) {
        let editor = other("editor");
        let clip = || {
            let rich = format("text/rtf", r"{\rtf1 [rich]}");
            load(vec![text("[plain]"), rich], "[alone]")
        };
        assert_eq!(ours.drag(clip(), there_and_let_go), TAKEN);
        rest(200);
        let got = content_of(editor.window);
        println!("  without a key: {got:?}");
        assert!(got.contains("[rich]") || got.contains("[plain]"), "{got:?}");
        assert!(!got.contains("[alone]"), "{got:?}");

        for (times, held) in [(1, VK_SHIFT), (2, VK_CONTROL)] {
            let ended = ours.drag(clip(), move || {
                key(held, true);
                there_and_let_go();
                rest(100);
            });
            assert_eq!(ended, INSTEAD, "{held:?}");
            rest(200);
            let got = content_of(editor.window);
            println!("  with {held:?}: {got:?}");
            assert_eq!(got.matches("[alone]").count(), times, "{held:?}: {got:?}");
        }
    }

    /// What the stand-in was offered and got, in the order in which it happened.
    fn log(other: &Other) -> Vec<String> {
        let said = other.said();
        said.iter().for_each(|line| println!("  {line}"));
        said
    }

    fn keys_that_change_on_the_way_count(ours: &Ours) {
        let target = other("stand-in");
        let clip = || {
            load(
                vec![text("whole"), format("text/html", "<b>whole</b>")],
                "alone",
            )
        };

        let ended = ours.drag(clip(), || {
            go(THERE);
            key(VK_SHIFT, true);
            rest(200);
            let_go();
            rest(100);
        });
        assert_eq!(ended, INSTEAD);
        let said = log(&target);
        assert_eq!(said.last().unwrap(), "drop effect=2 text=alone");
        assert!(said[0].contains("HTML Format"), "{said:?}");
        let second = said.iter().rfind(|line| line.starts_with("enter")).unwrap();
        assert!(!second.contains("HTML Format"), "{said:?}");

        let ended = ours.drag(clip(), || {
            key(VK_CONTROL, true);
            go(THERE);
            key(VK_CONTROL, false);
            rest(200);
            let_go();
        });
        assert_eq!(ended, TAKEN);
        assert_eq!(log(&target).last().unwrap(), "drop effect=1 text=whole");

        // The key and the button in the same moment. Whichever counts, both sides say the same.
        for (held, down) in [
            (VK_SHIFT, true),
            (VK_SHIFT, false),
            (VK_CONTROL, true),
            (VK_CONTROL, false),
        ] {
            let ended = ours.drag(clip(), move || {
                if !down {
                    key(held, true);
                }
                go(THERE);
                key(held, down);
                let_go();
                rest(100);
            });
            println!("  {held:?} down {down} in the same moment: {ended:?}");
            let said = log(&target);
            match ended {
                TAKEN => assert!(said.last().unwrap().ends_with("text=whole"), "{said:?}"),
                INSTEAD => assert!(said.last().unwrap().ends_with("text=alone"), "{said:?}"),
                _ => panic!("it was lost"),
            }
        }

        let ended = ours.drag(clip(), || {
            jump(THERE);
            let_go();
        });
        assert_eq!(ended, TAKEN);
        assert_eq!(log(&target).last().unwrap(), "drop effect=1 text=whole");
    }

    fn a_file_can_only_be_copied(ours: &Ours) {
        let target = other("stand-in");
        let dir = tempfile::tempdir().unwrap();
        let (path, file) = a_file(dir.path());
        let clip = || load(vec![file.clone(), text("a file")], "the path");

        assert_eq!(ours.drag(clip(), there_and_let_go), TAKEN);
        let said = log(&target);
        assert_eq!(said[0], "enter allowed=1 15,13,1");
        assert!(said[1].starts_with("drop effect=1 file="), "{said:?}");
        assert!(said[1].ends_with(r"\a file.txt"), "{said:?}");
        assert!(path.exists());

        let ended = ours.drag(clip(), || {
            go(THERE);
            key(VK_SHIFT, true);
            rest(200);
            let_go();
            rest(100);
        });
        assert_eq!(ended, INSTEAD);
        let said = log(&target);
        assert_eq!(said.last().unwrap(), "drop effect=2 text=the path");
        for line in said.iter().filter(|line| line.starts_with("enter")) {
            let has_file = line.contains(" 15,");
            assert_eq!(line.starts_with("enter allowed=1 "), has_file, "{said:?}");
        }
        assert!(path.exists());
    }

    fn a_picture_with_a_file_is_offered_whole(ours: &Ours) {
        let target = other("stand-in");
        let dir = tempfile::tempdir().unwrap();
        let (path, file) = a_file(dir.path());
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[1, 2, 3, 255]).unwrap();
        writer.finish().unwrap();
        let picture = Format {
            name: "image/png".into(),
            data: png,
        };
        let clip = Load {
            picture: Some(a_picture()),
            file_name: Some("never offered here".into()),
            ..load(vec![picture, file], "the path")
        };
        assert_eq!(ours.drag(clip, there_and_let_go), TAKEN);
        assert_eq!(log(&target)[0], "enter allowed=1 15,PNG,17,8");
        assert!(path.exists());

        // A text could be taken for an attachment.
        let clip = Load {
            file_name: Some("never offered here".into()),
            ..load(vec![text("a text")], "a text")
        };
        assert_eq!(ours.drag(clip, there_and_let_go), TAKEN);
        assert_eq!(log(&target)[0], "enter allowed=7 13,1");
    }

    /// A new folder in a window of Explorer.
    struct Folder {
        dir: TempDir,
        window: windows::Win32::Foundation::HWND,
        place: Place,
    }

    impl Folder {
        fn open() -> Folder {
            let started_at = Instant::now();
            let dir = tempfile::Builder::new()
                .prefix("hoardling-drag-")
                .tempdir()
                .unwrap();
            let name = dir
                .path()
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .to_string();
            let started = Command::new("explorer.exe").arg(dir.path()).spawn();
            // It hands over to the one that runs, unless there is none.
            thread::spawn(move || started.unwrap().wait());
            let window = || {
                find(None, |window| {
                    class_of(window) == "CabinetWClass" && content_of(window).contains(&name)
                })
            };
            assert!(
                pump_until(20, || window().is_some()),
                "Explorer shows no folder"
            );
            let window = window().unwrap();
            let view = || {
                find(Some(window), |window| {
                    class_of(window) == "SHELLDLL_DefView"
                })
            };
            assert!(
                pump_until(10, || view().is_some()),
                "Explorer shows no files"
            );
            put_there(window);
            let place = middle_of(view().unwrap());
            println!("  open after {} ms", started_at.elapsed().as_millis());
            Folder { dir, window, place }
        }

        /// The files in it, once there are so many or a few seconds are over.
        fn files(&self, many: usize) -> Vec<(String, String)> {
            let files = || {
                let all = fs::read_dir(self.dir.path()).unwrap().map(Result::unwrap);
                let read = |file: fs::DirEntry| {
                    let content = fs::read_to_string(file.path()).unwrap_or_default();
                    (file.file_name().into_string().unwrap(), content)
                };
                let mut all: Vec<_> = all.map(read).collect();
                all.sort();
                all
            };
            let started_at = Instant::now();
            pump_until(5, || files().len() >= many);
            println!("  waited {} ms", started_at.elapsed().as_millis());
            pump(300);
            println!("  in the folder: {:?}", files());
            files()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            // SAFETY: a window that is gone only makes the call fail.
            let _ = unsafe { PostMessageW(Some(self.window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            rest(300);
        }
    }

    fn a_folder_gets_the_file(ours: &Ours) {
        let folder = Folder::open();
        let dir = tempfile::tempdir().unwrap();
        let (path, file) = a_file(dir.path());
        let place = folder.place;
        let copied = vec![("a file.txt".to_string(), "in the file".to_string())];

        // The path is no file, so the folder refuses it, and nothing is moved.
        let ended = ours.drag(load(vec![file.clone()], "the path"), move || {
            key(VK_SHIFT, true);
            go(place);
            let_go();
            rest(100);
        });
        assert_eq!(ended, Ended::Nowhere);
        // With the key at the end it begins anew, with the button up over something that refuses.
        let ended = ours.drag(load(vec![text("a text")], "a text"), move || {
            go(place);
            key(VK_SHIFT, true);
            let_go();
            rest(100);
        });
        // It was once called taken, by something that nobody saw.
        let there = || (class_at(place), folder.files(0));
        assert_eq!(ended, Ended::Nowhere, "{:?}", there());
        assert!(folder.files(0).is_empty());
        assert!(path.exists());

        let ended = ours.drag(load(vec![file], "the path"), move || {
            go(place);
            rest(300);
            let_go();
        });
        assert_eq!(ended, TAKEN);
        assert_eq!(folder.files(1), copied);
        assert!(path.exists());
    }

    fn a_folder_makes_a_file_of_a_text(ours: &Ours) {
        let folder = Folder::open();
        let place = folder.place;
        let clip = |name: &str| Load {
            file_name: Some(name.into()),
            picture: Some(a_picture()),
            ..load(vec![text("Grüße 🦀\n")], "alone")
        };
        let slow = ours.drag(clip("what: now? "), move || {
            go(place);
            rest(300);
            let_go();
        });
        // The button goes up in the moment in which the pointer comes.
        let quick = ours.drag(clip("quick"), move || {
            go((HERE.0 + 60, HERE.1 + 60));
            jump(place);
            let_go();
        });
        let at_once = ours.drag(clip("at once"), move || {
            jump(place);
            let_go();
        });
        let instead = ours.drag(clip("instead"), move || {
            key(VK_SHIFT, true);
            go((HERE.0 + 60, HERE.1 + 60));
            jump(place);
            let_go();
            rest(100);
        });
        let shift_let_go = ours.drag(clip("shift let go"), move || {
            key(VK_SHIFT, true);
            go(place);
            key(VK_SHIFT, false);
            let_go();
        });
        let ended = [slow, quick, at_once, instead, shift_let_go];
        println!("  {ended:?}");
        let files = folder.files(5);
        let whole = "Grüße 🦀\n";
        assert_eq!(ended[..4], [TAKEN, TAKEN, TAKEN, INSTEAD]);
        // Either may count when both come in the same moment.
        let either = match shift_let_go {
            TAKEN => whole,
            INSTEAD => "alone",
            _ => panic!("it was lost"),
        };
        let made = [
            ("at once.txt", whole),
            ("instead.txt", "alone"),
            ("quick.txt", whole),
            ("shift let go.txt", either),
            ("what_ now_.txt", whole),
        ];
        assert_eq!(
            files,
            made.map(|(name, text)| (name.into(), text.to_string()))
        );

        // Explorer asks what to do with the file that is there.
        for held in [None, Some(VK_SHIFT)] {
            let clip = Load {
                file_name: Some("quick".into()),
                ..load(vec![text("another")], "another")
            };
            let ended = ours.drag(clip, move || {
                if let Some(held) = held {
                    key(held, true);
                }
                go(place);
                rest(200);
                let_go_and_cancel();
            });
            assert_eq!(ended, Ended::Nowhere, "{held:?}");
            assert_eq!(folder.files(5)[2], ("quick.txt".into(), whole.to_string()));
        }

        // A mail program would attach it.
        let target = other("stand-in");
        let ended = ours.drag(clip("not here"), move || {
            go((place.0 + 150, place.1 + 150));
            rest(200);
            there_and_let_go();
        });
        assert_eq!(ended, TAKEN);
        let said = log(&target);
        let last = said.iter().rfind(|line| line.starts_with("enter")).unwrap();
        assert_eq!(last, "enter allowed=7 13,1");
        assert_eq!(folder.files(5).len(), 5);
    }

    fn nobody_takes_it(ours: &Ours) {
        let target = other("stand-in");
        let clip = || load(vec![text("a text")], "a text");
        let ended = ours.drag(clip(), || {
            go(THERE);
            key(VK_ESCAPE, true);
            key(VK_ESCAPE, false);
            rest(200);
        });
        assert_eq!(ended, Ended::Nowhere);
        assert_eq!(log(&target).last().unwrap(), "leave");
        drop(target);

        let _bare = other("bare");
        assert_eq!(ours.drag(clip(), there_and_let_go), Ended::Nowhere);
        let ended = ours.drag(clip(), || {
            go(THERE);
            key(VK_SHIFT, true);
            let_go();
            rest(100);
        });
        assert_eq!(ended, Ended::Nowhere);
    }

    fn a_drag_after_the_button_is_up_ends_at_once(ours: &Ours) {
        let target = other("stand-in");
        let clip = || load(vec![text("a text")], "a text");
        for (place, expected) in [(THERE, Ended::Nowhere), (HERE, Ended::Here)] {
            jump(place);
            pump(100);
            let started = Instant::now();
            assert_eq!(ours.drag_too_late(clip()), expected);
            println!("  ended after {} ms", started.elapsed().as_millis());
        }
        assert!(log(&target).is_empty());
    }

    /// It still answers when the message that the button is up comes.
    fn a_slow_program_gets_what_is_let_go_of(ours: &Ours) {
        let target = other("slow");
        for held in [None, Some(VK_SHIFT), Some(VK_CONTROL)] {
            let ended = ours.drag(load(vec![crate::hand::text("whole")], "alone"), move || {
                go(THERE);
                if let Some(held) = held {
                    key(held, true);
                }
                let_go();
                rest(100);
            });
            println!("  {held:?}: {ended:?}");
            let said = log(&target);
            let got = match ended {
                TAKEN => "text=whole",
                INSTEAD => "text=alone",
                _ => panic!("it was lost"),
            };
            assert!(said.last().unwrap().ends_with(got), "{said:?}");
        }
    }

    /// The program still answers when the button goes up, and then we hear of the keys before the button.
    /// What was held when the button went up counts.
    fn a_key_after_the_button_is_up_does_not_count(ours: &Ours) {
        let mut wrong = Vec::new();
        // It answers twice before we are asked again: once soon after the release, once long after it.
        for needs in ["300", "700"] {
            let target = other(needs);
            for (on_the_way, at_the_end) in
                [(true, true), (false, false), (false, true), (true, false)]
            {
                let ended = ours.drag(load(vec![text("whole")], "alone"), move || {
                    if on_the_way {
                        key(VK_SHIFT, true);
                    }
                    go(THERE);
                    if on_the_way != at_the_end {
                        key(VK_SHIFT, at_the_end);
                        rest(150);
                    }
                    let_go();
                    rest(100);
                    key(VK_SHIFT, !at_the_end);
                    rest(500);
                });
                println!("  {needs} ms, held {on_the_way}, then {at_the_end}: {ended:?}");
                let (expected, got) = match at_the_end {
                    true => (INSTEAD, "text=alone"),
                    false => (TAKEN, "text=whole"),
                };
                let said = log(&target);
                if ended != expected || !said.last().is_some_and(|line| line.ends_with(got)) {
                    wrong.push((needs, on_the_way, at_the_end, ended));
                }
            }
        }
        assert_eq!(wrong, []);
    }

    /// The button is up long before it has answered for the first time.
    fn what_is_refused_late_is_not_taken(ours: &Ours) {
        let target = other("undecided");
        let ended = ours.drag(load(vec![text("a text")], "a text"), || {
            go(THERE);
            let_go();
        });
        let said = log(&target);
        assert_eq!(ended, Ended::Nowhere);
        assert!(!said.iter().any(|line| line.starts_with("drop")));
    }

    fn another_window_comes_to_the_front(ours: &Ours) {
        let target = other("stand-in");
        let window = target.window.0 as usize;
        let ended = ours.drag(load(vec![text("a text")], "a text"), move || {
            go((HERE.0 + 60, HERE.1 + 60));
            let window = windows::Win32::Foundation::HWND(window as *mut _);
            // SAFETY: a window that is gone only makes the call fail.
            let is_raised = unsafe { SetForegroundWindow(window) }.as_bool();
            println!("  raised: {is_raised}");
            there_and_let_go();
        });
        assert_eq!(ended, TAKEN);
        assert_eq!(log(&target).last().unwrap(), "drop effect=1 text=a text");
    }

    fn a_target_that_hangs_does_not_keep_the_drag(ours: &Ours) {
        let target = other("hangs");
        let clip = || load(vec![text("a text")], "a text");
        let started = Instant::now();
        let ended = ours.drag(clip(), there_and_let_go);
        println!("  {ended:?} after {} ms", started.elapsed().as_millis());
        assert!(started.elapsed() < Duration::from_secs(8));
        assert_eq!(ended, Ended::Nowhere);
        drop(target);

        let target = other("stand-in");
        assert_eq!(ours.drag(clip(), there_and_let_go), TAKEN);
        assert_eq!(log(&target).last().unwrap(), "drop effect=1 text=a text");
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenInputDesktop(flags: u32, inherit: i32, access: u32) -> isize;
        fn CreateDesktopW(
            name: *const u16,
            device: usize,
            mode: usize,
            flags: u32,
            access: u32,
            security: usize,
        ) -> isize;
        fn SwitchDesktop(desktop: isize) -> i32;
        fn CloseDesktop(desktop: isize) -> i32;
    }

    /// As when Windows asks for administrator rights, or locks the computer.
    fn on_another_desktop(ms: u64) {
        const ALL: u32 = 0x1000_01FF;
        let name = windows::core::w!("HoardlingDragTest");
        // SAFETY: the name is static, and the desktops are closed once.
        unsafe {
            let usual = OpenInputDesktop(0, 0, ALL);
            let other = CreateDesktopW(name.0, 0, 0, 0, ALL, 0);
            assert!(usual != 0 && other != 0, "no desktop");
            let there = SwitchDesktop(other);
            rest(ms);
            let back = SwitchDesktop(usual);
            CloseDesktop(other);
            CloseDesktop(usual);
            assert!(there != 0 && back != 0, "switched {there}, back {back}");
        }
    }

    /// There every button seems to be up. Esc comes at once after it, before a release would count.
    fn another_desktop_is_no_release(ours: &Ours) {
        let target = other("stand-in");
        let ended = ours.drag(load(vec![text("a text")], "a text"), || {
            go(THERE);
            on_another_desktop(1500);
            key(VK_ESCAPE, true);
            key(VK_ESCAPE, false);
            rest(300);
        });
        let said = log(&target);
        assert_eq!(ended, Ended::Nowhere);
        assert!(!said.iter().any(|line| line.starts_with("drop")));
    }

    fn a_release_that_nobody_tells_us_ends_the_drag(ours: &Ours) {
        let _target = other("stand-in");
        let started = Instant::now();
        let ended = ours.drag(load(vec![text("a text")], "a text"), || {
            go(THERE);
            lose_the_mouse();
            let_go();
        });
        println!("  {ended:?} after {} ms", started.elapsed().as_millis());
        assert_ne!(ended, Ended::Here);
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    fn our_own_window_takes_nothing(ours: &Ours) {
        let _bare = other("bare");
        let ended = ours.drag(load(vec![text("a text")], "a text"), || {
            go(THERE);
            go((HERE.0 + 60, HERE.1 + 60));
            let_go();
        });
        assert_eq!(ended, Ended::Here);
        assert_eq!(overs(), []);
    }

    fn our_window_goes_on_during_a_drag(ours: &Ours) {
        let _target = other("stand-in");
        pump(100);
        ticks_and_paints();
        let (send, counted) = mpsc::channel();
        let started = Instant::now();
        let ended = ours.drag(load(vec![text("a text")], "a text"), move || {
            go(THERE);
            rest(1000);
            let_go();
            send.send(started.elapsed()).unwrap();
        });
        assert_eq!(ended, TAKEN);
        // Nothing has pumped but the drag itself, from the first movement until here.
        let (ticks, paints) = ticks_and_paints();
        let took = counted.recv().unwrap();
        println!("  {ticks} ticks and {paints} paintings in {took:?}");
        assert!(ticks >= 30 && paints >= 30, "{ticks} and {paints}");
    }

    /// Windows Forms, which lets the other side move, and deletes the file if it does.
    fn source(steps: &[&str], file: &Path) -> Other {
        let steps: String = (0..)
            .zip(steps)
            .map(|(n, step)| format!("{n} {{ {step} }} "))
            .collect();
        let script = format!(
            "$ErrorActionPreference = 'Stop'; \
             Add-Type -AssemblyName System.Windows.Forms, System.Drawing; \
             Add-Type -ReferencedAssemblies System.Windows.Forms -TypeDefinition '\
             public class Slow : System.Windows.Forms.DataObject {{ \
             public override object GetData(string format, bool convert) {{ \
             System.Threading.Thread.Sleep(5000); return base.GetData(format, convert); }} }} \
             public class Textless : System.Windows.Forms.DataObject {{ \
             public override object GetData(string format, bool convert) {{ \
             return format.EndsWith(\"Text\") ? null : base.GetData(format, convert); }} }}'; \
             $file = '{}'; $script:step = 0; \
             $form = New-Object System.Windows.Forms.Form; \
             $form.StartPosition = 'Manual'; $form.Location = '500,60'; $form.Size = '300,300'; \
             $form.TopMost = $true; \
             $form.Add_MouseDown({{ \
             $data = New-Object System.Windows.Forms.DataObject; \
             switch ($script:step) {{ {steps} }}; $script:step++; \
             $effect = $form.DoDragDrop($data, 'Copy, Move, Link'); \
             if ($effect -eq 'Move') {{ Remove-Item $file }}; \
             [Console]::Out.WriteLine($effect) }}); \
             $form.Add_Shown({{ [Console]::Out.WriteLine([long]$form.Handle) }}); \
             [void]$form.ShowDialog()",
            file.display()
        );
        Other::start(Command::new("powershell").args(["-NoProfile", "-STA", "-Command", &script]))
    }

    const A_TEXT: &str = "$data.SetText('dragged'); \
         $data.SetText('<html><body><!--StartFragment--><b>dragged</b><!--EndFragment--></body></html>', 'Html')";
    const A_FILE: &str = "$files = New-Object System.Collections.Specialized.StringCollection; \
         [void]$files.Add($file); $data.SetFileDropList($files)";
    const A_SECRET: &str = "$data.SetText('secret'); \
         $data.SetData('ExcludeClipboardContentFromMonitorProcessing', \
         (New-Object IO.MemoryStream (,[byte[]](1,0,0,0))))";
    const NOT_FOR_THE_CLOUD: &str = "$data.SetText('stays here'); \
         $data.SetData('CanUploadToCloudClipboard', \
         (New-Object IO.MemoryStream (,[byte[]](0,0,0,0))))";
    // One red pixel.
    const A_PICTURE: &str = "$data.SetData('DeviceIndependentBitmap', \
         (New-Object IO.MemoryStream (,[byte[]](40,0,0,0, 1,0,0,0, 1,0,0,0, 1,0, 24,0, 0,0,0,0, \
         4,0,0,0, 0,0,0,0, 0,0,0,0, 0,0,0,0, 0,0,0,0, 0,0,255,0))))";
    const TEXTLESS: &str = "$data = New-Object Textless; $data.SetText('nobody can read it'); \
         $data.SetText('<html><body><!--StartFragment-->left<!--EndFragment--></body></html>', 'Html')";
    const SLOW: &str = "$data = New-Object Slow; $data.SetText('late')";

    /// From the source into our window, and what we heard and what the source heard.
    fn bring(source: &Other) -> (Vec<Over>, String) {
        overs();
        let hand = by_hand(THERE, || {
            go((HERE.0 + 20, HERE.1));
            go(HERE);
            let_go();
        });
        pump_until(5, || hand.is_finished());
        hand.join().unwrap();
        pump(700);
        (overs(), source.next(10).expect("the source still drags"))
    }

    fn what_others_drag_comes_in(_: &Ours) {
        let dir = tempfile::tempdir().unwrap();
        let (path, file) = a_file(dir.path());
        let source = source(
            &[
                A_TEXT,
                A_FILE,
                A_SECRET,
                A_PICTURE,
                NOT_FOR_THE_CLOUD,
                TEXTLESS,
            ],
            &path,
        );
        let dropped = || -> Dropped {
            let (overs, effect) = bring(&source);
            assert_eq!(effect, "Copy");
            let [Over::Comes, Over::Gone, Over::Dropped(dropped)] = &overs[..] else {
                panic!("{overs:?}");
            };
            println!("  {dropped:?}");
            let from = dropped.from.as_ref().unwrap();
            assert_eq!(from.program.as_deref(), Some("powershell.exe"));
            dropped.clone()
        };
        let clip = dropped();
        assert_eq!(
            clip.formats,
            [text("dragged"), format("text/html", "<b>dragged</b>")]
        );
        assert!(!clip.private);

        assert_eq!(dropped().formats, [file]);
        assert!(path.exists());

        let secret = dropped();
        assert_eq!(secret.formats, [text("secret")]);
        assert!(secret.private);

        let picture = dropped().formats;
        assert_eq!(picture.len(), 1);
        assert_eq!(picture[0].name, "image/png");
        assert!(picture[0].data.starts_with(b"\x89PNG"));

        let mark = format("win:CanUploadToCloudClipboard", "\0\0\0\0");
        assert_eq!(dropped().formats, [text("stays here"), mark]);

        let refused = vec![Over::Comes, Over::Gone, Over::Failed];
        assert_eq!(bring(&source), (refused, "None".to_string()));
    }

    fn the_hotkey_during_a_foreign_drag(ours: &Ours) {
        let dir = tempfile::tempdir().unwrap();
        let (path, file) = a_file(dir.path());
        let source = source(&[A_FILE], &path);
        ours.platform.set_hotkey(1, "F9").unwrap();
        // SAFETY: the window is ours.
        let show = |how| unsafe { ShowWindow(ours.window, how) };
        let _ = show(SW_HIDE);
        overs();
        hotkey_came();
        let (send, in_front) = mpsc::channel();
        let hand = by_hand(THERE, move || {
            go((600, 250));
            key(VK_F9, true);
            key(VK_F9, false);
            rest(500);
            // SAFETY: plain query.
            send.send(unsafe { GetForegroundWindow() }.0 as usize)
                .unwrap();
            go(HERE);
            let_go();
        });
        pump_until(5, || {
            if hotkey_came() {
                let _ = show(SW_SHOWNOACTIVATE);
                raise(handle(ours.window), true, true).unwrap();
            }
            hand.is_finished()
        });
        let _ = show(SW_SHOWNOACTIVATE);
        hand.join().unwrap();
        pump(700);
        ours.platform.clear_hotkey(1).unwrap();
        assert_eq!(in_front.recv().unwrap(), ours.window.0 as usize);
        let overs = overs();
        let [Over::Comes, Over::Gone, Over::Dropped(dropped)] = &overs[..] else {
            panic!("{overs:?}, and the source says {:?}", source.next(5));
        };
        assert_eq!(dropped.formats, [file]);
        assert_eq!(source.next(5).as_deref(), Some("Copy"));
        assert!(path.exists());
    }

    fn a_program_that_hangs_does_not_stop_us(_: &Ours) {
        let dir = tempfile::tempdir().unwrap();
        let source = source(&[SLOW], &a_file(dir.path()).0);
        overs();
        let hand = by_hand(THERE, there_to_here);
        pump_until(5, || hand.is_finished());
        hand.join().unwrap();
        ticks_and_paints();
        let started = Instant::now();
        // The source sleeps for five seconds. We answer before that, and it hears of it then.
        pump_until(10, || started.elapsed() > Duration::from_millis(3500));
        let (ticks, paints) = ticks_and_paints();
        println!("  {ticks} ticks and {paints} paintings in 3.5 s");
        assert!(ticks > 100 && paints > 100, "{ticks} and {paints}");
        assert_eq!(source.next(10).as_deref(), Some("None"));
        assert_eq!(overs(), [Over::Comes, Over::Gone, Over::Failed]);
    }

    fn there_to_here() {
        go(HERE);
        let_go();
    }
}
