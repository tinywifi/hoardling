//! The real window, including the footer and notices. Set PICTURES to save both heights.
mod clip_screens;
mod desk;

use desk::{App, HOTKEY, capture, say_yes, settle};
use hoardling::{
    Clips, Compare, Condition, Describe, Frame, GroupStep, Groups, KeyList, Menu, Rules, Screen,
    ScriptList, SyncField, SyncPage, SyncRow, Syncing, TextTools, Transfer, TransferPage,
    commands::Here,
    lang::Lang,
    notice_queue::Cause,
    peers::{Kinds, Switches},
    settings::{Look, Settings},
    sync_view::{self, PairStep},
};
use hoardling_core::{Added, Store};
use hoardling_sync::Peer;
use i_slint_backend_testing::ElementHandle;
use i_slint_core::{
    item_rendering::{PlainOrStyledText, RenderString},
    items::{ComplexText, Flickable, ItemRc, SimpleText, StyledTextItem, TextInput},
    window::WindowInner,
};
use slint::{ComponentHandle, Model, ModelRc, PhysicalSize, VecModel};
use std::net::SocketAddr;
use std::path::Path;
use std::pin::Pin;

fn check(item: ItemRc, scroll: bool, window: PhysicalSize, errors: &mut Vec<String>) {
    if !item.is_visible() {
        return;
    }
    let rect = item.geometry();
    let at = item.map_to_window(rect.origin);
    let w = rect.size.width;
    if !scroll && (at.y < -1. || at.y + rect.size.height > window.height as f32 + 1.) {
        errors.push(format!("y {} + {}", at.y, rect.size.height));
    }
    if w > 0. && (at.x < -1. || at.x + w > window.width as f32 + 1.) {
        errors.push(format!("outside {} + {}", at.x, w));
    }
    let mut check_text = |text: Pin<&dyn RenderString>| {
        let adapter = item.window_adapter().unwrap();
        let widths = adapter.renderer().text_content_widths(text, &item).unwrap();
        if widths.min.0 > w + 1. {
            let words = match text.text() {
                PlainOrStyledText::Plain(s) => s.to_string(),
                PlainOrStyledText::Styled(s) => {
                    i_slint_core::styled_text::get_raw_text(&s).into_owned()
                }
            };
            // A path of Windows is one long word, which goes on in the next line at any letter.
            if !words.contains(":\\") {
                errors.push(format!("{words:?} needs {}px, has {w}px", widths.min.0));
            }
        }
    };
    if let Some(t) = item.downcast::<ComplexText>() {
        check_text(t.as_pin_ref());
    } else if let Some(t) = item.downcast::<SimpleText>() {
        check_text(t.as_pin_ref());
    } else if let Some(t) = item.downcast::<StyledTextItem>() {
        check_text(t.as_pin_ref());
    } else if let Some(t) = item.downcast::<TextInput>() {
        check_text(t.as_pin_ref());
    }
    let view = item.downcast::<Flickable>();
    if let Some(view) = &view
        && view.as_pin_ref().content_y().0 > 0.
    {
        errors.push("a page is above its top".into());
    }
    let scroll = scroll || view.is_some();
    let mut child = item.first_child();
    while let Some(c) = child {
        child = c.next_sibling();
        check(c, scroll, window, errors);
    }
}

fn fixture(look: Look, lang: &str, backup: &Path) -> (App, Here) {
    let mut store = Store::in_memory().unwrap();
    let group = store
        .add_group(None, "Customer correspondence and project documentation")
        .unwrap();
    let Added::New(id) = store.add(&capture("Meeting notes for Monday")).unwrap() else {
        unreachable!()
    };
    store.set_group(&[id], Some(group)).unwrap();
    store.add(&capture("Meeting notes for Tuesday")).unwrap();
    let Added::New(last) = store.add(&capture("Meeting notes for Wednesday")).unwrap() else {
        unreachable!()
    };
    let in_a_month = capture("").at + 30 * 86_400_000;
    store.set_expires_at(&[last], Some(in_a_month)).unwrap();
    store.set_wipe_after_paste(&[last], true).unwrap();
    let here = Here {
        clips: store.recent(2, None).unwrap(),
        ..Here::default()
    };
    store.backup(backup).unwrap();
    let fake = hoardling_sys::fake::Fake::default();
    fake.refuse("set_hotkey");
    let app = App::on(
        fake,
        store,
        Settings {
            scheduled_backup: hoardling::settings::ScheduledBackup {
                folder: backup.parent().unwrap().to_str().unwrap().into(),
                ..Default::default()
            },
            language: lang.into(),
            look,
            scripts: true,
            skip_apps: [
                "KeePassXC.exe",
                "1Password.exe",
                "mstsc.exe",
                "Vault.exe",
                "Secure.exe",
            ]
            .map(String::from)
            .into(),
            ..Settings::default()
        },
    );
    app.view.on_event(HOTKEY);
    app.until("the first rows", |a| !a.window().get_loading());
    (app, here)
}

