//! Fills the screen for sync from what `sync_run` knows, and hands over what the person does there.

use super::{Head, News, Page};
use crate::help::{self, Cost};
use crate::keymap::readable;
use crate::lang::Lang;
use crate::notice_queue::Cause;
use crate::peers::{PeerId, Peers, Switches, WhyNot, app_in_history};
use crate::sync_net::PairError;
use crate::sync_run::{self, Shown, State};
use crate::sync_view::{self, PairStep, Reach, Selected, Typed};
use crate::view::View;
use crate::worker::Job;
use crate::{
    Help, KeyHint, MainWindow, Screen, SyncAddress, SyncComputer, SyncField, SyncPage, SyncRow,
    SyncSwitch, Syncing,
};
use hoardling_core::{ClipId, Error, Kind, Row, Store};
use hoardling_sync::SyncError;
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::cell::{Cell, RefCell};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

/// Nobody needs a code for longer, and its port does not stay open for nothing.
const EXPIRES: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
pub struct Sync {
    /// It begins with pairing.
    pairs: bool,
    /// What is to be sent, if it was opened for that.
    clips: Vec<Row>,
    /// Who is marked at first.
    meant: Option<PeerId>,
    /// What decides where the clips can go, once the history has said it.
    selected: RefCell<Option<Vec<Selected>>>,
    computers: Rc<VecModel<SyncRow>>,
    targets: Rc<VecModel<SyncRow>>,
    /// The computer that has its page open.
    open: Cell<Option<PeerId>>,
    /// The pairing that is under way. The end of an earlier one means nothing.
    attempt: Cell<Option<u64>>,
    /// This computer is the one where the code is typed.
    types: Cell<bool>,
    cancel: RefCell<Arc<AtomicBool>>,
    own: RefCell<Vec<IpAddr>>,
    expiry: Timer,
    /// The clips on their way, and where they go.
    batch: Cell<Option<(u64, PeerId)>>,
    /// Where the message leads back to. None is the list of clips.
    after: Cell<Option<SyncPage>>,
    is_open: Cell<bool>,
}

/// The words of one entry of `help.rs`.
fn help_of(lang: &Lang, id: &str) -> Help {
    let Some(entry) = help::entry(id) else {
        return Help::default();
    };
    // A cost that nobody measured is not shown.
    let cost = match entry.cost {
        Cost::Measured(text) => text.to_string(),
        _ => String::new(),
    };
    Help {
        label: lang.label(entry).into(),
        description: lang.text(entry).into(),
        cost: cost.into(),
    }
}

/// `label` and `about` are keys under `sync.screen`, `about` may be empty.
pub fn words(lang: &Lang, label: &str, about: &str) -> Help {
    let say = |key: &str| lang.say(&format!("sync.screen.{key}"), &[]);
    Help {
        label: say(label).into(),
        description: if about.is_empty() {
            SharedString::new()
        } else {
            say(about).into()
        },
        cost: SharedString::new(),
    }
}

pub fn rows(lang: &Lang, peers: &Peers, reach: &Reach, now: SystemTime) -> Vec<SyncRow> {
    sync_view::machines(lang, peers, reach, now)
        .into_iter()
        .map(|row| SyncRow {
            id: row.id.to_string().into(),
            title: row.name.into(),
            note: row.reached.into(),
            off: false,
            below: format!("{} {}", row.sends, row.accepts).into(),
        })
        .collect()
}

pub fn computer(
    lang: &Lang,
    peers: &Peers,
    reach: &Reach,
    now: SystemTime,
    id: &PeerId,
) -> Option<SyncComputer> {
    let mut machines = sync_view::machines(lang, peers, reach, now).into_iter();
    let row = machines.find(|row| row.id == *id)?;
    let switches = peers.switches(id);
    Some(SyncComputer {
        id: id.to_string().into(),
        name: row.name.into(),
        reached: row.reached.into(),
        every_copy: row.every_copy.unwrap_or_default().into(),
        send_text: switches.send.text,
        send_images: switches.send.images,
        send_files: switches.send.files,
        every_copy_on: switches.every_copy,
        receive_text: switches.receive.text,
        receive_images: switches.receive.images,
        receive_files: switches.receive.files,
    })
}

