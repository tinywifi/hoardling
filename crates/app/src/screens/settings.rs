use super::{Head, Page};
use crate::lang::Lang;
use crate::view::View;
use crate::{KeyHint, MainWindow};
use slint::ComponentHandle;
use std::rc::Rc;

pub struct Settings;

impl Page for Settings {
    fn head(&self, lang: &Lang) -> Head {
        Head::Search(lang.say("screens.settings", &[]))
    }

    fn show(self: Rc<Self>, view: &Rc<View>, window: &MainWindow, _: &str) {
        let panel = window.global::<crate::Settings>();
        let lang = view.lang();
        let entry = crate::help::entry("look").unwrap();
        panel.set_sections(
            [crate::SettingsSection {
                id: "look".into(),
                label: lang.say("settings.section.look", &[]).into(),
                ..Default::default()
            }]
            .into(),
        );
        panel.set_rows(
            [crate::SettingRow {
                line: crate::SettingLine {
                    kind: crate::SettingKind::Link,
                    id: "look".into(),
                    screen: "look".into(),
                    help: crate::Help {
                        label: lang.label(entry).into(),
                        description: lang.text(entry).into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ..Default::default()
            }]
            .into(),
        );
        let weak = Rc::downgrade(view);
        panel.on_opened(move |_, screen| {
            if screen == "look"
                && let Some(view) = weak.upgrade()
            {
                view.go(crate::Screen::Look, "");
            }
        });
    }

    fn leave(&self, _: &Rc<View>, window: &MainWindow) {
        let panel = window.global::<crate::Settings>();
        panel.set_sections(Default::default());
        panel.set_rows(Default::default());
    }

    fn keys(&self, _: &View, _: &MainWindow) -> Vec<KeyHint> {
        Vec::new()
    }
}