fn pages(app: &App, mut here: Here, backup: &Path, mut draw: impl FnMut(&str)) {
    let window = app.window();
    let arrive = |page| {
        app.until(&format!("screen change {page:?}"), |a| {
            slint::platform::update_timers_and_animations();
            a.view.shown() == page && window.global::<Frame>().get_shown() == page
        });
        // Slint creates a page on first use. Its init callback can start another lookup.
        assert!(
            !i_slint_backend_testing::ElementQuery::from_root(&window)
                .find_all()
                .is_empty()
        );
        clip_screens::wait(2);
    };
    draw("clips");
    assert!(app.view.run("preview", false));
    let ends = || window.get_preview().ends;
    app.until("the preview", |_| !ends().is_empty());
    draw("preview");
    let said = ends();
    let mut said = ElementHandle::find_by_accessible_label(&window, &said);
    assert!(said.next().is_some_and(|text| text.size().width > 0.));
    assert!(app.view.run("preview", false));
    // Nobody draws the window here, and only an event makes Slint drop what is not there any more.
    window
        .window()
        .dispatch_event(slint::platform::WindowEvent::PointerExited);
    app.view.end_notice(Cause::Hotkey("hotkey"));
    app.view.tell(
        Cause::SettingsProblem,
        &app.view.lang().say("backup.missing", &[]),
    );
    assert!(!window.get_notice().is_empty());
    draw("notice");
    app.view.end_notice(Cause::SettingsProblem);
    for (command, page) in [
        ("compare", Screen::Compare),
        ("edit", Screen::Editor),
        ("qr-code", Screen::Qr),
    ] {
        assert!(app.view.run_on(command, &here));
        arrive(page);
        if page == Screen::Compare {
            app.until("changes", |_| {
                window.global::<Compare>().get_changes().row_count() > 0
            });
        }
        draw(command);
        app.view.go(Screen::Clips, "");
        arrive(Screen::Clips);
        here.clips.truncate(1);
    }

    for (page, at) in [
        (Screen::Commands, ""),
        (Screen::Rules, ""),
        (Screen::Keys, ""),
        (Screen::AppKeys, ""),
        (Screen::Rules, "test"),
        (Screen::Text, ""),
        (Screen::Status, ""),
        (Screen::Groups, ""),
        (Screen::Transfer, ""),
        (Screen::Transfer, "import-file"),
        (Screen::Transfer, "export-file"),
        (Screen::Transfer, "scheduled-backup"),
        (Screen::Transfer, "backup-now"),
        (Screen::Transfer, "restore-backup"),
    ] {
        if at == "import-file" {
            app.fake.choose(Some(backup.to_path_buf()));
        }
        if at == "backup-now" {
            app.fake
                .choose(Some(backup.with_file_name("Manual backup.db")));
        }
        match (page, at) {
            (Screen::Rules, "test") => assert!(app.view.run_on("rule-test", &here)),
            (Screen::Text, _) => assert!(app.view.run_on("text-upper", &here)),
            _ => app.view.go(page, at),
        }
        arrive(page);
        app.until(&format!("{page:?} {at} content"), |_| match (page, at) {
            (Screen::Rules, "test") => window.global::<Rules>().get_steps().row_count() > 0,
            (Screen::Text, _) => !window.global::<TextTools>().get_original().text.is_empty(),
            (Screen::Groups, _) => !window.global::<Groups>().get_marked_id().is_empty(),
            (Screen::Status, _) => window.global::<Condition>().get_points().row_count() > 0,
            (Screen::Transfer, "export-file") => {
                window.global::<Transfer>().get_page() == TransferPage::Export
            }
            (Screen::Transfer, "import-file") => {
                window.global::<Transfer>().get_page() == TransferPage::Ask
            }
            (Screen::Transfer, "backup-now") => {
                window.global::<Transfer>().get_page() == TransferPage::Message
            }
            (Screen::Transfer, "restore-backup") => {
                window.global::<Transfer>().get_backups().row_count() > 0
            }
            _ => true,
        });
        settle();
        draw(&format!("{page:?}{at}"));
        if page == Screen::AppKeys {
            let list = window.global::<KeyList>();
            assert!(list.invoke_named(list.get_marked().id, "Console".into()));
            settle();
            list.invoke_record(list.get_marked().id);
            settle();
            draw("AppKeysRecording");
            list.invoke_cancel();
        }
        if page == Screen::Keys {
            window
                .window()
                .dispatch_event(slint::platform::WindowEvent::PointerMoved {
                    position: slint::LogicalPosition::new(357., 23.),
                });
            settle();
            window.global::<Describe>().invoke_show();
            assert!(
                !window
                    .global::<Describe>()
                    .get_subject()
                    .help
                    .description
                    .is_empty()
            );
            draw("help");
            window.global::<Describe>().invoke_close();
            let list = window.global::<KeyList>();
            list.invoke_record(list.get_marked().id);
            settle();
            assert!(!list.get_recording().is_empty());
            draw("hotkey");
            list.invoke_cancel();
        }
        if page == Screen::Groups {
            let groups = window.global::<Groups>();
            groups.invoke_act("delete-group".into(), groups.get_marked_id());
            app.until("delete question", |_| groups.get_step() == GroupStep::Ask);
            draw("delete");
        }
        app.view.go(Screen::Clips, "");
        arrive(Screen::Clips);
        settle();
    }

    // The backup has left the clips in memory for an empty file.
    app.copy("Meeting notes for Thursday");
    app.until("a clip", |app| !app.lines().is_empty());
    app.select(0);
    let here = app.view.marked();
    let list = window.global::<ScriptList>();
    let folder = app.dir.path().join("scripts");
    std::fs::create_dir(&folder).unwrap();
    for (name, files) in [("no scripts", &[][..]), ("scripts", &SCRIPTS)] {
        for (name, text) in files {
            std::fs::write(folder.join(name), text).unwrap();
        }
        say_yes(app.dir.path());
        if !files.is_empty() {
            std::fs::write(folder.join(NEW.0), NEW.1).unwrap();
        }
        assert!(app.view.run_on("run-script", &here));
        arrive(Screen::Scripts);
        app.until(name, |_| {
            let new = usize::from(!files.is_empty());
            !list.get_loading() && list.get_rows().row_count() == files.len() + new
        });
        settle();
        draw(name);
        if !files.is_empty() {
            list.invoke_run("no-such-function".into());
            app.until("the mistake", |_| {
                list.get_rows().iter().any(|row| row.wrong && row.can_run)
            });
            settle();
            draw("scripts mistake");
            list.invoke_run("correspondence".into());
            app.until("the question", |_| list.get_previewing());
            settle();
            draw("scripts question");
            list.invoke_discard();
            app.until("the list", |_| {
                list.get_rows().iter().all(|row| row.result != "Running")
            });
            list.invoke_look("mail to the accounts department".into());
            assert!(list.get_previewing());
            settle();
            draw("scripts first yes");
        }
        app.view.go(Screen::Clips, "");
        arrive(Screen::Clips);
    }
    assert!(app.view.run_on("script-log", &Here::default()));
    arrive(Screen::Commands);
    draw("script-log");
}

