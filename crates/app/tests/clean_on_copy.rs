//! What the settings that change, file or describe a copy make of it, all the way from the clipboard
//! into the history.

mod desk;

use desk::{App, HOTKEY, capture, format, say_yes, sheet, source};
use hoardling::settings::{CleanReplace, FileRule, PatternRule, Settings};
use hoardling::worker::Job;
use hoardling_core::{Capture, ClipId, Error, Format, Group, GroupId, Query, Seen, Source, Store};
use hoardling_sys::Event;
use hoardling_sys::fake::Fake;
use std::cell::{Cell, OnceCell};
use std::fs;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const TRACKED: &str = "https://example.com/?utm_source=mail&id=7";
const CLEAN: &str = "https://example.com/?id=7";
const PLAIN: &str = "text/plain";

/// A clip as the history has it.
#[derive(Debug, Clone, PartialEq)]
struct Clip {
    text: String,
    /// The names of all that a paste of it brings.
    formats: Vec<String>,
    /// The plain text as it was copied, if that is kept beside it.
    original: Option<String>,
    group: Vec<String>,
    title: Option<String>,
    page: Option<String>,
}

fn text(formats: &[Format]) -> Option<String> {
    let plain = formats.iter().find(|format| format.name == PLAIN)?;
    Some(String::from_utf8(plain.data.clone()).unwrap())
}

fn path(groups: &[Group], id: GroupId) -> Vec<String> {
    let group = groups.iter().find(|group| group.id == id).unwrap();
    let mut path = group.parent.map(|id| path(groups, id)).unwrap_or_default();
    path.push(group.name.clone());
    path
}

fn read(store: &Store) -> Vec<Clip> {
    let groups = store.groups().unwrap();
    let rows = store.recent(100, None).unwrap();
    let clip = |id: ClipId, group: Option<_>| {
        let formats = store.formats(id).unwrap();
        let origin = store.details(id).unwrap().unwrap().origin;
        Clip {
            text: text(&formats).unwrap(),
            formats: formats.iter().map(|format| format.name.clone()).collect(),
            original: text(&store.original(id).unwrap()),
            group: group.map(|id| path(&groups, id)).unwrap_or_default(),
            title: origin.window_title,
            page: origin.page_address,
        }
    };
    rows.iter().map(|row| clip(row.id, row.group)).collect()
}

fn answer<T>(app: &App, told: &mpsc::Receiver<T>) -> T {
    let answer = OnceCell::new();
    app.until("the history", |_| match told.try_recv() {
        Ok(done) => answer.set(done).is_ok(),
        Err(_) => false,
    });
    answer.into_inner().unwrap()
}

/// Looks into the history, after all that it was asked for before.
fn look<T: Send + 'static>(app: &App, work: impl FnOnce(&Store) -> T + Send + 'static) -> T {
    let (tell, told) = mpsc::channel();
    app.view.send(Job::Read(Box::new(move |store| {
        let found = work(store.expect("an open history"));
        Box::new(move |_| drop(tell.send(found)))
    })));
    answer(app, &told)
}

/// The same for what a person does with their clips.
fn with<T: Send + 'static>(app: &App, work: impl FnOnce(&mut Store) -> T + Send + 'static) -> T {
    let (tell, told) = mpsc::channel();
    app.view.send(Job::With(Box::new(move |store| {
        let done = work(store);
        Box::new(move |_| drop(tell.send(done)))
    })));
    answer(app, &told)
}

/// The newest one first.
fn clips(app: &App) -> Vec<Clip> {
    look(app, read)
}

fn texts(app: &App) -> Vec<String> {
    clips(app).into_iter().map(|clip| clip.text).collect()
}

fn until_saved(app: &App, count: usize) -> Vec<Clip> {
    app.until("the copies are saved", |app| clips(app).len() == count);
    clips(app)
}

fn on(settings: Settings) -> App {
    App::with(Store::in_memory().unwrap(), settings)
}

/// The same with this script for copies.
fn on_with_script(script: &str, settings: Settings) -> App {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("scripts");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("a.rhai"), format!("// use: copy\n{script}")).unwrap();
    say_yes(dir.path());
    let mut loaded = Settings::load(dir.path());
    loaded.settings = Settings {
        scripts: true,
        ..settings
    };
    App::in_dir(dir, Fake::default(), Store::in_memory().unwrap(), loaded)
}

/// What a copy of this text becomes.
fn saved(settings: Settings, copied: &str) -> Clip {
    let app = on(settings);
    app.copy(copied);
    until_saved(&app, 1).remove(0)
}

