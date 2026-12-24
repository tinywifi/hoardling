use crate::cli::{Command, MAX_TEXT};
use std::fs;
use std::io::{self, Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

const PROTOCOL: u8 = 1;

// Leaves room for the name of the command in front of the longest text.
const MAX_MESSAGE: usize = MAX_TEXT + 1024;

const RETRY: Duration = Duration::from_millis(20);

/// How long the server waits for a client to send or to take one message.
const MESSAGE_LIMIT: Duration = Duration::from_secs(2);

/// How long a client waits for its turn. A stuck client can take two message
/// limits, and the one after it should still be served.
const TURN_LIMIT: Duration = Duration::from_secs(6);

const ANSWER_LIMIT: Duration = Duration::from_secs(10);

/// For commands that go through a whole file.
const FILE_ANSWER_LIMIT: Duration = Duration::from_secs(10 * 60);

/// What a command has to say, or why it failed.
pub type Answer = Result<String, String>;

pub enum Claim {
    First(Server),
    Running(Client),
}

pub struct Server(os::Server);

pub struct Client(os::Client);

/// Finds out whether a Hoardling with this data folder is already running, and
/// takes its place if not. The place is free again when the server is dropped
/// or the process ends.
pub fn claim(dir: &Path) -> io::Result<Claim> {
    fs::create_dir_all(dir)?;
    // The same folder can be written in many ways. Some Windows drives cannot
    // resolve their paths, and those have to do with the full one.
    let dir = dir.canonicalize().or_else(|_| std::path::absolute(dir))?;
    os::claim(&dir)
}

impl Server {
    /// Answers commands on a thread of its own, one after the other, for as
    /// long as the process runs. `on` holds up every later command, and since
    /// release builds abort on a panic, it must not panic.
    pub fn listen(mut self, on: impl Fn(Command) -> Answer + Send + 'static) -> io::Result<()> {
        thread::Builder::new()
            .name("commands".into())
            .spawn(move || {
                loop {
                    let served = self.0.next(|stream| {
                        let _ = converse(stream, &on);
                    });
                    if served.is_err() {
                        thread::sleep(RETRY);
                    }
                }
            })
            .map(drop)
    }
}

fn converse(stream: &mut os::Stream, on: &impl Fn(Command) -> Answer) -> io::Result<()> {
    stream.until = Instant::now() + MESSAGE_LIMIT;
    // Clients send nothing before they see this. One that gave up waiting has
    // left no command behind that would run later.
    stream.write_all(&[PROTOCOL])?;
    let answer = match read_message(stream) {
        Ok((name, argument)) => run(&name, argument, on),
        Err(e) if e.kind() == io::ErrorKind::InvalidData => Err(e.to_string()),
        Err(e) => return Err(e),
    };
    stream.until = Instant::now() + MESSAGE_LIMIT;
    match &answer {
        Ok(text) => write_message(stream, "ok", text),
        Err(text) => write_message(stream, "error", text),
    }
}

fn run(name: &str, argument: String, on: &impl Fn(Command) -> Answer) -> Answer {
    let command = Command::from_parts(name, argument)?;
    catch_unwind(AssertUnwindSafe(|| on(command)))
        .unwrap_or_else(|_| Err("Hoardling could not finish this command".into()))
}

impl Client {
    /// Hands a command to the Hoardling that is running and waits for its
    /// answer.
    pub fn send(&self, command: &Command) -> io::Result<Answer> {
        match self.exchange(command) {
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Err(io::Error::new(
                e.kind(),
                "Hoardling ended before it could answer",
            )),
            done => done,
        }
    }

    fn exchange(&self, command: &Command) -> io::Result<Answer> {
        let argument = command.argument().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "the name of the file is not valid text",
            )
        })?;
        let mut stream = self.connect()?;
        let mut version = [0];
        stream.read_exact(&mut version)?;
        if version != [PROTOCOL] {
            return Err(io::Error::other("another version of Hoardling is running"));
        }
        write_message(&mut stream, command.name(), &argument)?;

        stream.until = Instant::now()
            + match command {
                Command::Export(_) | Command::Import(_) | Command::Backup(_) => FILE_ANSWER_LIMIT,
                _ => ANSWER_LIMIT,
            };
        match read_message(&mut stream) {
            Ok((word, text)) if word == "ok" => Ok(Ok(text)),
            Ok((_, text)) => Ok(Err(text)),
            // It may be gone before its answer is out.
            Err(e) if *command == Command::Quit && e.kind() == io::ErrorKind::UnexpectedEof => {
                Ok(Ok(String::new()))
            }
            Err(e) => Err(e),
        }
    }

    fn connect(&self) -> io::Result<os::Stream> {
        let until = Instant::now() + TURN_LIMIT;
        loop {
            match self.0.connect(until) {
                Err(e) if os::not_ready(&e) => {
                    time_left(until)?;
                    thread::sleep(RETRY);
                }
                done => return done,
            }
        }
    }
}