/// Without any clips nothing can be picked.
pub fn targets(lang: &Lang, peers: &Peers, clips: &[Selected]) -> Vec<SyncRow> {
    sync_view::send_to(lang, peers, clips)
        .into_iter()
        .map(|target| SyncRow {
            id: target.id.to_string().into(),
            title: target.name.into(),
            note: SharedString::new(),
            off: target.goes.is_empty(),
            below: target
                .blocked
                .or(target.left_out)
                .unwrap_or_default()
                .into(),
        })
        .collect()
}

/// The answer to `computer-place` and `target-place`.
pub fn place(rows: &Rc<VecModel<SyncRow>>) -> impl Fn(SharedString) -> i32 + 'static {
    let rows = rows.clone();
    move |id| {
        let at = rows.iter().position(|row| row.id == id);
        at.map_or(-1, |at| at as i32)
    }
}

/// Everything on the screen that is always the same.
pub fn texts(window: &MainWindow, lang: &Lang) {
    let data = window.global::<Syncing>();
    let say = |key: &str| SharedString::from(lang.say(key, &[]));
    data.set_off_words(say("sync.screen.off-words"));
    data.set_sync_help(help_of(lang, "sync"));
    data.set_list_help(words(lang, "list", "list-about"));
    data.set_empty(sync_view::no_machines(lang).into());
    data.set_pair_help(help_of(lang, "pair"));
    data.set_name_help(words(lang, "name", ""));
    data.set_send_help(help_of(lang, "peer-send"));
    data.set_receive_help(help_of(lang, "peer-receive"));
    // The table has the description, which would stand there twice on its lines.
    let kinds = || model(["text", "images", "files"].map(|kind| words(lang, kind, "")));
    data.set_send_kinds(kinds());
    data.set_receive_kinds(kinds());
    data.set_every_copy_help(help_of(lang, "sync-every-copy"));
    data.set_forget_help(help_of(lang, "unpair"));
    data.set_forget_yes_help(words(lang, "forget-yes", ""));
    data.set_cancel_help(words(lang, "cancel", ""));
    data.set_back_help(words(lang, "back", ""));
    data.set_role_words(say("sync.screen.role"));
    data.set_show_help(words(lang, "show", ""));
    data.set_enter_help(words(lang, "enter", ""));
    data.set_addresses_label(say("sync.screen.addresses"));
    data.set_offer_waiting(say("sync.screen.waiting"));
    data.set_address_help(words(lang, "address", "address-about"));
    data.set_port_help(words(lang, "port", "port-about"));
    data.set_code_help(words(lang, "code", "code-about"));
    data.set_join_help(words(lang, "join", ""));
    data.set_target_help(words(lang, "targets", ""));
    data.set_anyway_help(words(lang, "anyway", ""));
}

fn model<T: Clone + 'static>(items: impl Into<Vec<T>>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items.into()))
}

/// Changes only what is different, so that the mark and the focus stay where they are.
fn put(shown: &VecModel<SyncRow>, wanted: Vec<SyncRow>) {
    for at in (0..shown.row_count()).rev() {
        let row = shown.row_data(at);
        if row.is_some_and(|row| wanted.iter().all(|new| new.id != row.id)) {
            shown.remove(at);
        }
    }
    for (at, new) in wanted.into_iter().enumerate() {
        let old = shown.iter().skip(at).position(|row| row.id == new.id);
        match old {
            Some(0) if shown.row_data(at).as_ref() == Some(&new) => {}
            Some(0) => shown.set_row_data(at, new),
            Some(below) => {
                shown.remove(at + below);
                shown.insert(at, new);
            }
            None => shown.insert(at, new),
        }
    }
}