/// The clip that is left of a copy after a rule has changed it.
fn changed(cleaned: &str, copied: &str) -> Clip {
    Clip {
        text: cleaned.into(),
        formats: vec![PLAIN.into()],
        original: Some(copied.into()),
        ..untouched("")
    }
}

fn untouched(copied: &str) -> Clip {
    Clip {
        text: copied.into(),
        formats: vec![PLAIN.into(), "text/html".into()],
        original: None,
        group: Vec::new(),
        title: None,
        page: None,
    }
}

fn links() -> Settings {
    Settings {
        clean_links: true,
        ..sheet()
    }
}

fn everywhere() -> Settings {
    Settings {
        clean_clipboard: true,
        ..links()
    }
}

fn replace(pattern: &str, replace: &str) -> CleanReplace {
    CleanReplace {
        pattern: pattern.into(),
        replace: replace.into(),
        app: None,
    }
}

fn names(path: &[&str]) -> Vec<String> {
    path.iter().map(|name| name.to_string()).collect()
}

fn invoices() -> Settings {
    Settings {
        file_rules: vec![FileRule {
            app: None,
            pattern: Some("(?i)invoice".into()),
            group: names(&["Work", "Invoices"]),
        }],
        ..sheet()
    }
}

/// What the system clipboard holds, if we wrote it.
fn written(app: &App) -> Option<String> {
    text(&app.fake.written())
}

fn until_written(app: &App, cleaned: &str) {
    app.until("the cleaned text is on the clipboard", |app| {
        written(app).as_deref() == Some(cleaned)
    });
}

fn writes(app: &App) -> usize {
    let calls = app.fake.calls();
    calls.iter().filter(|call| **call == "write").count()
}

fn pass(app: &App, ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    app.until("some time has passed", |_| Instant::now() > end);
}

/// Another program copies the text without any formatting.
fn copy_plain(app: &App, text: &str, program: &str) {
    let plain = Capture {
        formats: vec![format(PLAIN, text)],
        ..capture("")
    };
    app.fake.copy(plain, vec![source(program)]);
    app.view.on_event(Event::ClipboardChanged);
}

/// Long enough for everything that comes after a copy.
fn rest(app: &App) {
    pass(app, 1800);
}

#[test]
fn a_copy_stays_as_it_is_without_any_of_the_settings() {
    let app = App::new();
    app.copy(TRACKED);
    assert_eq!(until_saved(&app, 1), [untouched(TRACKED)]);
    rest(&app);
    assert_eq!(written(&app), None);
}

#[test]
fn a_link_is_saved_without_its_trackers_and_with_the_copy_as_it_was() {
    let app = on(links());
    app.copy(TRACKED);
    assert_eq!(until_saved(&app, 1), [changed(CLEAN, TRACKED)]);
    // Only another setting changes what other programs paste.
    rest(&app);
    assert_eq!(written(&app), None);
    let restored = with(&app, |store| {
        let id = store.recent(1, None).unwrap()[0].id;
        store.restore_original(id).unwrap();
        read(store)
    });
    assert_eq!(restored, [untouched(TRACKED)]);
}

#[test]
fn a_text_is_saved_without_its_empty_lines() {
    let settings = Settings {
        clean_empty_lines: true,
        ..sheet()
    };
    assert_eq!(saved(settings, "a\n\n \nb"), changed("a\nb", "a\n\n \nb"));
}

#[test]
fn a_text_is_saved_without_the_spaces_at_its_line_ends() {
    let settings = Settings {
        clean_line_ends: true,
        ..sheet()
    };
    assert_eq!(saved(settings, "a  \nb\t"), changed("a\nb", "a  \nb\t"));
}

#[test]
fn a_text_is_saved_with_the_replacements_of_all_apps_and_of_its_own() {
    let of = |app: &str, row: CleanReplace| CleanReplace {
        app: Some(app.into()),
        ..row
    };
    let settings = Settings {
        clean_replace: vec![
            replace("[“”]", "\""),
            of("notepad.exe", replace("one", "two")),
            of("mail.exe", replace("two", "three")),
        ],
        ..sheet()
    };
    assert_eq!(saved(settings, "“one”"), changed("\"two\"", "“one”"));
}

#[test]
fn the_cleaned_text_is_put_on_the_clipboard_and_not_recorded_again() {
    let app = on(everywhere());
    app.copy(TRACKED);
    until_written(&app, CLEAN);
    assert_eq!(app.fake.written(), [format(PLAIN, CLEAN)]);
    assert!(!app.fake.is_marked());
    app.view.on_event(Event::ClipboardChanged);
    rest(&app);
    assert_eq!(clips(&app), [changed(CLEAN, TRACKED)]);
    assert_eq!(writes(&app), 1);
}