// A message is its length in four bytes, a word, a line break and a text. The
// word is the name of the command, or "ok" or "error" in an answer.
fn write_message(to: &mut impl Write, word: &str, text: &str) -> io::Result<()> {
    let length = word.len() + 1 + text.len();
    if length > MAX_MESSAGE {
        return Err(too_long());
    }
    let mut start = (length as u32).to_le_bytes().to_vec();
    start.extend_from_slice(word.as_bytes());
    start.push(b'\n');
    to.write_all(&start)?;
    to.write_all(text.as_bytes())
}

fn read_message(from: &mut impl Read) -> io::Result<(String, String)> {
    let mut length = [0; 4];
    from.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length) as usize;
    if length > MAX_MESSAGE {
        return Err(too_long());
    }
    // Grows with what arrives, not with what was announced.
    let mut bytes = Vec::new();
    from.take(length as u64).read_to_end(&mut bytes)?;
    if bytes.len() < length {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    str::from_utf8(&bytes)
        .ok()
        .and_then(|message| message.split_once('\n'))
        .map(|(word, text)| (word.to_string(), text.to_string()))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "the message makes no sense"))
}

fn too_long() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "the message is too long")
}

fn timed_out() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "Hoardling did not answer in time, it may be busy",
    )
}

/// In milliseconds and never 0, or an error once the time is up.
fn time_left(until: Instant) -> io::Result<u32> {
    match until.checked_duration_since(Instant::now()) {
        Some(left) if !left.is_zero() => Ok(left.as_millis() as u32 + 1),
        _ => Err(timed_out()),
    }
}

#[cfg(unix)]
mod os {
    use super::*;
    use std::fs::{DirBuilder, File, Permissions, TryLockError};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;

    const SOCKET: &str = "socket";

    // The limit on macOS, with the closing zero. Linux allows four more.
    const MAX_SOCKET_PATH: usize = 104;

    pub struct Server {
        listener: UnixListener,
        path: PathBuf,
        // Held for as long as this is the first instance. The system lets go
        // of it even after a crash.
        _lock: File,
    }

    pub struct Client {
        path: PathBuf,
    }

    pub struct Stream {
        socket: UnixStream,
        pub until: Instant,
    }

