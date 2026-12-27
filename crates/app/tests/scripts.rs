//! Scripts from the data folder, with the real window, worker, store and threads, on a clipboard in
//! memory.

mod desk;

use desk::*;
use hoardling::cli::Command;
use hoardling::commands::Here;
use hoardling::settings::Settings;
use hoardling::{Commands, Screen, ScriptList, log};
use hoardling_core::{Format, Store};
use hoardling_sys::fake::Fake;
use i_slint_backend_testing::mock_elapsed_time;
use slint::{ComponentHandle, Model};
use std::fs;
use std::time::Duration;

fn on() -> Settings {
    Settings {
        scripts: true,
        stay_open: true,
        ..sheet()
    }
}

/// The window is open and there are no clips.
fn open(files: &[(&str, &str)], settings: Settings) -> App {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("scripts")).unwrap();
    let mut loaded = Settings::load(dir.path());
    loaded.settings = settings;
    let app = App::in_dir(dir, Fake::default(), Store::in_memory().unwrap(), loaded);
    for (name, text) in files {
        app.write(name, text);
    }
    app.view.on_event(HOTKEY);
    app
}

fn text(formats: &[Format]) -> String {
    let text = formats.iter().find(|format| format.name == "text/plain");
    let text = text.map(|format| String::from_utf8(format.data.clone()).unwrap());
    text.unwrap_or_default()
}

impl App {
    fn write(&self, name: &str, text: &str) {
        self.write_new(name, text);
        say_yes(self.dir.path());
    }

    /// Nobody has said yes to it.
    fn write_new(&self, name: &str, text: &str) {
        let file = self.dir.path().join(format!("scripts/{name}.rhai"));
        fs::write(file, text).unwrap();
    }

    fn copied(&self, copied: &str, listed: &str) {
        self.copy(copied);
        self.until(listed, |app| {
            app.lines().first().is_some_and(|line| line == listed)
        });
        self.select(0);
    }

    /// The first clips of the list.
    fn first(&self, number: usize) -> Here {
        let clips = (0..number).map(|at| {
            self.select(at as i32);
            self.view.marked().clips.remove(0)
        });
        Here {
            clips: clips.collect(),
            ..Here::default()
        }
    }

    fn run(&self, id: &str, clips: usize) {
        assert!(self.view.run_on(id, &self.first(clips)), "{id}");
    }

    /// The text on the clipboard when the keys for the paste came.
    fn pastes(&self, id: &str, clips: usize) -> String {
        let before = self.fake.sent().len();
        self.run(id, clips);
        self.until(id, |app| app.fake.sent().len() > before);
        text(&self.fake.sent()[before].clipboard)
    }

    fn says(&self, words: &str) {
        self.until(words, |app| app.window().get_notice().contains(words));
    }

    /// With the first clip, or with none.
    fn open_scripts(&self, clips: usize) {
        self.run("run-script", clips);
        self.until("the scripts", |app| {
            let window = app.window();
            let list = window.global::<ScriptList>();
            app.view.shown() == Screen::Scripts && !list.get_loading()
        });
    }

    /// Runs it and waits for the question.
    fn asks(&self, name: &str) {
        let window = self.window();
        let list = window.global::<ScriptList>();
        list.invoke_run(name.into());
        self.until("the question", |_| list.get_previewing());
    }

    fn ends(&self, result: &str) {
        let window = self.window();
        let list = window.global::<ScriptList>();
        self.until(result, |_| {
            list.get_rows().iter().any(|row| row.result == result)
        });
        assert!(!list.get_previewing());
    }
}

const SIGN: (&str, &str) = ("sign", "// use: paste\nclip.text += \" -m\";\n");

#[test]
fn every_way_to_copy_and_to_paste_asks_the_scripts() {
    let clean = "// use: copy\nclip.text = replace(clip.text, \"x+$\", \"\");\n";
    let app = open(&[("clean", clean), SIGN], on());
    app.copied("twoxx", "two");
    app.copied("onexx", "one");
    // The clipboard is not touched.
    assert!(app.fake.written().is_empty());

    assert_eq!(app.pastes("paste", 1), "one -m");
    assert_eq!(app.pastes("paste-plain", 1), "one -m");
    assert_eq!(app.pastes("paste-enter", 1), "one -m");
    app.run("type-out", 1);
    app.until("typing", |app| app.fake.typed() == "one -m");
    app.run("copy-only", 1);
    app.until("the clip", |app| text(&app.fake.written()) == "one");
    // The clips themselves stay.
    assert_eq!(app.lines(), ["one", "two"]);

    // Each clip on its own.
    let line_end = if cfg!(windows) { "\r\n" } else { "\n" };
    let joined = app.pastes("paste-joined", 2);
    assert_eq!(joined, format!("one -m{line_end}two -m"));

    let link = "https://a.example/?id=1&utm_source=b";
    app.copied(link, link);
    let pasted = app.pastes("text-strip-trackers", 1);
    assert_eq!(pasted, "https://a.example/?id=1 -m");
}