fn wrong<T>(typed: Typed<T>) -> SharedString {
    match typed {
        Typed::Wrong(why) => why.into(),
        Typed::More | Typed::Ready(_) => SharedString::new(),
    }
}

/// What `sync_view::send_to` goes by. It takes no longer than to show the clips.
fn look_up(store: &Store, clips: &[Row]) -> Result<Vec<Selected>, Error> {
    let look = |clip: &Row| {
        // One that is gone by now is told once its turn to be sent comes.
        let details = store.details(clip.id)?;
        let is_text = clip.kind == Kind::Text;
        let picture = is_text && {
            let formats = store.formats(clip.id)?;
            formats.iter().any(|format| format.name == "image/png")
        };
        Ok(Selected {
            kind: clip.kind,
            apps: vec![app_in_history(clip.source_app.as_deref())],
            wipe: details.as_ref().is_some_and(|known| known.wipe_after_paste),
            expires: details
                .as_ref()
                .is_some_and(|known| known.expires_at.is_some()),
            received: details.is_some_and(|known| known.received_from.is_some()),
            picture,
        })
    };
    clips.iter().map(look).collect()
}

/// For the key of one computer, which needs no list unless there is something to ask.
pub(crate) fn send_to_one(view: &Rc<View>, clips: Vec<Row>, to: PeerId) {
    view.send(Job::Read(Box::new(move |store| {
        // The person has heard of a history that is closed.
        let Some(selected) = store.map(|store| look_up(store, &clips)) else {
            return Box::new(|_| {});
        };
        Box::new(move |view| {
            let (lang, Some(peers)) = (view.lang(), view.sync.peers()) else {
                return;
            };
            let Ok(selected) = selected else {
                return view.tell(Cause::NotDone, &sync_view::why_not(&lang, WhyNot::NotRead));
            };
            let mut targets = sync_view::send_to(&lang, &peers, &selected).into_iter();
            let Some(target) = targets.find(|target| target.id == to) else {
                return view.tell(
                    Cause::NotDone,
                    &sync_view::why_not(&lang, WhyNot::NotPaired),
                );
            };
            if target.warning.is_some() {
                let mut page = Sync::with(clips);
                page.meant = Some(to);
                return view.go_with(Screen::Sync, Rc::new(page));
            }
            if let Some(why) = target.blocked.as_ref().or(target.left_out.as_ref()) {
                view.tell(Cause::NotDone, why);
            }
            let clips = these(&clips, &target.goes);
            if !clips.is_empty() {
                sync_run::send_by_hand(view, to, &clips);
            }
        })
    })));
}

fn these(clips: &[Row], goes: &[usize]) -> Vec<ClipId> {
    let clips = goes.iter().filter_map(|at| clips.get(*at));
    clips.map(|clip| clip.id).collect()
}

fn open_page(view: &View) -> Option<(Rc<Sync>, MainWindow)> {
    let page = view.find_page::<Sync>(|page| page.is_open.get());
    page.zip(view.window())
}

/// The page that waits for this pairing.
fn pairing(view: &View, number: u64) -> Option<(Rc<Sync>, MainWindow)> {
    open_page(view).filter(|(page, _)| page.attempt.get() == Some(number))
}

/// Something has changed that this screen can show.
pub(crate) fn refresh(view: &Rc<View>) {
    if let Some((page, window)) = open_page(view) {
        page.fill(view, &window);
        view.keys_changed();
    }
    view.show_status();
}

/// The clips of this number have come to their end.
pub(crate) fn sent(view: &Rc<View>, number: u64, said: Option<String>) {
    let is_theirs = |page: &Sync| page.batch.get().is_some_and(|(theirs, _)| theirs == number);
    let page = view.find_page::<Sync>(is_theirs);
    if let Some(page) = &page {
        page.batch.take();
    }
    let open = page.filter(|page| page.is_open.get()).zip(view.window());
    match (open, said) {
        (Some((page, window)), Some(said)) => {
            page.after.take();
            page.say(&window, &view.lang(), &said, false, false);
        }
        // It went to a computer that has just been forgotten.
        (Some((page, window)), None) => window.global::<Syncing>().set_page(page.root()),
        (None, Some(said)) => view.tell(Cause::Done, &said),
        (None, None) => {}
    }
    view.keys_changed();
    view.let_go();
}

