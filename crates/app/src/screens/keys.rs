use super::{Head, Page};
use crate::lang::Lang;
use crate::view::View;
use crate::{KeyHint, MainWindow};
use slint::ComponentHandle;
use std::rc::Rc;

pub struct Keys;

impl Page for Keys {
    fn head(&self, lang: &Lang) -> Head {
        Head::Search(lang.say("screens.keys", &[]))
    }

    fn show(self: Rc<Self>, _: &Rc<View>, _: &MainWindow, _: &str) {}

    fn leave(&self, _: &Rc<View>, window: &MainWindow) {
        window.global::<crate::KeyList>().invoke_cancel();
    }

    fn keys(&self, _: &View, _: &MainWindow) -> Vec<KeyHint> {
        Vec::new()
    }
}
