#![cfg_attr(windows, windows_subsystem = "windows")]

use hoardling::cli::{self, Command};
use hoardling::cli_output;
use hoardling::instance::{Answer, Server, wait_for_the_end};
use hoardling::log;
use hoardling::settings::{self, Settings};
use hoardling::startup::{first_or_sent, open_history};
use hoardling::view::{self, View};
use hoardling_core::{Error, Opened};
use hoardling_sys::autostart;
use std::env;
use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::path::Path;
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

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

fn run(dir: &Path, server: Server, hidden: bool) -> ExitCode {
    log::keep_in(dir);
    let folder = dir.to_path_buf();
    // The system's icons and hotkeys need an event loop that is running.
    let started = slint::spawn_local(async move {
        // Nobody waits in front of the screen for one that starts with the computer.
        let patience = Duration::from_secs(if hidden { 30 } else { 5 });
        let database = folder.join("hoardling.db");
        open_history(database, Instant::now() + patience, move |opened| {
            follow(start(&folder, hidden, opened), server);
        });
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

/// Lets commands in, last of all, so that every one of them finds the view.
fn follow(started: Result<bool, String>, server: Server) {
    let listening = match started {
        Ok(control_on) => server.listen(
            move || control_on,
            |command| view::obey(command, view::post),
        ),
        Err(why) => {
            view::give_up(&why, end);
            server.listen(|| false, move |command| end_or_explain(&command, &why))
        }
    };
    if let Err(e) = listening {
        view::post(Box::new(move |view| {
            view.tell(&format!("The command line cannot reach Hoardling: {e}."));
        }));
    }
}

fn end() {
    let _ = slint::quit_event_loop();
}

// Without a history or a clipboard there is nothing else to do.
fn end_or_explain(command: &Command, why: &str) -> Answer {
    if *command == Command::Quit {
        end();
        wait_for_the_end();
    }
    Err(why.into())
}

/// Says whether the command line may do more than open the window.
fn start(dir: &Path, hidden: bool, opened: Result<Opened, Error>) -> Result<bool, String> {
    let opened = opened.map_err(|e| format!("The history cannot be opened: {e}"))?;
    let loaded = Settings::load(dir);
    let paused = loaded.pause_recording;
    let control_on = loaded.settings.command_line;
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
    view.watch_the_session();
    // What stands in for settings that cannot be read is not what the person wants.
    if !paused {
        // It can wait for a server that does not answer.
        let asked = thread::Builder::new().name("login entry".into()).spawn(|| {
            let found = autostart::current();
            view::post(Box::new(|view| view.on_login_entry(found)));
        });
        if let Err(e) = asked {
            view.tell(&format!("The start at login could not be checked: {e}."));
        }
    }
    if !hidden || view.is_paused() {
        view.open();
    }
    Ok(control_on)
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