#[test]
fn the_rules_clean_and_file_what_a_script_has_left() {
    let settings = Settings {
        clean_links: true,
        clean_clipboard: true,
        ..invoices()
    };
    let script = "clip.text = \"Invoice \" + clip.text; clip.group = \"Script\";";
    let app = on_with_script(script, settings);
    app.copy(TRACKED);
    let [copied, cleaned] = [TRACKED, CLEAN].map(|link| format!("Invoice {link}"));
    let clip = Clip {
        group: names(&["Work", "Invoices"]),
        ..changed(&cleaned, &copied)
    };
    assert_eq!(until_saved(&app, 1), [clip]);
    until_written(&app, &cleaned);
}

#[test]
fn a_rule_that_only_fits_the_copy_before_its_script_does_nothing() {
    let settings = Settings {
        clean_links: true,
        clean_clipboard: true,
        file_rules: vec![FileRule {
            app: None,
            pattern: Some("utm_source".into()),
            group: names(&["Work"]),
        }],
        ..sheet()
    };
    let app = on_with_script("clip.text = \"a link\";", settings);
    app.copy(TRACKED);
    let clip = Clip {
        original: None,
        ..changed("a link", "")
    };
    assert_eq!(until_saved(&app, 1), [clip]);
    // A script never changes what is on the system clipboard.
    pass(&app, 1000);
    assert_eq!(writes(&app), 0);
}

/// If the copy turns out to be private, the older clip stays with its title.
#[test]
fn an_older_clip_gets_no_title_from_the_script_of_a_copy_that_was_cleaned() {
    let settings = Settings {
        clean_replace: vec![replace(r"hunter\d", "***")],
        ..sheet()
    };
    let app = on_with_script(
        "if clip.text != \"***\" { clip.title = clip.text; }",
        settings,
    );
    let titles = |app: &App| {
        look(app, |store| {
            let rows = store.recent(9, None).unwrap();
            rows.into_iter().map(|row| row.title).collect::<Vec<_>>()
        })
    };
    app.copy("***");
    until_saved(&app, 1);
    app.copy("hunter2");
    app.until("the cleaned copy", |app| clips(app)[0].original.is_some());
    assert_eq!(titles(&app), [None]);
    app.copy("a word");
    until_saved(&app, 2);
    assert_eq!(titles(&app), [Some("a word".to_string()), None]);
}

#[test]
fn a_copy_goes_into_the_group_of_the_first_rule_that_fits() {
    let app = on(invoices());
    app.copy("Invoice 7");
    until_saved(&app, 1);
    app.copy("a letter");
    until_saved(&app, 2);
    let groups: Vec<_> = clips(&app).into_iter().map(|clip| clip.group).collect();
    assert_eq!(groups, [vec![], names(&["Work", "Invoices"])]);
}

#[test]
fn the_window_title_and_the_page_address_are_stored_only_if_that_is_wanted() {
    let from = Source {
        window_title: Seen::Text("Orders - Browser".into()),
        page_address: Seen::Text("https://shop.example/orders".into()),
        ..source("browser.exe")
    };
    let origin = |record_origin| {
        let app = on(Settings {
            record_origin,
            ..sheet()
        });
        app.fake.copy(capture("order 7"), vec![from.clone()]);
        app.view.on_event(Event::ClipboardChanged);
        let clip = until_saved(&app, 1).remove(0);
        let found = look(&app, |store| {
            let query = Query::parse("window:orders page:shop.example", 0, 0).unwrap();
            store.search(&query, 9).unwrap().len()
        });
        assert_eq!(found, usize::from(record_origin));
        (clip.title, clip.page)
    };
    let known = (
        Some("Orders - Browser".into()),
        Some("https://shop.example/orders".into()),
    );
    assert_eq!(origin(true), known);
    assert_eq!(origin(false), (None, None));
}

#[test]
fn a_cleaned_copy_that_is_marked_private_in_a_second_step_is_forgotten() {
    let app = on(everywhere());
    app.copy(TRACKED);
    until_saved(&app, 1);
    app.mark("notepad.exe");
    until_saved(&app, 0);
    rest(&app);
    assert_eq!(texts(&app), [""; 0]);
    assert_eq!(written(&app), None);
}