pub(crate) fn connected(view: &Rc<View>, number: u64) {
    if let Some((page, window)) = pairing(view, number) {
        page.expiry.stop();
        page.step(view, &window, sync_view::connected_step(&view.lang()));
    }
}

pub(crate) fn offered(view: &Rc<View>, number: u64, shown: io::Result<Shown>) {
    let Some((page, window)) = pairing(view, number) else {
        return;
    };
    match shown {
        Ok(shown) => page.offer(view, &window, &shown),
        Err(e) => {
            let Some(peers) = view.sync.peers() else {
                return;
            };
            let why = Err(PairError::Sync(SyncError::Io(e)));
            let step = sync_view::offer_ended_step(&view.lang(), &peers, &why);
            page.step(view, &window, step);
        }
    }
}

pub(crate) fn own(view: &Rc<View>, own: Vec<IpAddr>) {
    if let Some((page, _)) = open_page(view) {
        page.own.replace(own);
    }
}

/// `id` is that of the new computer. Such a pairing holds, also if nobody waits for it any more.
pub(crate) fn paired(view: &Rc<View>, number: u64, id: Option<PeerId>, step: PairStep) {
    if let Some((page, window)) = pairing(view, number) {
        if let Some(id) = id {
            let data = window.global::<Syncing>();
            data.set_marked(id.to_string().into());
            data.set_marked_target(id.to_string().into());
        }
        page.open.set(id);
        page.step(view, &window, step);
    } else if let (Some(_), PairStep::Done(said) | PairStep::Failed(said)) = (id, step) {
        view.tell(Cause::Done, &said);
    }
}

impl Sync {
    pub(crate) fn pairing() -> Sync {
        Sync {
            pairs: true,
            ..Sync::default()
        }
    }

    pub(crate) fn with(clips: Vec<Row>) -> Sync {
        Sync {
            clips,
            ..Sync::default()
        }
    }

    /// Where Back leads in the end.
    fn root(&self) -> SyncPage {
        if self.clips.is_empty() {
            SyncPage::List
        } else {
            SyncPage::SendTo
        }
    }

    /// What it opens with.
    fn start(&self, view: &View) -> SyncPage {
        match view.sync.state() {
            State::Runs if self.batch.get().is_some() => SyncPage::Sending,
            State::Runs if self.pairs => SyncPage::Role,
            State::Runs => self.root(),
            State::Off | State::Starting | State::Elevated | State::Broken => SyncPage::Off,
        }
    }

    fn fill(&self, view: &Rc<View>, window: &MainWindow) {
        let (data, lang, run) = (window.global::<Syncing>(), view.lang(), &view.sync);
        let (trouble, notice) = (run.trouble(), run.notice());
        data.set_off_words(if trouble.is_empty() {
            lang.say("sync.screen.off-words", &[]).into()
        } else {
            trouble.as_str().into()
        });
        let is_about_folder = trouble.is_empty() && notice.folder;
        data.set_folder_help(if is_about_folder {
            Help {
                label: lang.say("sync.button.open-folder", &[]).into(),
                ..Help::default()
            }
        } else {
            Help::default()
        });
        data.set_notice(if trouble.is_empty() {
            notice.text.into()
        } else {
            trouble.into()
        });

        let Some(peers) = run.peers() else {
            self.retire(view, window);
            return data.set_page(SyncPage::Off);
        };
        let now = SystemTime::now();
        put(
            &self.computers,
            run.with_reach(|reach| rows(&lang, &peers, reach, now)),
        );
        if !self.clips.is_empty() {
            let selected = self.selected.borrow();
            let selected = selected.as_deref().unwrap_or_default();
            put(&self.targets, targets(&lang, &peers, selected));
        }
        if let Some((_, to)) = self.batch.get() {
            let sending = sync_view::sending(&lang, &peers, &to);
            data.set_sending(sending.unwrap_or_default().into());
        }
        if let Some(id) = self.open.get() {
            match run.with_reach(|reach| computer(&lang, &peers, reach, now, &id)) {
                Some(computer) => data.set_computer(computer),
                None => {
                    self.open.take();
                    if matches!(data.get_page(), SyncPage::Computer | SyncPage::Forget) {
                        data.set_page(self.root());
                    }
                }
            }
        }
        if data.get_page() == SyncPage::Off {
            data.set_page(self.start(view));
        }
    }

