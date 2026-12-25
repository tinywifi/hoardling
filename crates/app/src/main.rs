#![cfg_attr(windows, windows_subsystem = "windows")]

use hoardling::cli::{self, Command};
use hoardling::cli_output;
use hoardling::instance::{self, Answer, Claim, Server};
use hoardling::settings::{self, Settings};
use hoardling::view::{self, View};
use hoardling_core::Store;
use hoardling_sys::autostart;
use std::env;
use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::path::Path;
use std::process::ExitCode;
use std::thread;

fn main() -> ExitCode {
    // A child that reads images must do nothing else first.
    hoardling::reader::run_if_child();

    let args: Vec<OsString> = env::args_os().skip(1).collect();
    // For the uninstaller, so it is not in the help.
    if args == ["give-back-win-v"] {
        return print(give_back_win_v());
    }
    let command = match cli::parse(args) {
        Ok(Command::Help) => return print(Ok(cli::HELP.into())),
        Ok(Command::Version) => return print(Ok(format!("{}\n", cli::VERSION).into())),
        Ok(command) => command,
        Err(e) => return print(Err(e)),
    };
    let dir = settings::data_dir();
    match first_or_sent(&dir, &command) {
        Err(answer) => print(answer),
        Ok(server) => match command {
            Command::Start { hidden } => run(&dir, server, hidden),
            Command::Show => run(&dir, server, false),
            Command::Hide | Command::Quit => ExitCode::SUCCESS,
            _ => print(Err("Hoardling is not running".into())),
        },
    }
}

/// The place of the first instance, or as an error what the one that has it answered.
fn first_or_sent(dir: &Path, command: &Command) -> Result<Server, Answer> {
    let opens = matches!(command, Command::Start { hidden: false } | Command::Show);
    if opens {
        allow_to_come_forward();
    }
    let mut tries = 0;
    loop {
        tries += 1;
        let client = match instance::claim(dir) {
            Ok(Claim::First(server)) => return Ok(server),
            Ok(Claim::Running(client)) => client,
            Err(e) => return Err(Err(format!("{} cannot be used: {e}", dir.display()))),
        };
        match client.send(command) {
            Ok(answer) => return Err(answer),
            // It may have been about to end. Only a start can safely be sent twice.
            Err(_) if opens && tries == 1 => {}
            Err(e) => return Err(Err(e.to_string())),
        }
    }
}

fn run(dir: &Path, server: Server, hidden: bool) -> ExitCode {
    let folder = dir.to_path_buf();
    // The system's icons and hotkeys need an event loop that is running.
    let started = slint::spawn_local(async move {
        // Commands come last, so that every one of them finds the view.
        let listening = match start(&folder, hidden) {
            Ok(control_on) => server.listen(
                move || control_on,
                |command| view::obey(command, view::post),
            ),
            Err(why) => {
                view::give_up(&why);
                server.listen(|| false, move |command| end_or_explain(&command, &why))
            }
        };
        if let Err(e) = listening {
            view::post(Box::new(move |view| {
                view.tell(&format!("The command line cannot reach Hoardling: {e}."));
            }));
        }
    });
    let ran = started
        .map_err(|e| e.to_string())
        .and_then(|_| slint::run_event_loop_until_quit().map_err(|e| e.to_string()));
    View::uninstall();
    match ran {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => print(Err(format!("Hoardling cannot open windows here: {e}"))),
    }
}

// Without a history or a clipboard there is nothing else to do.
fn end_or_explain(command: &Command, why: &str) -> Answer {
    if *command == Command::Quit {
        let _ = slint::quit_event_loop();
        return Ok(Vec::new());
    }
    Err(why.into())
}

/// Says whether the command line may do more than open the window.
fn start(dir: &Path, hidden: bool) -> Result<bool, String> {
    let loaded = Settings::load(dir);
    let paused = loaded.pause_recording;
    let control_on = loaded.settings.command_line;
    let opened = Store::open(&dir.join("hoardling.db"))
        .map_err(|e| format!("The history cannot be opened: {e}"))?;
    let platform = hoardling_sys::start(|event| {
        view::post(Box::new(move |view| view.on_event(event)));
    })
    .map_err(|e| format!("Hoardling cannot follow the clipboard: {e}"))?;
    let view = View::new(opened.store, loaded, platform, view::post)
        .map_err(|e| format!("Hoardling cannot start: {e}"))?;
    if let Some(old) = opened.recovered_from {
        view.tell(&format!(
            "The history was damaged, so this is a new one. The damaged file is now {}.",
            old.display()
        ));
    }
    view.install();
    // It can wait for a server that does not answer.
    let asked = thread::Builder::new().name("login entry".into()).spawn(|| {
        let found = autostart::current();
        view::post(Box::new(|view| view.on_login_entry(found)));
    });
    if let Err(e) = asked {
        view.tell(&format!("The start at login could not be checked: {e}."));
    }
    if !hidden || paused {
        view.open();
    }
    Ok(control_on)
}

/// The Hoardling that is running can bring its window to the front only if the program in front lets
/// it, and that is this one, or the console it was started from.
fn allow_to_come_forward() {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
        // SAFETY: takes no pointers.
        let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    }
}

#[cfg(windows)]
fn give_back_win_v() -> Answer {
    let given_back = hoardling_sys::windows::win_v::give_back();
    given_back.map(|()| Vec::new()).map_err(|e| e.to_string())
}

#[cfg(not(windows))]
fn give_back_win_v() -> Answer {
    Err("Win+V is only there on Windows".into())
}

fn print(answer: Answer) -> ExitCode {
    #[cfg(windows)]
    cli::attach_console();
    let (mut out, mut err) = (io::stdout(), io::stderr());
    let terminal = out.is_terminal();
    cli_output::report(answer, terminal, &mut out, &mut err).into()
}