/// Excel and others write their copy several times, and not always the same.
#[test]
fn a_copy_made_in_several_steps_is_one_clip_and_a_later_mark_finds_it() {
    let app = on(everywhere());
    let other = format!("{CLEAN}&utm_source=other");
    for step in [TRACKED, TRACKED, &other] {
        let reads = app.fake.reads();
        app.copy(step);
        let step = step.to_string();
        app.until("the step", |app| {
            app.fake.reads() > reads && clips(app)[..] == [changed(CLEAN, &step)]
        });
        thread::sleep(Duration::from_millis(200));
    }
    // More than half a second after the first step, but not after the last one.
    app.mark("notepad.exe");
    until_saved(&app, 0);
    rest(&app);
    assert_eq!(written(&app), None);
}

/// The last step can be the clean text as well.
#[test]
fn a_mark_finds_the_clip_when_the_last_step_needed_no_cleaning() {
    // On macOS a mark belongs to a number and does not raise it.
    for is_only_added in [false, true] {
        let app = on(links());
        app.copy(TRACKED);
        assert_eq!(until_saved(&app, 1), [changed(CLEAN, TRACKED)]);
        thread::sleep(Duration::from_millis(250));
        app.copy(CLEAN);
        let has_html = |clip: &Clip| clip.formats.len() == 2;
        app.until("the last step", |app| has_html(&clips(app)[0]));
        if is_only_added {
            app.fake.add_mark(vec![source("notepad.exe")]);
            app.view.on_event(Event::ClipboardChanged);
        } else {
            thread::sleep(Duration::from_millis(300));
            app.mark("notepad.exe");
        }
        until_saved(&app, 0);
    }
}

/// The same where the clip was there before: it stays, but not what the first step left beside it.
#[test]
fn a_mark_on_a_clean_last_step_finds_what_the_first_one_left_in_an_older_clip() {
    let mut store = Store::in_memory().unwrap();
    store.add(&capture(CLEAN)).unwrap();
    let app = App::with(store, links());
    app.copy(TRACKED);
    app.until("the first step", |app| clips(app)[0].original.is_some());
    thread::sleep(Duration::from_millis(250));
    app.copy(CLEAN);
    // Nothing of it shows in the list.
    pass(&app, 300);
    app.mark("notepad.exe");
    app.until("it is gone", |app| clips(app)[0].original.is_none());
    // The formatting is that of the last step.
    let left = Clip {
        formats: vec![PLAIN.into()],
        ..untouched(CLEAN)
    };
    assert_eq!(clips(&app), [left]);
}

/// The clip was there before, so it stays, but without anything that only the private copy had.
#[test]
fn a_private_copy_that_became_an_older_clip_leaves_nothing_in_it() {
    let mut store = Store::in_memory().unwrap();
    store.add(&capture(CLEAN)).unwrap();
    store.add(&capture("another")).unwrap();
    let app = App::with(
        store,
        Settings {
            record_origin: true,
            ..links()
        },
    );
    let secret = format!("{CLEAN}&utm_source=secret");
    let from = Source {
        window_title: Seen::Text("Vault".into()),
        ..source("notepad.exe")
    };
    app.fake.copy(capture(&secret), vec![from]);
    app.view.on_event(Event::ClipboardChanged);
    app.until("the copy", |app| {
        clips(app)[0].original.as_ref() == Some(&secret)
    });
    app.mark("notepad.exe");
    app.until("it is gone", |app| clips(app)[0].original.is_none());
    assert_eq!(clips(&app), [untouched(CLEAN), untouched("another")]);
}

#[test]
fn a_private_copy_leaves_nothing_in_a_deleted_clip_that_it_brought_back() {
    let mut store = Store::in_memory().unwrap();
    store.add(&capture(CLEAN)).unwrap();
    let app = App::with(store, links());
    with(&app, |store| {
        let id = store.recent(1, None).unwrap()[0].id;
        store.delete(&[id]).unwrap();
    });
    app.copy(TRACKED);
    until_saved(&app, 1);
    app.mark("notepad.exe");
    until_saved(&app, 0);
    let brought_back = with(&app, |store| {
        store.undo_delete().unwrap();
        read(store)
    });
    assert_eq!(brought_back.len(), 1);
    assert_eq!(brought_back[0].original, None);
}

#[test]
fn copies_that_become_the_same_text_are_one_clip_on_top() {
    let app = on(links());
    app.copy(TRACKED);
    until_saved(&app, 1);
    app.copy("another");
    until_saved(&app, 2);
    let other = format!("{CLEAN}&utm_source=other");
    app.copy(&other);
    app.until("it is on top", |app| texts(app)[0] == CLEAN);
    let kept = changed(CLEAN, &other);
    assert_eq!(clips(&app), [kept, untouched("another")]);
}