    fn open_computer(&self, view: &Rc<View>, window: &MainWindow, id: &str) {
        self.open.set(PeerId::parse(id));
        self.fill(view, window);
        if self.open.get().is_some() {
            window.global::<Syncing>().set_page(SyncPage::Computer);
        }
    }

    fn ask_forget(&self, view: &Rc<View>, window: &MainWindow, id: &str) {
        let question = PeerId::parse(id).zip(view.sync.peers());
        let question =
            question.and_then(|(id, peers)| sync_view::remove_question(&view.lang(), &peers, &id));
        if let Some(question) = question {
            let data = window.global::<Syncing>();
            data.set_forget_question(question.into());
            data.set_page(SyncPage::Forget);
        }
    }

    fn forget(&self, view: &Rc<View>, window: &MainWindow, id: &str) {
        self.open.take();
        window.global::<Syncing>().set_page(self.root());
        if let Some(id) = PeerId::parse(id) {
            sync_run::forget(view, id);
        }
    }

    fn say(&self, window: &MainWindow, lang: &Lang, text: &str, busy: bool, again: bool) {
        let data = window.global::<Syncing>();
        data.set_message(text.into());
        data.set_busy(busy);
        data.set_again_help(if again {
            words(lang, "again", "")
        } else {
            Help::default()
        });
        data.set_page(SyncPage::Message);
    }

    fn step(&self, view: &Rc<View>, window: &MainWindow, step: PairStep) {
        let (text, busy, again) = match step {
            // It has a page of its own.
            PairStep::Offering { .. } => return,
            PairStep::Waiting(text) => (text, true, false),
            PairStep::Done(text) => (text, false, false),
            PairStep::Failed(text) => (text, false, true),
        };
        if !busy {
            self.retire(view, window);
        }
        // What a new computer gets and may send is to be looked at.
        let after = if again {
            SyncPage::Role
        } else {
            SyncPage::Computer
        };
        self.after.set(Some(after));
        self.say(window, &view.lang(), &text, busy, again);
    }

    /// Ends a pairing. What still comes of it is not for this page.
    fn retire(&self, view: &View, window: &MainWindow) {
        self.expiry.stop();
        self.cancel.borrow().store(true, Ordering::Relaxed);
        if self.attempt.take().is_some() && !self.types.get() {
            sync_run::end_offer(view);
        }
        let data = window.global::<Syncing>();
        data.set_code_shown("".into());
        data.set_port_shown("".into());
        data.set_addresses(ModelRc::default());
    }

    fn show_code(&self, view: &Rc<View>, window: &MainWindow) {
        self.retire(view, window);
        self.types.set(false);
        self.attempt.set(Some(sync_run::offer(view)));
    }

