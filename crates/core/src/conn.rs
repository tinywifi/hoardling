//! The connection of a history. Once SQLCipher has met a page that it cannot decrypt, it refuses
//! every other page on that connection, although a new one can read them. The end of a long value
//! can even come back as zeros without an error. So nobody holds the connection itself: whoever
//! needs it hands its work to `run`, which looks at the connection afterwards.
use crate::lock::{self, DbKey, LockError};
use crate::search::StopAt;
use crate::store::{Error, tune};
use rusqlite::config::DbConfig;
use rusqlite::{Connection, MAIN_DB, OpenFlags, ffi};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

// Makes a new connection ready for use.
pub(crate) type SetUp = fn(&mut Connection, &Conn) -> Result<(), Error>;

pub(crate) struct Conn {
    // Empty after `close`, or if the history could not be opened again. The next `run` tries it
    // once more.
    open: RefCell<Option<Connection>>,
    opened: Cell<u64>,
    // None for a history in memory.
    path: Option<PathBuf>,
    // None for a readable history. Damage does not end its connection.
    key: Option<DbKey>,
    flags: OpenFlags,
    set_up: SetUp,
    // The damaged or lost history whose place this one takes if it is new.
    pub(crate) aside: Option<PathBuf>,
    // For `Opened`, from the first time that it was opened.
    pub(crate) created: Cell<bool>,
    pub(crate) saved_before_update: RefCell<Option<PathBuf>>,
    // Whether what comes next is a step that nobody waits for.
    pub(crate) in_step: bool,
    pub(crate) stop_at: StopAt,
}

impl Conn {
    pub(crate) fn open(
        path: Option<&Path>,
        key: Option<DbKey>,
        flags: OpenFlags,
        aside: Option<PathBuf>,
        set_up: SetUp,
    ) -> Result<Conn, Error> {
        let mut conn = Conn {
            open: RefCell::new(None),
            opened: Cell::new(0),
            path: path.map(Path::to_owned),
            key,
            flags,
            set_up,
            aside,
            created: Cell::new(false),
            saved_before_update: RefCell::new(None),
            in_step: false,
            stop_at: StopAt::default(),
        };
        conn.open = RefCell::new(Some(conn.connect()?));
        // A history that is gone later on must not come back as an empty one.
        conn.flags.remove(OpenFlags::SQLITE_OPEN_CREATE);
        Ok(conn)
    }

    /// For a history that was set aside. SQLite puts the log of a history into it when it closes it,
    /// unless the history was opened only for reading.
    pub(crate) fn to_read(path: &Path, key: Option<DbKey>) -> Result<Conn, Error> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY;
        Conn::open(Some(path), key, flags, None, |_, _| Ok(()))
    }

    fn connect(&self) -> Result<Connection, Error> {
        let mut conn = match &self.path {
            Some(path) => Connection::open_with_flags(path, self.flags)?,
            None => Connection::open_in_memory()?,
        };
        match self.make_ready(&mut conn) {
            Err(Error::Db(_) | Error::Lock(LockError::Db(_))) if lock::is_out_of_room(&conn) => {
                Err(LockError::DriveFull.into())
            }
            ready => ready.map(|()| conn),
        }
    }

    fn make_ready(&self, conn: &mut Connection) -> Result<(), Error> {
        tune(conn, self.in_step)?;
        // Closing the last connection copies the log into the history. If that cannot be opened, no
        // file may change.
        let no_copy = DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE;
        if let Some(key) = &self.key {
            conn.set_db_config(no_copy, true)?;
            key.apply(conn)?;
        }
        lock::step(11);
        (self.set_up)(conn, self)?;
        if self.key.is_some() {
            conn.set_db_config(no_copy, false)?;
        }
        self.opened.set(self.opened.get() + 1);
        Ok(())
    }

    /// Does the work on a connection that can be used. All statements and transactions have to end
    /// within it. If it has met a page of an encrypted history that cannot be decrypted, the answer
    /// is the error for damage whatever came of the work, and the history is open again by then. So
    /// whoever wants to go on after damage does that outside, and with another `run`.
    pub(crate) fn run<T>(
        &self,
        work: impl FnOnce(&Connection) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.open_again()?;
        let open = self.open.borrow();
        let Some(conn) = &*open else {
            return Err(damage().into());
        };
        let done = work(conn);
        if self.key.is_none() || is_alive(conn) {
            return done;
        }
        drop(open);
        // Within the work of another `run`, that one opens it again.
        if let Ok(mut open) = self.open.try_borrow_mut() {
            // Before the old one is closed: the last to close copies the whole log.
            let again = self.connect();
            *open = None;
            *open = Some(again?);
        }
        Err(damage().into())
    }

    /// The same question as after each `run`, for work that goes through many clips and does not
    /// write. It costs nothing as long as all is well.
    pub(crate) fn is_lost(&self, conn: &Connection) -> bool {
        // SQLCipher sets this when it gives up. A file can also be read-only from the start.
        self.key.is_some() && conn.is_readonly(MAIN_DB).unwrap_or(true) && !is_alive(conn)
    }

    /// How many times the history was opened. What SQLite counts for one connection says nothing
    /// about the next.
    pub(crate) fn times_opened(&self) -> u64 {
        self.opened.get()
    }

    /// Also goes for a connection that is opened again within the step.
    pub(crate) fn set_in_step(&mut self, on: bool) -> Result<(), Error> {
        self.in_step = on;
        if let Some(conn) = self.open.get_mut() {
            tune(conn, on)?;
        }
        Ok(())
    }

    pub(crate) fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub(crate) fn key(&self) -> Option<&DbKey> {
        self.key.as_ref()
    }

    pub(crate) fn set_key(&mut self, key: Option<DbKey>) {
        self.key = key;
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open.borrow().is_some()
    }

    /// So that the files can be changed. Not for a history in memory, which would be gone.
    pub(crate) fn close(&mut self) {
        self.open.replace(None);
    }

    pub(crate) fn open_again(&self) -> Result<(), Error> {
        if !self.is_open() {
            let again = self.connect()?;
            self.open.replace(Some(again));
        }
        Ok(())
    }

    // For the hooks that a test sets.
    #[cfg(test)]
    pub(crate) fn raw(&mut self) -> &mut Connection {
        self.open.get_mut().as_mut().unwrap()
    }
}

// Asked anew each time. A cached statement would go on giving its first answer.
fn is_alive(conn: &Connection) -> bool {
    let status = conn.query_row("PRAGMA cipher_status", [], |r| r.get::<_, String>(0));
    status.is_ok_and(|status| status == "1")
}

pub(crate) fn damage() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_CORRUPT), None)
}