/// A clip from the version before, for example.
#[test]
fn a_kept_clip_keeps_its_formatting_when_a_copy_becomes_its_text() {
    let mut store = Store::in_memory().unwrap();
    store.add(&capture("Best regards\nAda")).unwrap();
    let id = store.recent(1, None).unwrap()[0].id;
    store.set_keep(&[id], true).unwrap();
    let settings = Settings {
        clean_line_ends: true,
        ..sheet()
    };
    let app = App::with(store, settings);
    app.copy("Best regards  \nAda");
    app.until("the copy", |app| clips(app)[0].original.is_some());
    let kept = Clip {
        original: Some("Best regards  \nAda".into()),
        ..untouched("Best regards\nAda")
    };
    assert_eq!(clips(&app), [kept]);
}

/// The person opens the link and copies it once more, from the address bar.
#[test]
fn the_original_outlives_a_later_copy_of_the_clean_text() {
    let app = on(links());
    app.copy(TRACKED);
    until_saved(&app, 1);
    app.copy("another");
    until_saved(&app, 2);
    app.copy(CLEAN);
    app.until("it is on top", |app| texts(app)[0] == CLEAN);
    let kept = Clip {
        original: Some(TRACKED.into()),
        ..untouched(CLEAN)
    };
    assert_eq!(clips(&app), [kept, untouched("another")]);
}

/// The version before saved the copy as it was, whatever the settings said.
#[test]
fn bringing_back_the_original_joins_the_clip_from_the_version_before() {
    let mut store = Store::in_memory().unwrap();
    store.add(&capture(TRACKED)).unwrap();
    let app = App::with(store, links());
    app.copy(TRACKED);
    until_saved(&app, 2);
    let joined = with(&app, |store| {
        let id = store.recent(1, None).unwrap()[0].id;
        store.restore_original(id).unwrap();
        read(store)
    });
    assert_eq!(joined, [untouched(TRACKED)]);
}

#[test]
fn no_newer_copy_is_lost_around_the_moment_of_the_write() {
    let app = on(everywhere());
    for n in 0..10 {
        let newer = format!("newer {n}");
        app.copy(&format!("{TRACKED}&n={n}"));
        pass(&app, 480 + 4 * n);
        app.copy(&newer);
        app.until("the newer one", |app| texts(app)[0] == newer);
    }
    assert_eq!(clips(&app).len(), 20);
}

#[test]
fn a_newer_copy_is_never_overwritten() {
    let app = on(everywhere());
    app.copy(TRACKED);
    until_saved(&app, 1);
    // Nobody has told us of this one yet.
    app.fake.copy(capture("newer"), vec![source("mail.exe")]);
    rest(&app);
    assert_eq!(written(&app), None);
    app.view.on_event(Event::ClipboardChanged);
    app.until("the newer one", |app| texts(app) == ["newer", CLEAN]);
}

#[test]
fn a_copy_that_its_program_delivers_later_is_still_the_same() {
    let app = on(everywhere());
    app.copy(TRACKED);
    until_saved(&app, 1);
    app.fake.deliver();
    app.view.on_event(Event::ClipboardChanged);
    until_written(&app, CLEAN);
    assert_eq!(clips(&app), [changed(CLEAN, TRACKED)]);
}

#[test]
fn nothing_goes_to_the_clipboard_once_the_setting_is_off_or_during_a_pause() {
    let app = on(everywhere());
    app.copy(TRACKED);
    until_saved(&app, 1);
    app.view.change_settings(links());
    rest(&app);
    assert_eq!(written(&app), None);

    let app = on(everywhere());
    app.copy(TRACKED);
    until_saved(&app, 1);
    app.view.pause(true);
    rest(&app);
    assert_eq!(written(&app), None);
}

#[test]
fn a_busy_clipboard_is_tried_again_and_a_failure_is_told() {
    let app = on(everywhere());
    app.copy(TRACKED);
    until_saved(&app, 1);
    app.fake.keep_busy(2);
    until_written(&app, CLEAN);

    let app = on(everywhere());
    app.view.on_event(HOTKEY);
    app.copy(TRACKED);
    until_saved(&app, 1);
    app.fake.keep_busy(u32::MAX);
    app.until("the sentence", |app| {
        let said = app.window().get_notice();
        said.starts_with("The cleaned text of a copy was not put on the clipboard: ")
    });
    assert_eq!(texts(&app), [CLEAN]);
}

/// Answers each of our writes after this time with what `makes` it of it, until we write no more.
fn until_it_ends(app: &App, after: Duration, makes: impl Fn(&str) -> String) {
    let (seen, due) = (Cell::new(0), Cell::new(None));
    for most in 1..=10 {
        app.until("it is replaced", |app| {
            let now = writes(app);
            if now > seen.replace(now) {
                due.set(Some(Instant::now() + after));
            }
            if due.get().is_some_and(|at| Instant::now() >= at) {
                due.set(None);
                app.copy(&makes(&written(app).unwrap()));
            }
            now >= most && due.get().is_none()
        });
    }
    rest(app);
    assert_eq!(writes(app), 10);
}

