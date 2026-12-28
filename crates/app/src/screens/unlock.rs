use super::{Head, Page};
use crate::keymap::readable;
use crate::lang::Lang;
use crate::lock_run;
use crate::unlock_view::{self, Words};
use crate::view::View;
use crate::{Help, KeyHint, MainWindow, Screen, UnlockPage as Shown};
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::rc::Rc;

pub struct Unlock;

impl Page for Unlock {
    fn head(&self, lang: &Lang) -> Head {
        Head::Title(lang.say("screens.unlock", &[]))
    }

    fn show(self: Rc<Self>, view: &Rc<View>, window: &MainWindow, at: &str) {
        connect(view, window);
        lock_run::opens(view, at);
        if let Some(shown) = lock_run::view_of(view) {
            fill(window, &shown);
        }
        let data = window.global::<crate::Unlock>();
        data.set_asking(view.lock.is_asking());
        if view.lock.is_at_work() || view.lock.was_wrong() {
            data.invoke_start_check();
        } else {
            data.invoke_end_check("".into());
        }
        if view.lock.was_wrong() {
            // The answer came while nobody looked. The page sees only a check that ends while it is there.
            view.later(|view| lock_run::say_wrong(view));
        }
    }

    fn leave(&self, view: &Rc<View>, window: &MainWindow) {
        window.global::<crate::Unlock>().invoke_leave();
        lock_run::left(view);
    }

    fn keys(&self, view: &View, window: &MainWindow) -> Vec<KeyHint> {
        let lang = view.lang();
        let hint = |key: &str, does: &str| KeyHint {
            key: readable(key).into(),
            action: lang.say(&format!("unlock.key.{does}"), &[]).into(),
            ..KeyHint::default()
        };
        let data = window.global::<crate::Unlock>();
        if data.get_checking() {
            return Vec::new();
        }
        let is_gone = !data.get_again_help().label.is_empty();
        let next = hint("Tab", "next");
        match data.get_page() {
            Shown::Locked if is_gone => vec![hint("Enter", "start")],
            Shown::Locked => vec![hint("Enter", "unlock")],
            Shown::Shut => vec![hint("Enter", "again")],
            Shown::Home => vec![hint("Space", "switch"), next],
            Shown::On => vec![hint("Enter", "encrypt"), next],
            Shown::Change => vec![hint("Enter", "change"), next],
            Shown::Off => vec![hint("Enter", "off"), next],
            Shown::Readable | Shown::KeyLost | Shown::Aside | Shown::Running | Shown::Message => {
                Vec::new()
            }
        }
    }

    fn escape(&self, window: &MainWindow) -> bool {
        window.global::<crate::Unlock>().invoke_escape()
    }
}

fn connect(view: &Rc<View>, window: &MainWindow) {
    let data = window.global::<crate::Unlock>();
    let weak = Rc::downgrade(view);
    macro_rules! on {
        ($on:ident, |$view:ident $(, $arg:ident)*| $does:expr) => {{
            let weak = weak.clone();
            data.$on(move |$($arg),*| match weak.upgrade() {
                Some($view) => $does,
                None => Default::default(),
            });
        }};
    }
    on!(on_unlock, |view, password| lock_run::unlock(
        &view, &password
    ));
    on!(on_use_presence, |view| lock_run::ask(&view));
    on!(on_again, |view| lock_run::again(&view));
    on!(on_open_folder, |view| lock_run::open_folder(&view));
    on!(on_use_copy, |view| lock_run::use_copy(&view));
    on!(on_choose_backup, |view| lock_run::choose_backup(&view));
    on!(on_go_on, |view| lock_run::go_on(&view));
    on!(on_ask_aside, |view| lock_run::ask_aside(&view));
    on!(on_start_new, |view| lock_run::start_new(&view));
    on!(on_login, |view, on| lock_run::set_login(&view, on));
    on!(on_presence, |view, on| lock_run::set_reader(&view, on));
    on!(on_open, |view, page| lock_run::open_page(&view, page));
    on!(on_encrypt, |view, password| lock_run::encrypt(
        &view, &password
    )
    .into());
    on!(on_change, |view, present, new| lock_run::change(
        &view, &present, &new
    )
    .into());
    on!(on_decrypt, |view, password| lock_run::decrypt(
        &view, &password
    ));
    on!(on_more, |view| lock_run::more(&view));
    on!(on_back, |view| lock_run::back(&view));
    let weak = window.as_weak();
    // Slint has switched the input method on a moment ago, and that one would show the letters.
    let entered = move || {
        if let Some(window) = weak.upgrade() {
            window
                .window()
                .with_winit_window(|window| window.set_ime_allowed(false));
        }
    };
    window.global::<crate::Passwords>().on_entered(entered);
}

fn shown(view: &View) -> Option<MainWindow> {
    view.window().filter(|_| view.shown() == Screen::Unlock)
}

/// The page says something else now, if it is there.
pub(crate) fn refresh(view: &View) {
    if let (Some(window), Some(shown)) = (shown(view), lock_run::view_of(view)) {
        fill(&window, &shown);
        view.keys_changed();
    }
}

/// Something runs that a click must not overtake.
pub(crate) fn start_check(view: &View) {
    if let Some(window) = shown(view) {
        window.global::<crate::Unlock>().invoke_start_check();
        view.keys_changed();
    }
}

/// It is over. `wrong` is why the password was not taken, or empty.
pub(crate) fn end_check(view: &View, wrong: &str) {
    if let Some(window) = shown(view) {
        let data = window.global::<crate::Unlock>();
        data.invoke_end_check(wrong.into());
        view.keys_changed();
    }
}

/// The question of the system takes the keyboard, and on older Windows it opens under a window that is on
/// top.
pub(crate) fn show_asking(view: &View) {
    let Some(window) = shown(view) else { return };
    let data = window.global::<crate::Unlock>();
    let asks = view.lock.is_asking();
    if data.get_asking() == asks {
        return;
    }
    data.set_asking(asks);
    let on_top = view.settings().on_top;
    if on_top {
        let _ = crate::opening::with_handle(&window, |handle| {
            handle.map(|handle| hoardling_sys::window::raise(handle, !asks, false))
        });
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
    data.set_opening_other(view.opening_other);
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