    pub fn claim(dir: &Path) -> io::Result<Claim> {
        let folder = private_folder(dir)?;
        let path = folder.join(SOCKET);
        let lock = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(folder.join("lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Ok(Claim::Running(super::Client(Client { path })));
            }
            Err(TryLockError::Error(e)) => return Err(e),
        }
        // Somebody may have deleted the lock file of a running instance, so
        // the socket only goes once nobody answers there.
        match UnixStream::connect(&path) {
            Ok(_) => return Ok(Claim::Running(super::Client(Client { path }))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => fs::remove_file(&path)?,
            Err(e) => return Err(e),
        }
        let listener = UnixListener::bind(&path)?;
        fs::set_permissions(&path, Permissions::from_mode(0o600))?;
        Ok(Claim::First(super::Server(Server {
            listener,
            path,
            _lock: lock,
        })))
    }

    /// The folder for the socket and the lock, which only we can enter. It is
    /// inside the data folder unless that makes the path of the socket too
    /// long. Then it is in /tmp, under a name that every start arrives at.
    pub fn private_folder(dir: &Path) -> io::Result<PathBuf> {
        // SAFETY: always succeeds and touches no memory.
        let user = unsafe { libc::geteuid() };
        let mut folder = dir.join("run");
        if folder.join(SOCKET).as_os_str().len() >= MAX_SOCKET_PATH {
            let name = blake3::hash(dir.as_os_str().as_encoded_bytes()).to_hex();
            folder = PathBuf::from(format!("/tmp/hoardling-{user}-{}", &name[..32]));
        }
        match DirBuilder::new().mode(0o700).create(&folder) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
        let found = fs::symlink_metadata(&folder)?;
        if !found.is_dir() || found.uid() != user {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} is not a folder of this user", folder.display()),
            ));
        }
        fs::set_permissions(&folder, Permissions::from_mode(0o700))?;
        Ok(folder)
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    impl Server {
        pub fn next(&mut self, talk: impl FnOnce(&mut Stream)) -> io::Result<()> {
            let (socket, _) = self.listener.accept()?;
            talk(&mut Stream::new(socket, Instant::now())?);
            Ok(())
        }
    }

    impl Client {
        pub fn connect(&self, until: Instant) -> io::Result<Stream> {
            Stream::new(UnixStream::connect(&self.path)?, until)
        }
    }

    /// The first instance has its lock before it has its socket.
    pub fn not_ready(e: &io::Error) -> bool {
        matches!(
            e.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
        )
    }

    impl Stream {
        // Waits with poll, because macOS refuses to set a time limit on a
        // socket whose other side has already closed.
        fn new(socket: UnixStream, until: Instant) -> io::Result<Stream> {
            socket.set_nonblocking(true)?;
            Ok(Stream { socket, until })
        }

        fn when_ready(
            &mut self,
            event: libc::c_short,
            mut attempt: impl FnMut(&mut UnixStream) -> io::Result<usize>,
        ) -> io::Result<usize> {
            loop {
                let left = time_left(self.until)?;
                match attempt(&mut self.socket) {
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    done => return done,
                }
                let mut poll = libc::pollfd {
                    fd: self.socket.as_raw_fd(),
                    events: event,
                    revents: 0,
                };
                // SAFETY: points to one entry, and the socket stays open.
                if unsafe { libc::poll(&mut poll, 1, left as libc::c_int) } < 0 {
                    let e = io::Error::last_os_error();
                    if e.kind() != io::ErrorKind::Interrupted {
                        return Err(e);
                    }
                }
            }
        }
    }

    impl Read for Stream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.when_ready(libc::POLLIN, |socket| socket.read(buf))
        }
    }

    impl Write for Stream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.when_ready(libc::POLLOUT, |socket| socket.write(buf))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
}

