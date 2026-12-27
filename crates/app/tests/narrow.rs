//! The real window, including the footer and notices. Set PICTURES to save both heights.
mod clip_screens;
mod desk;

use desk::{App, HOTKEY, capture, settle};
use hoardling::{
    Clips, Compare, Condition, Describe, Frame, GroupStep, Groups, KeyList, Menu, Rules, Screen,
    TextTools, Transfer, TransferPage,
    commands::Here,
    notice_queue::Cause,
    settings::{Look, Settings},
};
use hoardling_core::{Added, Store};
use i_slint_backend_testing::ElementHandle;
use i_slint_core::{
    item_rendering::{PlainOrStyledText, RenderString},
    items::{ComplexText, Flickable, ItemRc, SimpleText, StyledTextItem, TextInput},
    window::WindowInner,
};
use slint::{ComponentHandle, Model, PhysicalSize};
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
    let scroll = scroll || item.downcast::<Flickable>().is_some();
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
}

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
            let draw = |name: &str| {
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
            pages(&app, here, &backup, draw);
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
