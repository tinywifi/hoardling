//! The window: welcome, progress, done, error, the question, and the uninstall page.

use crate::plan::{Answer, Event, Facts, Install, Job, Outcome, Question, Uninstall, Work};
use slint::winit_030::WinitWindowAccessor;
use slint::{CloseRequestResponse, ComponentHandle, PlatformError};
use std::cell::RefCell;
#[cfg(any(windows, test))]
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};

slint::include_modules!();

/// Closing the welcome page leaves without doing any work.
pub fn show(
    facts: Facts,
    uninstall: bool,
    work: Arc<dyn Work>,
) -> Result<Option<Outcome>, PlatformError> {
    let window = SetupWindow::new()?;
    window.set_version(facts.version.into());
    window.set_uninstall(uninstall);
    window.set_clips_deletable(facts.clips_deletable);
    let folder = if let Some(copy) = facts.installed {
        window.set_previous(copy.version.into());
        copy.folder
    } else {
        facts.default_folder
    };
    // Keep the original Windows path even when the label cannot show every character.
    window.set_folder(folder.to_string_lossy().as_ref().into());
    let folder = Rc::new(RefCell::new(folder));
    let result = Arc::new(Mutex::new(None));

    #[cfg(windows)]
    window.on_change_folder({
        let weak = window.as_weak();
        let folder = folder.clone();
        let result = result.clone();
        move || {
            let window = weak.unwrap();
            match choose_folder(&window) {
                Ok(Some(path)) => {
                    window.set_folder(path.to_string_lossy().as_ref().into());
                    folder.replace(path);
                }
                Ok(None) => {}
                Err(e) => finish(
                    &window,
                    Outcome::Failed(format!("Could not choose a folder. {e}")),
                    &result,
                ),
            }
        }
    });
    window.on_begin({
        let weak = window.as_weak();
        let folder = folder.clone();
        let result = result.clone();
        move || {
            let job = if uninstall {
                Job::Uninstall(Uninstall {
                    delete_clips: facts.clips_deletable && weak.unwrap().get_delete_clips(),
                })
            } else {
                // The person can still untick Start Hoardling on the last page.
                Job::Install(Install {
                    folder: folder.borrow().clone(),
                    start: false,
                })
            };
            let work = work.clone();
            let ui = weak.clone();
            let done = result.clone();
            if let Err(e) = std::thread::Builder::new().spawn(move || {
                let outcome = run(&*work, &job, &ui);
                let _ = ui.upgrade_in_event_loop(move |window| finish(&window, outcome, &done));
            }) {
                finish(
                    &weak.unwrap(),
                    Outcome::Failed(format!("Could not start setup. {e}")),
                    &result,
                );
            }
        }
    });
    window.on_leave({
        let weak = window.as_weak();
        let result = result.clone();
        move || {
            let window = weak.unwrap();
            if !uninstall
                && window.get_start()
                && let Some(Outcome::Done { started, notes }) = result.lock().unwrap().as_mut()
                && !*started
            {
                let folder = folder.borrow();
                match std::process::Command::new(folder.join("hoardling.exe"))
                    .current_dir(&*folder)
                    .spawn()
                {
                    Ok(_) => *started = true,
                    Err(e) => {
                        let note = format!("Could not start Hoardling. {e}");
                        window.set_start(false);
                        window.set_message(note.clone().into());
                        notes.push(note);
                        return;
                    }
                }
            }
            let _ = slint::quit_event_loop();
        }
    });
    let weak = window.as_weak();
    window.window().on_close_requested(move || {
        weak.unwrap().invoke_dismiss();
        CloseRequestResponse::KeepWindowShown
    });
    window.show()?;
    window.window().with_winit_window(|w| {
        if let Some(monitor) = w.current_monitor() {
            let origin = monitor.position();
            let screen = monitor.size();
            let size = w.outer_size();
            w.set_outer_position(slint::winit_030::winit::dpi::PhysicalPosition::new(
                origin.x + screen.width.saturating_sub(size.width) as i32 / 2,
                origin.y + screen.height.saturating_sub(size.height) as i32 / 2,
            ));
        }
    });
    slint::run_event_loop()?;
    window.hide()?;
    Ok(result.lock().unwrap().take())
}

fn run(work: &dyn Work, job: &Job, window: &slint::Weak<SetupWindow>) -> Outcome {
    let tell = |event| {
        let _ = window.upgrade_in_event_loop(move |window| match event {
            Event::Step(text) => window.set_message(text.into()),
            Event::Progress(fraction) => window.set_progress(fraction),
        });
    };
    let ask = |Question::CloseHoardling| {
        let (send, receive) = mpsc::channel();
        let _ = window.upgrade_in_event_loop(move |window| {
            window.on_answer(move |yes| {
                let _ = send.send(if yes { Answer::Yes } else { Answer::No });
            });
            window.set_page(Page::Question);
        });
        receive.recv().unwrap_or(Answer::No)
    };
    work.run(job, &tell, &ask)
}

fn finish(window: &SetupWindow, outcome: Outcome, result: &Mutex<Option<Outcome>>) {
    match &outcome {
        Outcome::Done { notes, .. } => {
            window.set_message(notes.join("\n").into());
            window.set_page(Page::Done);
        }
        Outcome::Failed(reason) => {
            window.set_message(reason.into());
            window.set_page(Page::Failed);
        }
        Outcome::Cancelled => {
            let _ = slint::quit_event_loop();
        }
    }
    *result.lock().unwrap() = Some(outcome);
}

// Never install straight into a shared folder such as the root of a drive.
#[cfg(any(windows, test))]
fn own_folder(mut path: PathBuf) -> PathBuf {
    if !path
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("Hoardling"))
    {
        path.push("Hoardling");
    }
    path
}

#[cfg(windows)]
fn choose_folder(window: &SetupWindow) -> windows::core::Result<Option<PathBuf>> {
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileDialog, SIGDN_FILESYSPATH,
    };

    let owner = window
        .window()
        .with_winit_window(|w| {
            let RawWindowHandle::Win32(handle) = w.window_handle().ok()?.as_raw() else {
                return None;
            };
            Some(HWND(handle.hwnd.get() as *mut _))
        })
        .flatten();
    // SAFETY: the owner lives through Show. Copy the path before freeing the shell's allocation.
    let choose = || unsafe {
        let dialog: IFileDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_PICKFOLDERS)?;
        if let Err(e) = dialog.Show(owner) {
            return if e.code() == ERROR_CANCELLED.to_hresult() {
                Ok(None)
            } else {
                Err(e)
            };
        }
        let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let copied = OsString::from_wide(path.as_wide());
        CoTaskMemFree(Some(path.0 as *const _));
        Ok(Some(own_folder(copied.into())))
    };
    // SAFETY: balance each successful initialization after the dialog and its items are dropped.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = choose();
        CoUninitialize();
        result
    }
}

#[test]
fn chosen_folder_is_used_only_for_hoardling() {
    assert_eq!(
        own_folder("apps".into()),
        PathBuf::from("apps").join("Hoardling")
    );
    let app = PathBuf::from("apps").join("hoardling");
    assert_eq!(own_folder(app.clone()), app);
}