#[test]
fn on_the_command_line_only_a_paste_asks_the_scripts() {
    let louder = "// use: copy\nclip.text += \"!\";\n";
    let app = open(&[("louder", louder), SIGN], on());
    app.copied("one", "one!");
    let one = app.first(1).clips[0].id;
    assert_eq!(app.answer(Command::Copy(one)), Ok(Vec::new()));
    assert_eq!(text(&app.fake.written()), "one!");
    assert_eq!(app.answer(Command::Paste(one)), Ok(Vec::new()));
    app.until("the paste", |app| !app.fake.sent().is_empty());
    assert_eq!(text(&app.fake.sent()[0].clipboard), "one! -m");
    assert_eq!(app.answer(Command::Add("two".into())), Ok(Vec::new()));
    app.until("the new clip", |app| app.lines() == ["two", "one!"]);
}

#[test]
fn a_copy_that_no_rule_lets_in_reaches_no_script() {
    // It would leave a trace, and it is the only script.
    let trace = "// use: copy\nthrow \"seen\";\n";
    let settings = Settings {
        skip_apps: vec!["notepad.exe".into()],
        ..on()
    };
    let app = open(&[("trace", trace)], settings);
    app.copy("left out");
    app.wait();
    assert!(app.lines().is_empty());
    app.run("script-log", 0);
    app.says("No script has said anything");
}

#[test]
fn a_mistake_reaches_the_person_and_the_log_with_its_line_and_without_the_clip() {
    let wrong = "// use: copy\nlet a = 1;\nclip.text = clip.text.no_such(a);\n";
    let app = open(&[("wrong", wrong)], on());
    log::keep_in(app.dir.path());
    app.copied("hunter2", "hunter2");
    app.says("Script “wrong” failed at line 3");
    assert!(!app.window().get_notice().contains("hunter2"));
    let lines = log::recent().join("\n");
    assert!(lines.contains("“wrong” failed at line 3"), "{lines}");
    assert!(!lines.contains("hunter2"));

    // And it can be read later, the newest one first.
    app.write("wrong", "// use: copy\nclip.text = 1 / 0;\n");
    app.copied("second", "second");
    app.says("at line 2");
    app.run("script-log", 0);
    app.until("the messages", |app| {
        app.view.shown() == Screen::Commands
            && app.window().global::<Commands>().get_rows().row_count() == 2
    });
    let rows = app.window().global::<Commands>().get_rows();
    let labels: Vec<_> = rows.iter().map(|row| row.label).collect();
    assert!(labels[0].contains("at line 2") && labels[1].contains("at line 3"));
    // Enter counts again.
    mock_elapsed_time(Duration::from_millis(501));
    let id = rows.row_data(1).unwrap().id;
    app.window().global::<Commands>().invoke_chosen(id);
    app.until("the scripts", |app| app.view.shown() == Screen::Scripts);
}

#[test]
fn without_a_message_the_messages_say_so() {
    let app = open(&[], on());
    app.run("script-log", 0);
    app.says("No script has said anything");
    assert_eq!(app.view.shown(), Screen::Clips);
}

#[test]
fn a_script_counts_from_the_moment_scripts_are_on() {
    let drop = "// use: copy\nif clip.text == \"no\" { skip(); }\n";
    let app = open(
        &[("drop", drop), SIGN],
        Settings {
            scripts: false,
            ..on()
        },
    );
    app.copied("no", "no");
    assert_eq!(app.pastes("paste", 1), "no");
    app.view.change_settings(on());
    app.copied("yes", "yes");
    app.copy("no");
    app.wait();
    assert_eq!(app.lines(), ["yes", "no"]);
    assert_eq!(app.pastes("paste", 1), "yes -m");

    let off = Settings {
        scripts_off: vec!["sign".into()],
        ..on()
    };
    app.view.change_settings(off);
    assert_eq!(app.pastes("paste", 1), "yes");
}