    fn offer(self: &Rc<Self>, view: &Rc<View>, window: &MainWindow, shown: &Shown) {
        let ips: Vec<IpAddr> = shown.addresses.iter().map(|one| one.ip.into()).collect();
        let step = sync_view::offer_step(&view.lang(), &ips, shown.port, &shown.code);
        let PairStep::Offering { offer, hint } = step else {
            return self.step(view, window, step);
        };
        let data = window.global::<Syncing>();
        let addresses = offer.addresses.into_iter().map(|address| {
            let mut known = shown.addresses.iter();
            let one = known.find(|one| one.ip.to_string() == address);
            SyncAddress {
                connection: one.map_or("", |one| one.name.as_str()).into(),
                address: address.into(),
            }
        });
        data.set_addresses(model(addresses.collect::<Vec<_>>()));
        data.set_port_shown(offer.port.into());
        data.set_code_shown(offer.code.into());
        data.set_offer_hint(hint.into());
        data.set_page(SyncPage::Offering);
        let (page, view) = (Rc::downgrade(self), Rc::downgrade(view));
        self.expiry.start(TimerMode::SingleShot, EXPIRES, move || {
            let Some((page, view)) = page.upgrade().zip(view.upgrade()) else {
                return;
            };
            if let Some(window) = view.window().filter(|_| page.is_open.get()) {
                page.step(&view, &window, sync_view::expired_step(&view.lang()));
                view.keys_changed();
            }
        });
    }

    fn enter_code(&self, view: &Rc<View>, window: &MainWindow) {
        let data = window.global::<Syncing>();
        data.set_address("".into());
        data.set_port("".into());
        sync_run::ask_own_addresses(view);
        self.type_again(window);
    }

    /// The address is mostly still right.
    fn type_again(&self, window: &MainWindow) {
        self.types.set(true);
        let data = window.global::<Syncing>();
        data.set_code("".into());
        data.set_address_wrong("".into());
        data.set_port_wrong("".into());
        data.set_code_wrong("".into());
        data.set_join_locked(true);
        data.set_page(SyncPage::Typing);
    }

    fn typed(&self, view: &View, window: &MainWindow, field: SyncField) {
        let (data, lang) = (window.global::<Syncing>(), view.lang());
        let address = sync_view::typed_address(&lang, &data.get_address(), &self.own.borrow());
        let port = sync_view::typed_port(&lang, &data.get_port());
        let code = sync_view::typed_code(&lang, &data.get_code());
        let is_ready = matches!(
            (&address, &port, &code),
            (Typed::Ready(_), Typed::Ready(_), Typed::Ready(_))
        );
        data.set_join_locked(!is_ready);
        match field {
            SyncField::Address => data.set_address_wrong(wrong(address)),
            SyncField::Port => data.set_port_wrong(wrong(port)),
            SyncField::Code => data.set_code_wrong(wrong(code)),
        }
    }

    fn join(&self, view: &Rc<View>, window: &MainWindow) {
        let (data, lang) = (window.global::<Syncing>(), view.lang());
        let address = sync_view::typed_address(&lang, &data.get_address(), &self.own.borrow());
        let port = sync_view::typed_port(&lang, &data.get_port());
        let code = sync_view::typed_code(&lang, &data.get_code());
        let (Typed::Ready(ip), Typed::Ready(port), Typed::Ready(code)) = (address, port, code)
        else {
            return;
        };
        self.retire(view, window);
        let cancel = Arc::<AtomicBool>::default();
        self.cancel.replace(cancel.clone());
        let to = SocketAddr::new(ip.into(), port);
        self.attempt
            .set(Some(sync_run::join(view, to, code, cancel)));
        self.step(view, window, sync_view::waiting_step(&lang));
    }

    fn again(&self, view: &Rc<View>, window: &MainWindow) {
        if self.types.get() {
            self.type_again(window);
        } else {
            self.show_code(view, window);
        }
    }

    fn back(&self, view: &Rc<View>, window: &MainWindow) {
        let data = window.global::<Syncing>();
        let to = match data.get_page() {
            SyncPage::Computer | SyncPage::Role => self.root(),
            SyncPage::Forget => SyncPage::Computer,
            SyncPage::Offering | SyncPage::Typing => SyncPage::Role,
            SyncPage::Message if data.get_busy() && self.types.get() => {
                self.retire(view, window);
                return self.type_again(window);
            }
            SyncPage::Message if data.get_busy() => SyncPage::Role,
            SyncPage::Message => match self.after.get() {
                Some(page) => page,
                None => return view.go(Screen::Clips, ""),
            },
            SyncPage::Warning => SyncPage::SendTo,
            SyncPage::Off | SyncPage::List | SyncPage::SendTo | SyncPage::Sending => return,
        };
        self.retire(view, window);
        data.set_page(to);
    }

