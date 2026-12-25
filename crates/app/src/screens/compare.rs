use super::{Head, Page};
use crate::lang::Lang;
use crate::view::View;
use crate::{KeyHint, MainWindow};
use std::rc::Rc;

pub struct Compare;

impl Page for Compare {
    fn head(&self, lang: &Lang) -> Head {
        Head::Title(lang.say("screens.compare", &[]))
    }

    fn show(self: Rc<Self>, _: &Rc<View>, _: &MainWindow, _: &str) {}

    fn leave(&self, _: &Rc<View>, _: &MainWindow) {}

    fn keys(&self, _: &View, _: &MainWindow) -> Vec<KeyHint> {
        Vec::new()
    }
}