/// Every page of sync, with the longest that can stand there.
fn sync_pages(app: &App, mut draw: impl FnMut(&str)) {
    let (window, lang) = (app.window(), app.view.lang());
    let data = window.global::<Syncing>();
    let mut draw = |name: &str| {
        // What a page is made of comes when somebody asks for it.
        for _ in 0..3 {
            i_slint_backend_testing::ElementQuery::from_root(&window).find_all();
            settle();
        }
        draw(&format!("sync {name}"));
    };
    app.view.go(Screen::Sync, "");
    app.until("the screen for sync", |a| a.view.shown() == Screen::Sync);
    draw("off");
    app.view.sync.port.set(0);
    app.view.change_settings(Settings {
        sync: true,
        ..app.view.settings()
    });
    app.until("sync", |a| a.view.sync.listens().is_some());
    draw("empty");

    let peers = app.view.sync.peers().unwrap();
    let ids = [
        (
            1,
            "Computer in the reading room of the library, second floor",
        ),
        (2, "Laptop"),
    ]
    .map(|(key, name)| {
        let public = [key; 32];
        let peer = Peer {
            name: name.into(),
            public,
        };
        let id = peers.add(peer, SocketAddr::from(([192, 168, 1, key], 47_000)));
        let all = Kinds {
            text: true,
            images: true,
            files: false,
        };
        let mut switches = Switches::default();
        (switches.send, switches.receive, switches.every_copy) = (all, all, true);
        peers.set_switches(&id, switches);
        id
    });
    app.view.go(Screen::Clips, "");
    app.until("the clips", |a| a.view.shown() == Screen::Clips);
    app.view.go(Screen::Sync, "");
    app.until("the computers", |_| data.get_computers().row_count() == 2);
    draw("list");
    let not_opened = [("why", "Hoardling has no permission to open that folder")];
    data.set_notice(lang.say("sync.notice.not-opened", &not_opened).into());
    draw("notice");
    let id = ids[0].to_string();
    data.invoke_open_computer(id.as_str().into());
    draw("computer");
    data.invoke_ask_forget(id.as_str().into());
    draw("forget");
    data.invoke_pair();
    draw("role");
    data.invoke_show_code();
    app.until("the code", |_| data.get_page() == SyncPage::Offering);
    draw("offering");
    data.invoke_back();
    data.invoke_enter_code();
    data.set_address("192.168.178.300".into());
    data.set_port("99999".into());
    data.set_code("1234 567 89".into());
    for field in [SyncField::Address, SyncField::Port, SyncField::Code] {
        data.invoke_typed(field, "".into());
    }
    assert!(!data.get_address_wrong().is_empty() && !data.get_port_wrong().is_empty());
    draw("typing");
    let PairStep::Failed(late) = sync_view::expired_step(&lang) else {
        panic!("it does not fail");
    };
    data.set_message(late.into());
    data.set_again_help(hoardling::screens::sync::words(&lang, "again", ""));
    data.set_page(SyncPage::Message);
    draw("message");
    send_pages(&data, &lang, &id);
    for page in [SyncPage::SendTo, SyncPage::Warning, SyncPage::Sending] {
        data.set_page(page);
        draw(&format!("{page:?}"));
    }
}