#[cfg(unix)]
#[test]
fn a_program_starts_only_with_its_switch_and_only_from_the_list() {
    use hoardling::settings::Program;
    let app = |programs: bool, name: &str| {
        let script = format!("// use: paste\nclip.text = run(\"{name}\", clip.text);\n");
        let settings = Settings {
            outside_programs: programs,
            programs: vec![Program {
                name: "upper".into(),
                path: "/usr/bin/tr".into(),
                args: vec!["a-z".into(), "A-Z".into()],
            }],
            ..on()
        };
        let app = open(&[("s", &script)], settings);
        app.copied("one", "one");
        app
    };
    assert_eq!(app(true, "upper").pastes("paste", 1), "ONE");
    for (programs, name, said) in [
        (false, "upper", "“Let scripts start programs” is off"),
        (
            true,
            "/usr/bin/tr",
            "no program with this name is in the list",
        ),
    ] {
        let app = app(programs, name);
        // The paste is what the person asked for, so it comes all the same.
        assert_eq!(app.pastes("paste", 1), "one");
        app.says(said);
    }
}

const SHOUT: (&str, &str) = (
    "shout",
    "// use: demand\nclip.text += \"!\";\nclip.group = \"loud\";\n",
);
const DROP: (&str, &str) = ("drop", "// use: demand\nskip();\n");

#[test]
fn a_script_changes_the_marked_clip_once_the_person_agrees() {
    let app = open(&[SHOUT, DROP], on());
    app.copied("two", "two");
    app.copied("one", "one");
    app.open_scripts(1);
    let window = app.window();
    let list = window.global::<ScriptList>();
    assert_eq!(list.get_selected(), "Selected clip: one");

    app.asks("shout");
    list.invoke_discard();
    app.ends("left as it was");
    app.asks("shout");
    list.invoke_apply();
    app.ends("changed");
    app.until("the changed clip", |_| {
        list.get_selected() == "Selected clip: one!"
    });

    app.asks("drop");
    list.invoke_apply();
    app.ends("deleted");
    assert_eq!(list.get_selected(), "No clip is selected.");
    app.view.go(Screen::Clips, "");
    app.until("one clip", |app| app.lines() == ["two"]);
    app.run("undo-delete", 0);
    app.until("both clips", |app| app.lines() == ["one!", "two"]);
    let clips = app.first(1).clips;
    assert!(clips[0].group.is_some());
}

#[test]
fn an_answer_changes_only_the_clip_as_it_was_asked_about() {
    let app = open(&[SHOUT, DROP], on());
    app.copied("one", "one");
    let here = app.first(1);
    app.open_scripts(1);
    let window = app.window();
    let list = window.global::<ScriptList>();
    let clip = here.clips[0].id;

    app.asks("shout");
    app.view
        .send(hoardling::worker::Job::With(Box::new(move |store| {
            store.set_text(clip, "newer").unwrap();
            Box::new(|_| {})
        })));
    list.invoke_apply();
    app.until("why not", |_| {
        list.get_message().contains("has changed meanwhile")
    });
    app.view.go(Screen::Clips, "");
    app.until("the newer text", |app| app.lines() == ["newer"]);
}

#[test]
fn what_was_left_is_not_asked_any_more() {
    let slow = "// use: demand\nlet n = 0; while n < 90000 { n += 1; }\nclip.text = \"late\";\n";
    let app = open(&[("slow", slow), SHOUT], on());
    app.copied("one", "one");
    app.open_scripts(1);
    let window = app.window();
    let list = window.global::<ScriptList>();
    list.invoke_run("slow".into());
    app.view.go(Screen::Clips, "");
    app.wait();
    assert!(!list.get_previewing());

    // The question goes with the page, and what it showed too.
    app.open_scripts(1);
    app.asks("shout");
    app.view.go(Screen::Clips, "");
    app.until("the clips", |app| app.view.shown() == Screen::Clips);
    settle();
    assert!(!list.get_previewing() && list.get_asked().is_empty());
    assert_eq!(
        list.get_lines().row_count() + list.get_rows().row_count(),
        0
    );
    assert_eq!(app.lines(), ["one"]);
}