#[test]
fn a_program_that_always_puts_its_copy_back_starts_no_endless_loop() {
    let app = on(everywhere());
    app.copy(TRACKED);
    until_it_ends(&app, Duration::ZERO, |_| TRACKED.into());
    assert_eq!(clips(&app), [changed(CLEAN, TRACKED)]);

    // The next copy that a person makes has nothing to do with it.
    pass(&app, 5000);
    app.copy(TRACKED);
    app.until("it is replaced", |app| writes(app) == 11);
}

/// Such as one in a virtual machine that shares the clipboard. It takes some time before it writes.
#[test]
fn two_hoardlings_with_the_same_rule_do_not_go_on_forever() {
    let app = on(quoted());
    app.copy("a");
    let after = Duration::from_millis(1700);
    until_it_ends(&app, after, |ours| format!("> {ours}"));
    // None of the copies is lost.
    let all = clips(&app);
    assert_eq!(all.len(), 11);
    let is_cleaned = |clip: &Clip| clip.text == format!("> {}", clip.original.as_ref().unwrap());
    assert!(all.iter().all(is_cleaned));
}

/// This rule finds something in its own result too.
fn quoted() -> Settings {
    Settings {
        clean_replace: vec![replace("^", "> ")],
        clean_clipboard: true,
        ..sheet()
    }
}

/// Another clipboard manager can put back what we write, as a copy of its own.
#[test]
fn our_text_that_comes_back_is_not_cleaned_again() {
    let app = on(quoted());
    app.copy("a");
    until_written(&app, "> a");
    app.copy("another");
    until_written(&app, "> another");
    for _ in 0..2 {
        copy_plain(&app, "> another", "manager.exe");
        rest(&app);
        let all = [changed("> another", "another"), changed("> a", "a")];
        assert_eq!(clips(&app), all);
    }
    // One that brings more than the text is a copy like any other.
    app.copy("> another");
    rest(&app);
    let with_formatting = Clip {
        original: Some("another".into()),
        ..untouched("> another")
    };
    assert_eq!(clips(&app), [with_formatting, changed("> a", "a")]);
    assert_eq!(writes(&app), 2);
}

#[test]
fn our_text_that_comes_back_takes_no_formatting_from_a_kept_clip() {
    let mut store = Store::in_memory().unwrap();
    store.add(&capture(CLEAN)).unwrap();
    let id = store.recent(1, None).unwrap()[0].id;
    store.set_keep(&[id], true).unwrap();
    let app = App::with(store, everywhere());
    app.copy(TRACKED);
    until_written(&app, CLEAN);
    app.copy("another");
    until_saved(&app, 2);
    copy_plain(&app, CLEAN, "manager.exe");
    app.until("it is on top", |app| texts(app)[0] == CLEAN);
    let kept = Clip {
        original: Some(TRACKED.into()),
        ..untouched(CLEAN)
    };
    assert_eq!(clips(&app), [kept, untouched("another")]);
}

/// The person copies the clean link from the address bar, after they changed the clip that had it.
#[test]
fn a_copy_of_our_text_is_saved_like_any_other_once_no_clip_has_it() {
    type Change = fn(&mut Store, ClipId) -> Result<(), Error>;
    let changes: [(Change, usize); 4] = [
        (|store, id| store.restore_original(id).map(|_| ()), 2),
        (|store, id| store.set_text(id, "my notes").map(|_| ()), 2),
        (|store, id| store.delete(&[id]).map(|_| ()), 1),
        (|store, id| store.delete_now(&[id]).map(|_| ()), 1),
    ];
    for (change, count) in changes {
        let app = on(Settings {
            record_origin: true,
            file_rules: vec![FileRule {
                app: Some("browser.exe".into()),
                pattern: None,
                group: names(&["Links"]),
            }],
            ..everywhere()
        });
        app.copy(TRACKED);
        until_written(&app, CLEAN);
        with(&app, move |store| {
            change(store, store.recent(1, None).unwrap()[0].id).unwrap();
        });
        let from = Source {
            window_title: Seen::Text("Shop".into()),
            page_address: Seen::Text(CLEAN.into()),
            ..source("browser.exe")
        };
        let plain = Capture {
            formats: vec![format(PLAIN, CLEAN)],
            ..capture("")
        };
        app.fake.copy(plain, vec![from]);
        app.view.on_event(Event::ClipboardChanged);
        app.until("it is saved", |app| {
            clips(app).first().is_some_and(|clip| clip.text == CLEAN)
        });
        let new = Clip {
            formats: names(&[PLAIN]),
            group: names(&["Links"]),
            title: Some("Shop".into()),
            page: Some(CLEAN.into()),
            ..untouched(CLEAN)
        };
        let all = clips(&app);
        assert_eq!((&all[0], all.len()), (&new, count));
        let by = look(&app, |store| {
            store.recent(1, None).unwrap().remove(0).source_app
        });
        assert_eq!(by.as_deref(), Some("browser.exe"));
    }
}