/// What the pages for sending show.
fn send_pages(data: &Syncing, lang: &Lang, id: &str) {
    let name = "Computer in the reading room of the library, second floor";
    let row = SyncRow {
        id: id.into(),
        title: name.into(),
        note: "".into(),
        off: false,
        below: lang.say("sync.target.no-picture", &[]).into(),
    };
    data.set_targets(ModelRc::new(VecModel::from(vec![row])));
    data.set_warning_to(lang.say("sync.screen.send-to", &[("name", name)]).into());
    data.set_warning(lang.say("sync.target.unsure-clip", &[]).into());
    data.set_asked(id.into());
    data.set_sending(lang.say("sync.sending", &[("name", name)]).into());
}

const SCRIPTS: [(&str, &str); 4] = [
    (
        "correspondence.rhai",
        "// use: demand\nclip.text += \" with a longer line than fits into the window\";\n\
         clip.title = \"Correspondence and project documentation of Monday\"; clip.group = ();\n",
    ),
    ("clean-links-of-newsletters.rhai", "// use: copy\n"),
    (
        "no-such-function.rhai",
        "// use: demand\nclip.text = tidy(clip.text);\n",
    ),
    ("no use.rhai", "clip.text = ();\n"),
];

/// Nobody has said yes to it.
const NEW: (&str, &str) = (
    "mail to the accounts department.rhai",
    "// use: paste\n// Puts the name of the customer in front of an invoice.\n\
     /*\u{5d0}*/ skip(); // \u{5d1}\nlet n = \"\u{5d0}\" + 12 - 3 + \"\u{5d1}\";\n\
     if clip.text != () && matches(clip.text, \"^Invoice [0-9]+\") {\n\
     \x20   let name = run(\"customer\", clip.text);\n\
     \x20   clip.text = `${name}: ${clip.text}`;\n}\n\n\
     // A title is easier to find.\nif clip.title == () {\n\
     \x20   clip.title = \"Invoice for the accounts department\";\n}\n",
);

#[test]
fn narrow_pages_fit() {
    let screen = clip_screens::screen();
    desk::has_platform();
    let mut failures = Vec::new();
    let pictures = std::env::var_os("PICTURES");
    for look in [Look::Menu, Look::Inset, Look::Still] {
        for lang in ["en", "de"] {
            let dir = tempfile::tempdir().unwrap();
            let folder = dir
                .path()
                .join("Documents and records/Archived clipboard history from my previous computer");
            std::fs::create_dir_all(&folder).unwrap();
            let backup = folder.join("hoardling-backup-abc-000001-1700000000.db");
            let (app, here) = fixture(look, lang, &backup);
            let window = app.window();
            let mut draw = |name: &str| {
                for h in [370, 560] {
                    if h != 370 && pictures.is_none() {
                        continue;
                    }
                    // With room on the monitor, a preview opens beside the menu and makes it wider.
                    let panel = match window.global::<Clips>().get_preview_beside() {
                        true => window.global::<Menu>().get_panel() as u32,
                        false => 0,
                    };
                    let size = PhysicalSize::new(380 + panel, h);
                    screen.set_size(size);
                    clip_screens::wait(2);
                    let title = format!("{look:?}-{lang}-{h}-{name}");
                    if let Some(dir) = &pictures {
                        clip_screens::save(&screen, &Path::new(dir).join(format!("{title}.png")));
                    }
                    let mut errors = vec![];
                    check(
                        ItemRc::new_root(WindowInner::from_pub(window.window()).component()),
                        false,
                        size,
                        &mut errors,
                    );
                    if !errors.is_empty() {
                        failures.push(format!("{title} {errors:?}"));
                    }
                }
            };
            pages(&app, here, &backup, &mut draw);
            sync_pages(&app, &mut draw);
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