#[cfg(windows)]
mod os {
    use super::*;
    use std::ffi::c_void;
    use std::fs::File;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_OPERATION_ABORTED,
        ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, HANDLE, HLOCAL, LocalFree,
        WAIT_OBJECT_0, WIN32_ERROR,
    };
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
    };
    use windows::Win32::Security::{
        GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile,
        SECURITY_IDENTIFICATION, WriteFile,
    };
    use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, GetCurrentProcess, INFINITE, OpenProcessToken, WaitForSingleObject,
    };
    use windows::core::{HSTRING, PCWSTR, PWSTR};

    const BUFFER: u32 = 64 * 1024;

    // The only instance of the pipe. It is reused for every client, so the
    // name is never free for another program to take.
    pub struct Server(pub Stream);

    pub struct Client {
        pub name: String,
        pub user: String,
    }

    pub struct Stream {
        pipe: OwnedHandle,
        done: OwnedHandle,
        pub until: Instant,
    }

    pub fn claim(dir: &Path) -> io::Result<Claim> {
        let user = current_user()?;
        let folder = blake3::hash(dir.as_os_str().as_encoded_bytes()).to_hex();
        let name = format!(r"\\.\pipe\hoardling-{user}-{}", &folder[..32]);
        // Names the owner, because the pipe of an elevated process would
        // otherwise belong to all administrators.
        match create(&name, &format!("O:{user}D:P(A;;GA;;;{user})")) {
            Ok(pipe) => {
                let stream = Stream::new(pipe, Instant::now())?;
                Ok(Claim::First(super::Server(Server(stream))))
            }
            Err(e) if is(&e, ERROR_ACCESS_DENIED) || is(&e, ERROR_PIPE_BUSY) => {
                Ok(Claim::Running(super::Client(Client { name, user })))
            }
            Err(e) => Err(e),
        }
    }

    /// Fails if there is a pipe with this name, whoever made it.
    pub fn create(name: &str, rights: &str) -> io::Result<OwnedHandle> {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the descriptor lives until the pipe is made, and the new
        // handle has no other owner.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &HSTRING::from(rights),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )?;
            let descriptor = Allocated(descriptor.0);
            let security = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor.0,
                bInheritHandle: false.into(),
            };
            let pipe = CreateNamedPipeW(
                &HSTRING::from(name),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                BUFFER,
                BUFFER,
                0,
                Some(&security),
            );
            if pipe.is_invalid() {
                return Err(io::Error::last_os_error());
            }
            Ok(OwnedHandle::from_raw_handle(pipe.0))
        }
    }

    impl Server {
        pub fn next(&mut self, talk: impl FnOnce(&mut Stream)) -> io::Result<()> {
            let stream = &mut self.0;
            let joined = match stream.finish(INFINITE, |pipe, state| {
                // SAFETY: see `finish`.
                unsafe { ConnectNamedPipe(pipe, Some(state)) }
            }) {
                // The client was quicker than this call.
                Err(e) if is(&e, ERROR_PIPE_CONNECTED) => Ok(()),
                joined => joined.map(drop),
            };
            if joined.is_ok() {
                talk(stream);
                // Disconnecting throws away what the client has not read yet,
                // so let it hang up first.
                let _ = stream.read(&mut [0]);
            }
            // SAFETY: the pipe is open for as long as `stream` is.
            let _ = unsafe { DisconnectNamedPipe(stream.handle()) };
            joined
        }
    }

    impl Client {
        pub fn connect(&self, until: Instant) -> io::Result<Stream> {
            let pipe = File::options()
                .read(true)
                .write(true)
                .custom_flags(FILE_FLAG_OVERLAPPED.0)
                // Whoever made the pipe may learn who we are, but not act as us.
                .security_qos_flags(SECURITY_IDENTIFICATION.0)
                .open(&self.name)
                .map_err(|e| {
                    if is(&e, ERROR_ACCESS_DENIED) {
                        not_ours()
                    } else {
                        e
                    }
                })?;
            let stream = Stream::new(pipe.into(), until)?;
            // Any program could have taken the name before we started.
            if owner(stream.handle())? != self.user {
                return Err(not_ours());
            }
            Ok(stream)
        }
    }

    fn not_ours() -> io::Error {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Hoardling is already running as an administrator or another user",
        )
    }

    /// The pipe is busy with another client.
    pub fn not_ready(e: &io::Error) -> bool {
        is(e, ERROR_PIPE_BUSY)
    }

    impl Stream {
        fn new(pipe: OwnedHandle, until: Instant) -> io::Result<Stream> {
            // SAFETY: the new handle has no other owner.
            let done = unsafe {
                let event = CreateEventW(None, true, false, PCWSTR::null())?;
                OwnedHandle::from_raw_handle(event.0)
            };
            Ok(Stream { pipe, done, until })
        }

        pub fn handle(&self) -> HANDLE {
            HANDLE(self.pipe.as_raw_handle())
        }

        /// Starts an operation and waits until it is over or, after `limit`
        /// milliseconds, cancelled. What it uses only has to live that long.
        fn finish(
            &self,
            limit: u32,
            start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> windows::core::Result<()>,
        ) -> io::Result<usize> {
            let mut state = OVERLAPPED {
                hEvent: HANDLE(self.done.as_raw_handle()),
                ..Default::default()
            };
            let state = &raw mut state;
            let mut moved = 0;
            match start(self.handle(), state).map_err(io::Error::from) {
                Err(e) if !is(&e, ERROR_IO_PENDING) => return Err(e),
                _ => {}
            }
            // SAFETY: both handles belong to `self`, and the last call returns
            // only when the system is done with `state` and the buffer.
            let result = unsafe {
                if WaitForSingleObject(HANDLE(self.done.as_raw_handle()), limit) != WAIT_OBJECT_0 {
                    let _ = CancelIoEx(self.handle(), Some(state));
                }
                GetOverlappedResult(self.handle(), state, &mut moved, true)
            };
            match result.map_err(io::Error::from) {
                Err(e) if is(&e, ERROR_OPERATION_ABORTED) => Err(timed_out()),
                result => result.map(|()| moved as usize),
            }
        }
    }

    impl Read for Stream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let result = self.finish(time_left(self.until)?, |pipe, state| {
                // SAFETY: see `finish`.
                unsafe { ReadFile(pipe, Some(buf), None, Some(state)) }
            });
            match result {
                Err(e) if is(&e, ERROR_BROKEN_PIPE) || is(&e, ERROR_PIPE_NOT_CONNECTED) => Ok(0),
                result => result,
            }
        }
    }

    impl Write for Stream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.finish(time_left(self.until)?, |pipe, state| {
                // SAFETY: see `finish`.
                unsafe { WriteFile(pipe, Some(buf), None, Some(state)) }
            })
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn is(e: &io::Error, code: WIN32_ERROR) -> bool {
        e.raw_os_error() == Some(code.0 as i32)
    }

    fn current_user() -> io::Result<String> {
        let mut token = HANDLE::default();
        // The account and its longest possible id take 84 bytes. Whole words,
        // because the answer starts with a pointer.
        let mut account = [0u64; 16];
        let mut length = 0;
        // SAFETY: the size given is that of `account`, which outlives its use.
        unsafe {
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
            let token = OwnedHandle::from_raw_handle(token.0);
            GetTokenInformation(
                HANDLE(token.as_raw_handle()),
                TokenUser,
                Some(account.as_mut_ptr().cast()),
                size_of_val(&account) as u32,
                &mut length,
            )?;
            id_text((*account.as_ptr().cast::<TOKEN_USER>()).User.Sid)
        }
    }

    fn owner(pipe: HANDLE) -> io::Result<String> {
        let mut id = PSID::default();
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `id` points into the descriptor, which is freed after its use.
        unsafe {
            GetSecurityInfo(
                pipe,
                SE_KERNEL_OBJECT,
                OWNER_SECURITY_INFORMATION,
                Some(&mut id),
                None,
                None,
                None,
                Some(&mut descriptor),
            )
            .ok()?;
            let _descriptor = Allocated(descriptor.0);
            id_text(id)
        }
    }

    /// # Safety
    /// `id` must point to a valid security identifier.
    unsafe fn id_text(id: PSID) -> io::Result<String> {
        let mut text = PWSTR::null();
        // SAFETY: the text is copied before it is freed.
        unsafe {
            ConvertSidToStringSidW(id, &mut text)?;
            let _text = Allocated(text.0.cast());
            text.to_string().map_err(io::Error::other)
        }
    }

    pub struct Allocated(pub *mut c_void);

    impl Drop for Allocated {
        fn drop(&mut self) {
            // SAFETY: the system allocated it for us, and it is freed once.
            unsafe {
                LocalFree(Some(HLOCAL(self.0)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Barrier, mpsc};

    fn first(dir: &Path) -> Server {
        match claim(dir).unwrap() {
            Claim::First(server) => server,
            Claim::Running(_) => panic!("somebody else was first"),
        }
    }

    fn running(dir: &Path) -> Client {
        match claim(dir).unwrap() {
            Claim::First(_) => panic!("nobody was first"),
            Claim::Running(client) => client,
        }
    }

    fn echo(command: Command) -> Answer {
        Ok(format!("{command:?}"))
    }

    // A connection whose other side has said hello, for messages that
    // `Client::send` would never write.
    fn greeted(client: &Client) -> os::Stream {
        let mut stream = client.connect().unwrap();
        let mut version = [0];
        stream.read_exact(&mut version).unwrap();
        assert_eq!(version, [PROTOCOL]);
        stream
    }

    #[test]
    fn second_start_reaches_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let (tell, told) = mpsc::channel();
        first(dir.path())
            .listen(move |command| {
                let answer = match command {
                    Command::Search(_) => Err("nothing found".to_string()),
                    _ => Ok("line\nline".to_string()),
                };
                tell.send(command).unwrap();
                answer
            })
            .unwrap();

        let second = running(dir.path());
        let start = Command::Start { hidden: false };
        assert_eq!(second.send(&start).unwrap(), Ok("line\nline".into()));
        assert_eq!(told.recv().unwrap(), start);

        let add = Command::Add("a\nb\0c \u{1f980}".repeat(100_000));
        assert!(second.send(&add).unwrap().is_ok());
        assert!(told.recv().unwrap() == add);

        let search = Command::Search("x".into());
        let answer = running(dir.path()).send(&search).unwrap();
        assert_eq!(answer, Err("nothing found".into()));
    }

    #[test]
    fn a_start_during_the_first_ones_start_waits_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let server = first(dir.path());
        let client = running(dir.path());
        let sent = thread::spawn(move || client.send(&Command::Show));
        thread::sleep(Duration::from_millis(300));
        server.listen(echo).unwrap();
        assert_eq!(sent.join().unwrap().unwrap(), Ok("show".into()));
    }

    #[test]
    fn only_one_of_many_starts_is_first() {
        let dir = tempfile::tempdir().unwrap();
        for _ in 0..20 {
            let gate = Barrier::new(8);
            let claims: Vec<Claim> = thread::scope(|scope| {
                let starts: Vec<_> = (0..8)
                    .map(|_| {
                        scope.spawn(|| {
                            gate.wait();
                            claim(dir.path()).unwrap()
                        })
                    })
                    .collect();
                starts.into_iter().map(|s| s.join().unwrap()).collect()
            });
            let firsts = claims.iter().filter(|c| matches!(c, Claim::First(_)));
            assert_eq!(firsts.count(), 1);
        }
    }

    #[test]
    fn each_folder_has_its_own_instance() {
        let dir = tempfile::tempdir().unwrap();
        let one = dir.path().join("one");
        let _one = first(&one);
        let _two = first(&dir.path().join("two"));
        // The same folder, written another way.
        running(&one.join("..").join("one"));
    }

    #[test]
    fn a_first_that_ended_makes_room() {
        let dir = tempfile::tempdir().unwrap();
        drop(first(dir.path()));
        first(dir.path()).listen(echo).unwrap();
        let answer = running(dir.path()).send(&Command::Hide).unwrap();
        assert_eq!(answer, Ok("hide".into()));
    }

    #[test]
    fn oversized_message_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        first(dir.path()).listen(echo).unwrap();
        let client = running(dir.path());

        let error = client
            .send(&Command::Add("a".repeat(MAX_MESSAGE)))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);

        let mut stream = greeted(&client);
        let length = MAX_MESSAGE as u32 + 1;
        stream.write_all(&length.to_le_bytes()).unwrap();
        let (word, text) = read_message(&mut stream).unwrap();
        assert_eq!(word, "error");
        assert!(text.contains("too long"), "{text}");
        drop(stream);

        assert!(client.send(&Command::Show).unwrap().is_ok());
    }

    #[test]
    fn nonsense_does_not_reach_the_app() {
        let dir = tempfile::tempdir().unwrap();
        first(dir.path())
            .listen(|command| panic!("{command:?} got through"))
            .unwrap();
        let client = running(dir.path());
        for message in [
            &b"show"[..],
            b"\xff\xfe\n",
            b"later\n",
            b"copy\n0",
            b"export\nrelative",
        ] {
            let mut stream = greeted(&client);
            let length = message.len() as u32;
            stream.write_all(&length.to_le_bytes()).unwrap();
            stream.write_all(message).unwrap();
            let (word, text) = read_message(&mut stream).unwrap();
            assert_eq!(word, "error", "{message:?}");
            assert!(!text.contains("could not finish"), "{message:?}");
        }
    }

    #[test]
    fn a_slow_client_does_not_shut_out_the_next() {
        let dir = tempfile::tempdir().unwrap();
        first(dir.path()).listen(echo).unwrap();
        let client = running(dir.path());
        let mut slow = greeted(&client);
        // One byte at a time, so no single wait is ever long.
        thread::spawn(move || {
            while slow.write_all(&[1]).is_ok() {
                thread::sleep(Duration::from_millis(400));
            }
        });
        assert_eq!(client.send(&Command::Show).unwrap(), Ok("show".into()));
    }

    #[test]
    fn a_client_that_gave_up_is_not_obeyed_later() {
        let dir = tempfile::tempdir().unwrap();
        let server = first(dir.path());
        let client = running(dir.path());
        let started = Instant::now();
        let error = client.send(&Command::Paste(1)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < TURN_LIMIT + Duration::from_secs(2));

        let (tell, told) = mpsc::channel();
        server
            .listen(move |command| {
                tell.send(command).unwrap();
                Ok(String::new())
            })
            .unwrap();
        client.send(&Command::Show).unwrap().unwrap();
        assert_eq!(told.try_iter().collect::<Vec<_>>(), [Command::Show]);
    }

    #[test]
    fn a_panic_in_one_command_does_not_end_the_server() {
        let dir = tempfile::tempdir().unwrap();
        first(dir.path())
            .listen(|command| match command {
                Command::Pause => panic!("a bug in one command"),
                command => echo(command),
            })
            .unwrap();
        let client = running(dir.path());
        assert!(client.send(&Command::Pause).unwrap().is_err());
        assert_eq!(client.send(&Command::Show).unwrap(), Ok("show".into()));
    }

    #[test]
    fn quitting_before_the_answer_is_no_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut server = first(dir.path());
        let client = running(dir.path());
        thread::spawn(move || {
            for _ in 0..2 {
                let _ = server.0.next(|stream| {
                    stream.until = Instant::now() + Duration::from_millis(500);
                    stream.write_all(&[PROTOCOL]).unwrap();
                    read_message(stream).unwrap();
                });
            }
        });
        assert_eq!(client.send(&Command::Quit).unwrap(), Ok(String::new()));
        let error = client.send(&Command::Show).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[cfg(unix)]
    mod unix {
        use super::*;
        use std::os::unix::fs::{PermissionsExt, symlink};
        use std::os::unix::net::UnixListener;

        fn mode(path: &Path) -> u32 {
            fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
        }

        #[test]
        fn other_users_cannot_connect() {
            let dir = tempfile::tempdir().unwrap();
            let open = fs::Permissions::from_mode(0o777);
            fs::set_permissions(dir.path(), open.clone()).unwrap();
            fs::create_dir(dir.path().join("run")).unwrap();
            fs::set_permissions(dir.path().join("run"), open).unwrap();
            let _server = first(dir.path());
            assert_eq!(mode(&dir.path().join("run")), 0o700);
            assert_eq!(mode(&dir.path().join("run/socket")), 0o600);
            assert_eq!(mode(&dir.path().join("run/lock")), 0o600);
        }

        #[test]
        fn a_folder_that_leads_elsewhere_is_refused() {
            let dir = tempfile::tempdir().unwrap();
            let elsewhere = tempfile::tempdir().unwrap();
            symlink(elsewhere.path(), dir.path().join("run")).unwrap();
            let error = claim(dir.path()).err().unwrap();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        }

        #[test]
        fn stale_socket_is_replaced() {
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir(dir.path().join("run")).unwrap();
            // Dropping a listener leaves its file, as a crash does.
            drop(UnixListener::bind(dir.path().join("run/socket")).unwrap());
            first(dir.path()).listen(echo).unwrap();
            let answer = running(dir.path()).send(&Command::Show).unwrap();
            assert_eq!(answer, Ok("show".into()));
        }

        #[test]
        fn a_socket_that_answers_is_never_replaced() {
            let dir = tempfile::tempdir().unwrap();
            first(dir.path()).listen(echo).unwrap();
            fs::remove_file(dir.path().join("run/lock")).unwrap();
            let answer = running(dir.path()).send(&Command::Show).unwrap();
            assert_eq!(answer, Ok("show".into()));
        }

        #[test]
        fn a_long_folder_name_works() {
            let parent = tempfile::tempdir().unwrap();
            let dir = parent.path().join("long name ".repeat(12));
            first(&dir).listen(echo).unwrap();
            let folder = os::private_folder(&dir.canonicalize().unwrap()).unwrap();
            let answer = running(&dir).send(&Command::Show);
            let mode = mode(&folder);
            fs::remove_dir_all(&folder).unwrap();
            assert_eq!(answer.unwrap(), Ok("show".into()));
            assert_eq!(mode, 0o700);
            assert!(!folder.starts_with(parent.path()));
        }
    }

    #[cfg(windows)]
    mod windows {
        use super::*;
        use ::windows::Win32::Foundation::HANDLE;
        use ::windows::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW,
            ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW,
            GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
        };
        use ::windows::Win32::Security::{
            CREATE_RESTRICTED_TOKEN_FLAGS, CreateRestrictedToken, DACL_SECURITY_INFORMATION,
            ImpersonateLoggedOnUser, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
            RevertToSelf, SID_AND_ATTRIBUTES, TOKEN_DUPLICATE, TOKEN_IMPERSONATE, TOKEN_QUERY,
        };
        use ::windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
        use ::windows::core::{HSTRING, PWSTR};
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

        fn text(descriptor: PSECURITY_DESCRIPTOR) -> String {
            let mut text = PWSTR::null();
            unsafe {
                ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    descriptor,
                    SDDL_REVISION_1,
                    OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                    &mut text,
                    None,
                )
                .unwrap();
                let _descriptor = os::Allocated(descriptor.0);
                let _text = os::Allocated(text.0.cast());
                text.to_string().unwrap()
            }
        }

        fn rights(pipe: HANDLE) -> String {
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            unsafe {
                GetSecurityInfo(
                    pipe,
                    SE_KERNEL_OBJECT,
                    OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                    None,
                    None,
                    None,
                    None,
                    Some(&mut descriptor),
                )
                .ok()
                .unwrap();
            }
            text(descriptor)
        }

        // Windows shortens some names, so what we expect has to go through it.
        fn as_windows_writes(rights: &str) -> String {
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    &HSTRING::from(rights),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    None,
                )
                .unwrap();
            }
            text(descriptor)
        }

        // Windows keeps everything about us except the right to be let in as
        // `user`, which is how any other account looks to the pipe.
        fn connect_without_being(user: &str, client: &Client) -> io::Result<os::Stream> {
            let mut id = PSID::default();
            let mut ours = HANDLE::default();
            let mut other = HANDLE::default();
            unsafe {
                ConvertStringSidToSidW(&HSTRING::from(user), &mut id).unwrap();
                let id = os::Allocated(id.0);
                let access = TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_IMPERSONATE;
                OpenProcessToken(GetCurrentProcess(), access, &mut ours).unwrap();
                let ours = OwnedHandle::from_raw_handle(ours.0);
                let without = [SID_AND_ATTRIBUTES {
                    Sid: PSID(id.0),
                    Attributes: 0,
                }];
                CreateRestrictedToken(
                    HANDLE(ours.as_raw_handle()),
                    CREATE_RESTRICTED_TOKEN_FLAGS(0),
                    Some(&without),
                    None,
                    None,
                    &mut other,
                )
                .unwrap();
                let other = OwnedHandle::from_raw_handle(other.0);
                ImpersonateLoggedOnUser(HANDLE(other.as_raw_handle())).unwrap();
                let result = client.0.connect(Instant::now() + TURN_LIMIT);
                RevertToSelf().unwrap();
                result
            }
        }

        #[test]
        fn other_users_cannot_connect() {
            let dir = tempfile::tempdir().unwrap();
            let server = first(dir.path());
            let client = running(dir.path());
            let user = client.0.user.clone();
            // FA is what all rights come to on a pipe.
            assert_eq!(
                rights(server.0.0.handle()),
                as_windows_writes(&format!("O:{user}D:P(A;;FA;;;{user})"))
            );

            let error = connect_without_being(&user, &client).err().unwrap();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);

            // The same caller gets into a pipe that is open to everyone.
            let name = format!("{}-open", client.0.name);
            let _open = os::create(&name, &format!("O:{user}D:(A;;GA;;;WD)")).unwrap();
            let open = Client(os::Client {
                name,
                user: user.clone(),
            });
            connect_without_being(&user, &open).unwrap();
        }

        #[test]
        fn a_pipe_of_another_user_is_not_trusted() {
            let dir = tempfile::tempdir().unwrap();
            first(dir.path())
                .listen(|command| panic!("{command:?} got through"))
                .unwrap();
            let name = running(dir.path()).0.name;
            // Expecting somebody else makes our own pipe the foreign one.
            let user = "S-1-5-18".to_string();
            let error = Client(os::Client { name, user })
                .send(&Command::Show)
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        }

        #[test]
        fn letter_case_does_not_matter() {
            let dir = tempfile::tempdir().unwrap();
            let _server = first(&dir.path().join("Data"));
            running(&dir.path().join("DATA"));
        }
    }
}
