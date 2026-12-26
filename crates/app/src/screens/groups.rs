use super::{Head, Page};
use crate::lang::Lang;
use crate::view::View;
use crate::{GroupStep, KeyHint, MainWindow};
use slint::ComponentHandle;
use std::rc::Rc;

pub struct Groups;

impl Page for Groups {
    fn head(&self, lang: &Lang) -> Head {
        Head::Search(lang.say("screens.groups", &[]))
    }

    fn show(self: Rc<Self>, _: &Rc<View>, _: &MainWindow, _: &str) {}

    fn leave(&self, _: &Rc<View>, window: &MainWindow) {
        self.escape(window);
    }

    fn keys(&self, _: &View, _: &MainWindow) -> Vec<KeyHint> {
        Vec::new()
    }

    fn escape(&self, window: &MainWindow) -> bool {
        let groups = window.global::<crate::Groups>();
        let asks = groups.get_step() != GroupStep::Pick;
        if asks {
            groups.invoke_left();
        }
        asks
    }

    fn run(&self, window: &MainWindow, id: &str, held: bool) -> bool {
        let groups = window.global::<crate::Groups>();
        groups.invoke_run(id.into(), held)
    }
}