#[test]
fn a_new_or_changed_script_waits_for_the_answer_on_the_page() {
    let shout = "// use: copy\nclip.text += \"!\";\n";
    let app = open(&[], on());
    app.write_new("shout", shout);
    // The copy does not wait for the answer.
    app.copied("one", "one");
    app.says("Script “shout” did not run. It is new or has changed");
    app.copied("two", "two");
    assert_eq!(app.pastes("paste", 1), "two");

    let window = app.window();
    let list = window.global::<ScriptList>();
    let look = || {
        app.until("the script", |_| {
            list.get_rows().iter().any(|row| row.waits)
        });
        list.invoke_look("shout".into());
        assert!(list.get_previewing());
        let lines: Vec<_> = list.get_lines().iter().map(|row| row.spoken).collect();
        lines.join("\n")
    };
    let answered = || {
        app.until("the answer", |_| {
            !list.get_previewing() && list.get_rows().iter().all(|row| !row.waits)
        });
    };
    app.open_scripts(0);
    assert_eq!(look(), shout.trim_end());
    list.invoke_close();
    assert_eq!(look(), shout.trim_end());
    list.invoke_apply();
    answered();
    app.view.go(Screen::Clips, "");
    app.copied("three", "three!");

    app.write_new("shout", "// use: copy\nskip();\n");
    app.copied("four", "four");
    app.open_scripts(0);
    assert_eq!(look(), "// use: copy\nskip();");
    list.invoke_discard();
    answered();
    assert_eq!(app.view.settings().scripts_off, ["shout"]);
    app.view.go(Screen::Clips, "");
    app.copied("five", "five");
}

#[cfg(unix)]
#[test]
fn a_script_whose_page_was_left_starts_no_program_any_more() {
    use hoardling::settings::Program;
    let script = "// use: demand\nrun(\"hold\", \"\");\nrun(\"touch\", \"\");\n";
    let folder = tempfile::tempdir().unwrap();
    let [holds, go, file] = ["holds", "go", "started"].map(|name| folder.path().join(name));
    let program = |name: &str, path: &str, args: &[&str]| Program {
        name: name.into(),
        path: path.into(),
        args: args.iter().map(|arg| arg.to_string()).collect(),
    };
    // It says that it has begun, and ends once it may.
    let hold = "touch \"$0\"; until [ -e \"$1\" ]; do sleep 0.02; done";
    let [holds_at, go_at, file_at] = [&holds, &go, &file].map(|path| path.to_str().unwrap());
    let settings = Settings {
        outside_programs: true,
        programs: vec![
            program("hold", "/bin/sh", &["-c", hold, holds_at, go_at]),
            program("touch", "/usr/bin/touch", &[file_at]),
        ],
        ..on()
    };
    let app = open(&[("touch", script)], settings);
    app.copied("one", "one");
    for stays in [false, true] {
        app.open_scripts(1);
        let window = app.window();
        let list = window.global::<ScriptList>();
        list.invoke_run("touch".into());
        app.until("the first program", |_| holds.exists());
        if stays {
            std::fs::write(&go, "").unwrap();
            app.ends("no change");
        } else {
            app.view.go(Screen::Clips, "");
            app.until("the clips", |app| app.view.shown() == Screen::Clips);
            std::fs::write(&go, "").unwrap();
            // The files are read on the same thread, after the run.
            app.open_scripts(1);
            std::fs::remove_file(&holds).unwrap();
            std::fs::remove_file(&go).unwrap();
        }
        assert_eq!(file.exists(), stays);
        app.view.go(Screen::Clips, "");
        app.until("the clips", |app| app.view.shown() == Screen::Clips);
    }
}

#[test]
fn the_page_adds_the_example_and_switches_scripts() {
    let app = open(
        &[],
        Settings {
            scripts: false,
            ..on()
        },
    );
    app.open_scripts(0);
    let window = app.window();
    let list = window.global::<ScriptList>();
    assert!(list.get_off());
    list.invoke_turn_on();
    app.until("the settings", |app| {
        app.view.settings().scripts && !list.get_off()
    });

    list.invoke_add_example();
    app.until("the example", |_| list.get_rows().row_count() == 1);
    list.invoke_switch("trim".into(), false);
    assert_eq!(app.view.settings().scripts_off, ["trim"]);
    assert!(!list.get_rows().row_data(0).unwrap().on);
    list.invoke_switch("trim".into(), true);
    assert!(app.view.settings().scripts_off.is_empty());
}