    /// `is_sure`: the person has read the warning.
    fn pick(&self, view: &Rc<View>, window: &MainWindow, id: &str, is_sure: bool) {
        let (data, lang) = (window.global::<Syncing>(), view.lang());
        let Some((to, peers)) = PeerId::parse(id).zip(view.sync.peers()) else {
            return;
        };
        let target = {
            let selected = self.selected.borrow();
            let selected = selected.as_deref().unwrap_or_default();
            let mut targets = sync_view::send_to(&lang, &peers, selected).into_iter();
            targets.find(|target| target.id == to)
        };
        let clips = target.as_ref().map(|one| these(&self.clips, &one.goes));
        let Some((target, clips)) = target.zip(clips.filter(|clips| !clips.is_empty())) else {
            // It was forgotten, or a switch was turned off, since the list was made.
            self.fill(view, window);
            return data.set_page(self.root());
        };
        if let Some(warning) = target.warning.filter(|_| !is_sure) {
            let name = [("name", target.name.as_str())];
            data.set_warning_to(lang.say("sync.screen.send-to", &name).into());
            data.set_warning(warning.into());
            data.set_asked(id.into());
            return data.set_page(SyncPage::Warning);
        }
        let number = sync_run::send_by_hand(view, to, &clips);
        self.batch.set(Some((number, to)));
        self.fill(view, window);
        data.set_page(SyncPage::Sending);
    }

    fn connect(self: &Rc<Self>, view: &Rc<View>, window: &MainWindow) {
        let data = window.global::<Syncing>();
        macro_rules! on {
            ($callback:ident, |$page:ident, $view:ident, $window:ident $(, $arg:ident)*| $does:expr) => {{
                let (page, view) = (Rc::downgrade(self), Rc::downgrade(view));
                let window = window.as_weak();
                data.$callback(move |$($arg),*| {
                    let open = (page.upgrade(), view.upgrade(), window.upgrade());
                    let (Some($page), Some($view), Some($window)) = open else {
                        return;
                    };
                    $does;
                    // The list and the other pages take different keys.
                    $view.keys_changed();
                });
            }};
        }
        on!(on_turn, |_page, view, _window, on| sync_run::turn(
            &view, on
        ));
        on!(on_open_folder, |_page, view, _window| {
            sync_run::open_folder(&view)
        });
        on!(on_open_computer, |page, view, window, id| {
            page.open_computer(&view, &window, &id)
        });
        on!(on_rename, |_page, view, _window, id, name| {
            if let Some(id) = PeerId::parse(&id) {
                sync_run::rename(&view, id, &name);
            }
        });
        on!(on_switched, |_page, view, _window, id, which, on| {
            if let Some(id) = PeerId::parse(&id) {
                sync_run::switch(&view, id, move |all| *one_of(all, which) = on);
            }
        });
        on!(on_ask_forget, |page, view, window, id| {
            page.ask_forget(&view, &window, &id)
        });
        on!(on_forget, |page, view, window, id| {
            page.forget(&view, &window, &id)
        });
        on!(on_pair, |_page, view, window| {
            window.global::<Syncing>().set_page(SyncPage::Role)
        });
        on!(on_show_code, |page, view, window| {
            page.show_code(&view, &window)
        });
        on!(on_enter_code, |page, view, window| {
            page.enter_code(&view, &window)
        });
        on!(on_typed, |page, view, window, field, _text| {
            page.typed(&view, &window, field)
        });
        on!(on_join, |page, view, window| page.join(&view, &window));
        on!(on_again, |page, view, window| page.again(&view, &window));
        on!(on_back, |page, view, window| page.back(&view, &window));
        on!(on_pick, |page, view, window, id| {
            page.pick(&view, &window, &id, false)
        });
        on!(on_send_anyway, |page, view, window, id| {
            page.pick(&view, &window, &id, true)
        });
        on!(on_cancel_send, |page, view, _window| {
            if let Some((number, _)) = page.batch.get() {
                sync_run::cancel(&view, number);
            }
        });
    }
}

