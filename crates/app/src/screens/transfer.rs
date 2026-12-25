use super::{Head, Page};
use crate::lang::Lang;
use crate::view::View;
use crate::{KeyHint, MainWindow};
use slint::ComponentHandle;
use std::rc::Rc;

pub struct Transfer;

impl Page for Transfer {
    fn head(&self, lang: &Lang) -> Head {
        Head::Title(lang.say("screens.transfer", &[]))
    }

    fn show(self: Rc<Self>, _: &Rc<View>, _: &MainWindow, _: &str) {}

    fn leave(&self, _: &Rc<View>, _: &MainWindow) {}

    fn keys(&self, _: &View, _: &MainWindow) -> Vec<KeyHint> {
        Vec::new()
    }

    fn escape(&self, window: &MainWindow) -> bool {
        window.global::<crate::Transfer>().invoke_escape()
    }
}