#[test]
fn a_copy_of_our_text_goes_into_the_group_of_its_rule() {
    let app = on(Settings {
        file_rules: vec![FileRule {
            app: Some("mail.exe".into()),
            pattern: None,
            group: names(&["Mail"]),
        }],
        ..everywhere()
    });
    app.copy(TRACKED);
    until_written(&app, CLEAN);
    copy_plain(&app, CLEAN, "mail.exe");
    let kept = Clip {
        group: names(&["Mail"]),
        ..changed(CLEAN, TRACKED)
    };
    app.until("the group", |app| clips(app)[..] == [kept.clone()]);
}

/// The second step of a private copy can be what we had written for the one before.
#[test]
fn a_mark_on_our_text_finds_what_the_first_step_left() {
    let app = on(everywhere());
    app.copy(TRACKED);
    until_written(&app, CLEAN);
    let secret = format!("{CLEAN}&utm_source=secret");
    app.copy(&secret);
    app.until("the first step", |app| {
        clips(app)[0].original.as_ref() == Some(&secret)
    });
    pass(&app, 300);
    copy_plain(&app, CLEAN, "notepad.exe");
    // Nothing of it shows in the list.
    pass(&app, 300);
    app.mark("notepad.exe");
    app.until("it is gone", |app| {
        clips(app).iter().all(|clip| clip.original.is_none())
    });
}

/// The clean-up would take a clip that is larger than the whole history may be.
#[test]
fn two_large_copies_that_become_one_clip_are_not_lost() {
    for is_set_later in [false, true] {
        let settings = Settings {
            clean_line_ends: true,
            max_history_mb: Some(1),
            ..sheet()
        };
        let app = on(if is_set_later {
            sheet()
        } else {
            settings.clone()
        });
        if is_set_later {
            app.view.change_settings(settings);
        }
        for text in ["Best regards  ", "Best regards"] {
            let rich = Capture {
                formats: vec![
                    format(PLAIN, text),
                    format("text/html", &"x".repeat(600 << 10)),
                ],
                ..capture("")
            };
            app.fake.copy(rich, vec![source("word.exe")]);
            app.view.on_event(Event::ClipboardChanged);
            pass(&app, 300);
            app.view.send(Job::Expire);
            pass(&app, 300);
        }
        assert_eq!(clips(&app), [untouched("Best regards")]);
    }
}

#[test]
fn every_one_of_many_quick_copies_is_cleaned_on_the_clipboard() {
    let app = on(everywhere());
    for n in 1..=9 {
        app.copy(&format!("https://example.com/?utm_source=mail&id={n}"));
        until_written(&app, &format!("https://example.com/?id={n}"));
        pass(&app, 700);
    }
    assert_eq!(writes(&app), 9);
}

/// Two of them on one history file and one clipboard.
#[test]
fn a_second_hoardling_on_the_same_history_loses_and_keeps_nothing() {
    for is_private in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.db");
        let fake = Fake::default();
        let open = || {
            let store = Store::open(&path).unwrap().store;
            App::on(fake.clone(), store, everywhere())
        };
        let (one, two) = (open(), open());
        one.copy(TRACKED);
        two.view.on_event(Event::ClipboardChanged);
        until_saved(&one, 1);
        pass(&two, 100);
        if is_private {
            one.mark("notepad.exe");
            two.view.on_event(Event::ClipboardChanged);
        }
        for _ in 0..20 {
            for app in [&one, &two] {
                pass(app, 50);
                app.view.on_event(Event::ClipboardChanged);
            }
        }
        let left = [changed(CLEAN, TRACKED)];
        assert_eq!(clips(&one), left[usize::from(is_private)..]);
        assert_eq!(writes(&one), usize::from(!is_private));
    }
}

