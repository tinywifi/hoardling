//! The login and the reader of a computer, in memory.

use hoardling::keeper::{Ask, Keeper};
use hoardling::unlock_view::Reader;
use hoardling_sys::presence::PresenceError;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use zeroize::Zeroizing;

type Key = Zeroizing<Vec<u8>>;

#[derive(Default)]
pub struct Keep {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    login: BTreeMap<Vec<u8>, Vec<u8>>,
    reader: BTreeMap<Vec<u8>, Vec<u8>>,
    names: u64,
    login_fails: bool,
    /// What the person says to the next questions, and yes to all after those.
    answers: VecDeque<PresenceError>,
    asked: usize,
    room: Option<u64>,
}

impl State {
    fn name(&mut self) -> Vec<u8> {
        self.names += 1;
        format!("name {}", self.names).into()
    }

    fn ask(&mut self) -> Result<(), PresenceError> {
        self.asked += 1;
        self.answers.pop_front().map_or(Ok(()), Err)
    }
}

impl Keep {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether the system gives nothing back any more, as after a reset of the login.
    pub fn login_fails(&self, on: bool) {
        self.state().login_fails = on;
    }

    pub fn answers(&self, no: PresenceError) {
        self.state().answers.push_back(no);
    }

    /// The fingers have changed.
    pub fn forget_all(&self) {
        self.state().reader.clear();
    }

    pub fn asked(&self) -> usize {
        self.state().asked
    }

    /// How many keys the login and the reader have.
    pub fn kept(&self) -> (usize, usize) {
        let state = self.state();
        (state.login.len(), state.reader.len())
    }

    pub fn has_room_for(&self, bytes: u64) {
        self.state().room = Some(bytes);
    }
}

impl Keeper for Keep {
    fn keep_for_login(&self, key: &[u8]) -> io::Result<Vec<u8>> {
        let mut state = self.state();
        if state.login_fails {
            return Err(io::Error::other("the login is not there"));
        }
        let name = state.name();
        state.login.insert(name.clone(), key.into());
        Ok(name)
    }

    fn login_key(&self, line: &[u8]) -> io::Result<Key> {
        let state = self.state();
        let key = state.login.get(line).filter(|_| !state.login_fails);
        let key = key.ok_or_else(|| io::Error::other("the login does not know it"))?;
        Ok(Zeroizing::new(key.clone()))
    }

    fn forget_login(&self, line: &[u8]) -> io::Result<()> {
        self.state().login.remove(line);
        Ok(())
    }

    fn reader(&self) -> (Option<Reader>, bool) {
        (Some(Reader::TouchId), false)
    }

    fn keep_for_reader(&self, key: &[u8], _: &Ask) -> Result<Vec<u8>, PresenceError> {
        let mut state = self.state();
        state.ask()?;
        let name = state.name();
        state.reader.insert(name.clone(), key.into());
        Ok(name)
    }

    fn reader_key(&self, line: &[u8], _: &Ask) -> Result<Key, PresenceError> {
        let mut state = self.state();
        state.ask()?;
        let key = state.reader.get(line).cloned();
        let gone = || PresenceError::Gone("the fingers have changed".into());
        key.map(Zeroizing::new).ok_or_else(gone)
    }

    fn forget_reader(&self, line: &[u8]) -> Result<(), PresenceError> {
        self.state().reader.remove(line);
        Ok(())
    }

    fn free_space(&self, _: &Path) -> io::Result<u64> {
        self.state().room.ok_or(io::ErrorKind::Unsupported.into())
    }
}
