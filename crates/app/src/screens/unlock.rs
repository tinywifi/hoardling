use super::{Head, Page};
use crate::lang::Lang;
use crate::lock_run;
use crate::unlock_view::{self, Words};
use crate::view::View;
use crate::{Help, KeyHint, MainWindow, Screen, UnlockPage as Shown};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::rc::Rc;

pub struct Unlock;

impl Page for Unlock {
    fn head(&self, lang: &Lang) -> Head {
        Head::Title(lang.say("screens.unlock", &[]))
    }

    fn show(self: Rc<Self>, view: &Rc<View>, window: &MainWindow, _: &str) {
        if let Some(shown) = lock_run::view_of(view) {
            fill(window, &shown);
        }
    }

    fn leave(&self, _: &Rc<View>, window: &MainWindow) {
        window.global::<crate::Unlock>().invoke_leave();
    }

    fn keys(&self, _: &View, _: &MainWindow) -> Vec<KeyHint> {
        Vec::new()
    }

    fn escape(&self, window: &MainWindow) -> bool {
        window.global::<crate::Unlock>().invoke_escape()
    }
}

/// The page says something else now, if it is there.
pub(crate) fn refresh(view: &Rc<View>) {
    let Some(window) = view.window().filter(|_| view.shown() == Screen::Unlock) else {
        return;
    };
    if let Some(shown) = lock_run::view_of(view) {
        fill(&window, &shown);
        view.keys_changed();
    }
}

fn fill(window: &MainWindow, view: &unlock_view::View) {
    let data = window.global::<crate::Unlock>();
    let help = |words: &Words| Help {
        label: words.label.as_str().into(),
        description: words.about.as_str().into(),
        cost: SharedString::new(),
    };
    data.set_notice(view.notice.as_str().into());
    let lines: Vec<SharedString> = view.lines.iter().map(SharedString::from).collect();
    data.set_lines(ModelRc::new(VecModel::from(lines)));
    data.set_failed(view.failed);
    data.set_waiting_words(view.waiting.as_str().into());
    data.set_back_help(help(&view.back));
    data.set_more_help(help(&view.more));
    data.set_again_help(help(&view.again));
    data.set_folder_help(help(&view.folder));
    data.set_use_copy_help(help(&view.use_copy));
    data.set_copy_is_best(view.copy_is_best);
    data.set_backup_help(help(&view.backup));
    data.set_aside_help(help(&view.aside));
    data.set_aside_yes_help(help(&view.aside_yes));
    data.set_password_help(help(&view.password));
    data.set_show_help(help(&view.show));
    data.set_unlock_help(help(&view.unlock));
    data.set_forgot_help(help(&view.forgot));
    data.set_use_presence_help(help(&view.use_reader));
    data.set_login_help(help(&view.login));
    data.set_login_on(view.login_on);
    data.set_login_problem(view.login_problem.as_str().into());
    data.set_presence_help(help(&view.reader));
    data.set_presence_on(view.reader_on);
    data.set_presence_problem(view.reader_problem.as_str().into());
    data.set_change_help(help(&view.change));
    data.set_off_help(help(&view.off));
    data.set_old_needed(view.old_needed);
    data.set_old_help(help(&view.old));
    data.set_new_help(help(&view.new));
    data.set_repeat_help(help(&view.repeat));
    data.set_encrypt_help(help(&view.encrypt));
    data.set_change_yes_help(help(&view.change_yes));
    data.set_off_yes_help(help(&view.off_yes));
    data.set_checking_words(view.checking.as_str().into());
    data.set_empty_words(view.empty.as_str().into());
    data.set_differ_words(view.differ.as_str().into());
    data.set_forget_words(view.forget.as_str().into());
    data.set_page(match view.page {
        unlock_view::Page::Locked => Shown::Locked,
        unlock_view::Page::Shut => Shown::Shut,
        unlock_view::Page::Readable => Shown::Readable,
        unlock_view::Page::Aside => Shown::Aside,
        unlock_view::Page::Home => Shown::Home,
        unlock_view::Page::KeyLost => Shown::KeyLost,
        unlock_view::Page::On => Shown::On,
        unlock_view::Page::Change => Shown::Change,
        unlock_view::Page::Off => Shown::Off,
        unlock_view::Page::Running => Shown::Running,
        unlock_view::Page::Message => Shown::Message,
    });
}