fn one_of(all: &mut Switches, which: SyncSwitch) -> &mut bool {
    match which {
        SyncSwitch::SendText => &mut all.send.text,
        SyncSwitch::SendImages => &mut all.send.images,
        SyncSwitch::SendFiles => &mut all.send.files,
        SyncSwitch::EveryCopy => &mut all.every_copy,
        SyncSwitch::ReceiveText => &mut all.receive.text,
        SyncSwitch::ReceiveImages => &mut all.receive.images,
        SyncSwitch::ReceiveFiles => &mut all.receive.files,
    }
}

impl Page for Sync {
    fn head(&self, lang: &Lang) -> Head {
        Head::Title(lang.say("screens.sync", &[]))
    }

    fn show(self: Rc<Self>, view: &Rc<View>, window: &MainWindow, _: &str) {
        self.is_open.set(true);
        self.connect(view, window);
        texts(window, &view.lang());
        let data = window.global::<Syncing>();
        data.set_computers(self.computers.clone().into());
        data.on_computer_place(place(&self.computers));
        data.set_targets(self.targets.clone().into());
        data.on_target_place(place(&self.targets));
        if let Some(id) = self.meant {
            data.set_marked_target(id.to_string().into());
        }
        // Not where another page was left.
        data.set_page(SyncPage::Off);
        self.fill(view, window);
        if self.clips.is_empty() || self.selected.borrow().is_some() {
            return;
        }
        let clips = self.clips.clone();
        view.ask(
            &*self,
            move |store| look_up(store, &clips),
            |view, page: &Sync, found| match found {
                Some(Ok(selected)) => {
                    page.selected.replace(Some(selected));
                    refresh(view);
                }
                Some(Err(_)) => {
                    let why = sync_view::why_not(&view.lang(), WhyNot::NotRead);
                    view.tell(Cause::NotDone, &why);
                }
                None => {}
            },
        );
    }

    fn hide(&self, view: &Rc<View>, window: &MainWindow) {
        self.retire(view, window);
        window.global::<Syncing>().set_code("".into());
    }

    fn leave(&self, view: &Rc<View>, window: &MainWindow) {
        let data = window.global::<Syncing>();
        if data.get_page() == SyncPage::List {
            view.sync.forget_notice();
        }
        self.is_open.set(false);
        self.retire(view, window);
        self.open.take();
        self.computers.clear();
        self.targets.clear();
        data.set_address("".into());
        data.set_port("".into());
        data.set_code("".into());
        data.set_message("".into());
        data.set_notice("".into());
    }

    fn keys(&self, view: &View, window: &MainWindow) -> Vec<KeyHint> {
        let rows = match window.global::<Syncing>().get_page() {
            SyncPage::List => &self.computers,
            SyncPage::SendTo => &self.targets,
            _ => return Vec::new(),
        };
        if rows.row_count() == 0 {
            return Vec::new();
        }
        vec![KeyHint {
            key: readable("Enter").into(),
            action: view.lang().say("screens.choose", &[]).into(),
            ..KeyHint::default()
        }]
    }

    fn escape(&self, window: &MainWindow) -> bool {
        window.global::<Syncing>().invoke_escape()
    }

    /// What was sent goes on, and its end is told.
    fn stays(&self) -> bool {
        self.batch.get().is_some()
    }

    fn follow(&self, view: &Rc<View>, window: &MainWindow, news: News) {
        if news == News::Settings {
            texts(window, &view.lang());
            self.fill(view, window);
        }
    }
}