#[test]
fn a_copy_that_must_not_leave_the_computer_does_not_after_the_cleaning() {
    let app = on(everywhere());
    let stays = Format {
        name: "win:CanUploadToCloudClipboard".into(),
        data: vec![0; 4],
    };
    let mut copy = capture(TRACKED);
    copy.formats.push(stays.clone());
    app.fake.copy(copy, vec![source("notepad.exe")]);
    app.view.on_event(Event::ClipboardChanged);
    until_written(&app, CLEAN);
    let expected = [format(PLAIN, CLEAN), stays];
    assert_eq!(app.fake.written(), expected);
    // Nor when it is pasted out of the history later.
    let stored = look(&app, |store| {
        let id = store.recent(1, None).unwrap()[0].id;
        store.formats(id).unwrap()
    });
    assert_eq!(stored, expected);
}

#[test]
fn a_rule_that_keeps_things_out_sees_the_text_as_it_was_copied() {
    let app = on(Settings {
        skip_patterns: vec![PatternRule {
            pattern: "utm_source=mail".into(),
            app: None,
        }],
        ..everywhere()
    });
    app.copy(TRACKED);
    app.until("it is read", |app| app.fake.reads() > 0);
    rest(&app);
    app.copy("another");
    until_saved(&app, 1);
    assert_eq!(texts(&app), ["another"]);
    assert_eq!(written(&app), None);
}

#[test]
fn a_copy_that_only_fits_without_its_cleaned_text_is_saved_as_it_was() {
    let app = on(Settings {
        max_clip_mb: 1,
        ..links()
    });
    app.view.on_event(HOTKEY);
    let large = format!("{TRACKED} {}", "x".repeat(700 << 10));
    let copy = Capture {
        formats: vec![format(PLAIN, &large)],
        ..capture("")
    };
    app.fake.copy(copy, vec![source("notepad.exe")]);
    app.view.on_event(Event::ClipboardChanged);
    let clip = until_saved(&app, 1).remove(0);
    assert!(clip.text == large && clip.original.is_none());
    app.until("the sentence", |app| {
        let said = app.window().get_notice();
        said == "A copy was saved as it was, because it is larger than 1 MB together with its cleaned text."
    });
}

#[test]
fn a_rule_that_fits_goes_before_the_group_for_new_clips() {
    let mut store = Store::in_memory().unwrap();
    store.group_at(&names(&["Today"])).unwrap();
    let app = App::with(
        store,
        Settings {
            active_group: names(&["Today"]),
            ..invoices()
        },
    );
    app.copy("Invoice 7");
    until_saved(&app, 1);
    app.copy("a letter");
    until_saved(&app, 2);
    let groups: Vec<_> = clips(&app).into_iter().map(|clip| clip.group).collect();
    assert_eq!(groups, [names(&["Today"]), names(&["Work", "Invoices"])]);
}

#[test]
fn a_rule_moves_no_clip_out_of_a_group_that_a_person_chose() {
    let app = on(invoices());
    app.copy("Invoice 7");
    until_saved(&app, 1);
    with(&app, |store| {
        let paid = store.group_at(&names(&["Paid"])).unwrap();
        let id = store.recent(1, None).unwrap()[0].id;
        store.set_group(&[id], paid).unwrap();
    });
    app.copy("a letter");
    until_saved(&app, 2);
    app.copy("Invoice 7");
    app.until("it is on top", |app| texts(app)[0] == "Invoice 7");
    assert_eq!(clips(&app)[0].group, names(&["Paid"]));
}

#[test]
fn a_group_that_is_missing_is_made_and_no_copy_is_lost() {
    let app = on(invoices());
    app.copy("Invoice 7");
    until_saved(&app, 1);
    with(&app, |store| {
        let groups = store.groups().unwrap();
        let invoices = groups.iter().find(|group| group.name == "Invoices");
        store.rename_group(invoices.unwrap().id, "Bills").unwrap();
    });
    app.copy("Invoice 8");
    let groups: Vec<_> = until_saved(&app, 2)
        .into_iter()
        .map(|clip| clip.group)
        .collect();
    assert_eq!(
        groups,
        [names(&["Work", "Invoices"]), names(&["Work", "Bills"])]
    );
}

#[test]
fn all_of_them_work_together() {
    let app = on(Settings {
        record_origin: true,
        clean_line_ends: true,
        ..invoices()
    });
    let from = Source {
        window_title: Seen::Text("Orders".into()),
        ..source("browser.exe")
    };
    app.fake.copy(capture("Invoice 7  "), vec![from]);
    app.view.on_event(Event::ClipboardChanged);
    let expected = Clip {
        group: names(&["Work", "Invoices"]),
        title: Some("Orders".into()),
        ..changed("Invoice 7", "Invoice 7  ")
    };
    assert_eq!(until_saved(&app, 1), [expected]);
}
