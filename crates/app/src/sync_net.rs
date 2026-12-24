use crate::peers::{Kinds, Outgoing, PeerId, Peers, WhyNot, allowed};
use hoardling_core::{Capture, Format, Kind};
use hoardling_sync::SyncError;
use std::{
    ffi::OsStr,
    fs,
    io::{self, Read, Write},
    net::{IpAddr, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

/// A clip is held in memory as a whole on both sides.
const MAX_BYTES: u64 = 64 << 20;

const CONNECT: Duration = Duration::from_secs(5);
/// How long nothing may move on a connection.
const SILENCE: Duration = Duration::from_secs(10);
const LONGEST_PAUSE: Duration = Duration::from_millis(20);

/// A copied file travels as a format with this in front of its name, and what is in the file
/// as its data. Paths never travel.
const FILE: &str = "file:";
const FILE_LIST: &str = "text/uri-list";
/// Everything else a clip can hold stays where it is.
const KNOWN: [(&str, Kind); 4] = [
    ("text/plain", Kind::Text),
    ("text/html", Kind::Text),
    ("text/rtf", Kind::Text),
    ("image/png", Kind::Image),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendError {
    /// Our own rules keep the clip here. Nothing was sent.
    NotAllowed(WhyNot),
    /// There is no way to that address, or no machine there.
    NotFound,
    /// The machine is there, but nothing listens, or it does not accept this clip.
    Refused,
    /// Nothing came back. The machine is asleep, or a firewall swallows the connection.
    NoAnswer,
    /// It is not the machine we paired with, or it does not know us any more.
    WrongKey,
    Cancelled,
    /// The connection ended part of the way through.
    CutOff,
}

/// Sends one clip on a thread of its own, where `done` is called too. Only if the system has no
/// thread to give, it is called right here. `Ok` means that the other machine kept the clip.
pub fn send(
    peers: &Peers,
    to: &PeerId,
    c: Outgoing,
    cancel: Arc<AtomicBool>,
    done: impl FnOnce(Result<(), SendError>) + Send + 'static,
) {
    let (peers, to) = (peers.clone(), *to);
    let work = move || deliver(&peers, &to, c, &cancel);
    in_background(work, Err(SendError::CutOff), done);
}

fn deliver(peers: &Peers, to: &PeerId, c: Outgoing, cancel: &AtomicBool) -> Result<(), SendError> {
    let machine = peers
        .find(to)
        .ok_or(SendError::NotAllowed(WhyNot::NotPaired))?;
    allowed(&machine.switches, &c).map_err(SendError::NotAllowed)?;
    let formats = outgoing(machine.switches.send, c.clip).map_err(SendError::NotAllowed)?;
    let mut wire = connect(machine.address, cancel)?;
    hoardling_sync::send(&mut wire, peers.identity(), &machine.peer(), &formats)
        .map_err(|e| wire.why(&e))
}

fn outgoing(kinds: Kinds, clip: Capture) -> Result<Vec<Format>, WhyNot> {
    let formats = if clip.kind() == Kind::Files {
        read_files(&clip.formats)?
    } else {
        keep(kinds, clip.formats)
    };
    let size: usize = formats
        .iter()
        .map(|f| 10 + f.name.len() + f.data.len())
        .sum();
    if size as u64 > MAX_BYTES {
        return Err(WhyNot::TooLarge);
    }
    Ok(formats)
}

/// The formats that these switches let through, each at most once.
fn keep(kinds: Kinds, mut formats: Vec<Format>) -> Vec<Format> {
    KNOWN
        .into_iter()
        .filter(|&(_, kind)| kinds.holds(kind))
        .filter_map(|(name, _)| {
            let at = formats.iter().position(|f| f.name == name)?;
            Some(formats.swap_remove(at))
        })
        .collect()
}

fn read_files(formats: &[Format]) -> Result<Vec<Format>, WhyNot> {
    let list = formats.iter().find(|f| f.name == FILE_LIST);
    let list = list.and_then(|f| std::str::from_utf8(&f.data).ok());
    let uris = list
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'));
    let mut files = Vec::new();
    let mut left = MAX_BYTES;
    for uri in uris {
        let mut path = to_path(uri).ok_or(WhyNot::Unreadable)?;
        // Finder names a copied file by its number.
        if path.starts_with("/.file") {
            path = fs::canonicalize(path).map_err(|_| WhyNot::Unreadable)?;
        }
        let name = path.file_name().and_then(OsStr::to_str);
        let name = format!("{FILE}{}", name.ok_or(WhyNot::Unreadable)?);
        let data = read_file(&path, left + 1).map_err(|_| WhyNot::Unreadable)?;
        left = left
            .checked_sub(data.len() as u64)
            .ok_or(WhyNot::TooLarge)?;
        files.push(Format { name, data });
    }
    if files.is_empty() {
        return Err(WhyNot::Unreadable);
    }
    Ok(files)
}

fn read_file(path: &Path, most: u64) -> io::Result<Vec<u8>> {
    // Opening a pipe would wait for someone to write to it.
    if !fs::metadata(path)?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut data = Vec::new();
    fs::File::open(path)?.take(most).read_to_end(&mut data)?;
    Ok(data)
}

fn to_path(uri: &str) -> Option<PathBuf> {
    let (scheme, rest) = uri.split_at_checked(7)?;
    if !scheme.eq_ignore_ascii_case("file://") {
        return None;
    }
    let (host, path) = rest.split_at(rest.find('/')?);
    let host = if host.eq_ignore_ascii_case("localhost") {
        ""
    } else {
        host
    };
    let path = percent_decode(path)?;
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStringExt;
        host.is_empty()
            .then(|| std::ffi::OsString::from_vec(path))?
    };
    #[cfg(not(unix))]
    let path = {
        let path = String::from_utf8(path).ok()?;
        match path.as_bytes() {
            _ if !host.is_empty() => format!("//{host}{path}"),
            [b'/', _, b':', ..] => path[1..].to_string(),
            _ => path,
        }
        .replace('/', "\\")
    };
    Some(path.into())
}

fn percent_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len());
    let mut parts = text.split('%');
    out.extend_from_slice(parts.next()?.as_bytes());
    for part in parts {
        let (hex, rest) = part.split_at_checked(2)?;
        out.push(u8::from_str_radix(hex, 16).ok()?);
        out.extend_from_slice(rest.as_bytes());
    }
    Some(out)
}

/// Calls `done` with the result of `work` on a new thread, or with `otherwise` right here if the
/// system has no thread to give.
fn in_background<T: Send + 'static, F: FnOnce(T) + Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    otherwise: T,
    done: F,
) {
    let (hand_over, waiting) = mpsc::channel::<F>();
    let thread = thread::Builder::new().spawn(move || {
        if let Ok(done) = waiting.recv() {
            done(work());
        }
    });
    match thread {
        Ok(_) => {
            let _ = hand_over.send(done);
        }
        Err(_) => done(otherwise),
    }
}

/// Private, link-local and loopback addresses.
fn is_local(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local() || ip.is_loopback(),
        IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local() || ip.is_loopback(),
    }
}

fn connect(to: SocketAddr, cancel: &AtomicBool) -> Result<Wire<'_>, SendError> {
    if !is_local(to.ip()) {
        return Err(SendError::NotAllowed(WhyNot::PublicAddress));
    }
    // A connect under way cannot be interrupted. After a cancel it runs out on its own thread.
    let (tell, connected) = mpsc::channel();
    in_background(
        move || TcpStream::connect_timeout(&to, CONNECT),
        Err(io::ErrorKind::Other.into()),
        move |stream| {
            let _ = tell.send(stream);
        },
    );
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(SendError::Cancelled);
        }
        match connected.recv_timeout(LONGEST_PAUSE) {
            Ok(Ok(stream)) => {
                return Wire::new(stream, cancel, SILENCE).map_err(|_| SendError::CutOff);
            }
            Ok(Err(e)) => return Err(unreached(e.kind())),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err(SendError::CutOff),
        }
    }
}

fn unreached(e: io::ErrorKind) -> SendError {
    match e {
        io::ErrorKind::ConnectionRefused => SendError::Refused,
        io::ErrorKind::TimedOut => SendError::NoAnswer,
        _ => SendError::NotFound,
    }
}

/// A connection that ends when nothing moves for too long, or as soon as it is told to stop.
/// The socket does not block, because no way to wake a blocked call works on every system, and
/// because Windows does not promise that a socket still works after a timeout of its own.
struct Wire<'a> {
    stream: TcpStream,
    stop: &'a AtomicBool,
    opened: Instant,
    /// How long the other side has in all until we first write to it.
    first: Duration,
    wrote: bool,
    heard: bool,
    ended: bool,
}

impl<'a> Wire<'a> {
    fn new(stream: TcpStream, stop: &'a AtomicBool, first: Duration) -> io::Result<Wire<'a>> {
        stream.set_nonblocking(true)?;
        stream.set_nodelay(true)?;
        Ok(Wire {
            stream,
            stop,
            opened: Instant::now(),
            first,
            wrote: false,
            heard: false,
            ended: false,
        })
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn wait(
        &mut self,
        mut step: impl FnMut(&mut TcpStream) -> io::Result<usize>,
    ) -> io::Result<usize> {
        let until = if self.wrote {
            Instant::now() + SILENCE
        } else {
            self.opened + self.first
        };
        let mut pause = Duration::from_millis(1);
        loop {
            if self.stopped() {
                return Err(io::Error::other("stopped"));
            }
            match step(&mut self.stream) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                done => return done,
            }
            if Instant::now() >= until {
                return Err(io::ErrorKind::TimedOut.into());
            }
            thread::sleep(pause);
            pause = (pause * 2).min(LONGEST_PAUSE);
        }
    }

    /// The other machine never says why it ended a connection, so this goes by how far we got.
    fn why(&self, e: &SyncError) -> SendError {
        if self.stopped() {
            return SendError::Cancelled;
        }
        match e {
            SyncError::TimedOut if !self.heard => SendError::NoAnswer,
            // It closes without a word when it cannot read our first message or does not know us.
            SyncError::Closed if !self.heard => SendError::WrongKey,
            SyncError::Rejected | SyncError::UnknownPeer => SendError::WrongKey,
            SyncError::Closed if self.ended => SendError::Refused,
            SyncError::Version => SendError::Refused,
            SyncError::TooLarge => SendError::NotAllowed(WhyNot::TooLarge),
            _ => SendError::CutOff,
        }
    }
}

impl Read for Wire<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let count = self.wait(|s| s.read(buf))?;
        self.heard |= count > 0;
        self.ended = count == 0;
        Ok(count)
    }
}

impl Write for Wire<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let count = self.wait(|s| s.write(buf))?;
        self.wrote = true;
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hoardling_sync::Peer;
    use std::net::{Ipv4Addr, TcpListener};
    use tempfile::TempDir;

    const LONG: Duration = Duration::from_secs(40);

    struct Machine {
        _dir: TempDir,
        peers: Peers,
    }

    fn machine() -> Machine {
        let dir = tempfile::tempdir().unwrap();
        let peers = Peers::load(dir.path(), &["keepass*".to_string()]).unwrap();
        Machine { _dir: dir, peers }
    }

    impl Machine {
        /// Adds the other machine as one that listens on this port here.
        fn knows(&self, other: &Machine, port: u16) -> PeerId {
            let peer = Peer {
                name: "other".to_string(),
                public: other.peers.identity().public(),
            };
            self.peers.add(peer, here(port))
        }

        fn send(&self, to: &PeerId, clip: Outgoing) -> Result<(), SendError> {
            self.start_send(to, clip, Arc::default())
                .recv_timeout(LONG)
                .unwrap()
        }

        fn start_send(
            &self,
            to: &PeerId,
            clip: Outgoing,
            cancel: Arc<AtomicBool>,
        ) -> mpsc::Receiver<Result<(), SendError>> {
            let (tell, told) = mpsc::channel();
            send(&self.peers, to, clip, cancel, move |r| {
                tell.send(r).unwrap();
            });
            told
        }
    }

    fn here(port: u16) -> SocketAddr {
        SocketAddr::from((Ipv4Addr::LOCALHOST, port))
    }

    fn format(name: &str, data: &[u8]) -> Format {
        Format {
            name: name.to_string(),
            data: data.to_vec(),
        }
    }

    fn clip(formats: &[Format]) -> Outgoing {
        Outgoing {
            clip: Capture {
                formats: formats.to_vec(),
                source_app: Some("notes".to_string()),
                at: 0,
            },
            wipe: false,
        }
    }

    fn text(text: &str) -> Outgoing {
        clip(&[format("text/plain", text.as_bytes())])
    }

    fn free_port() -> u16 {
        let socket = TcpListener::bind(here(0)).unwrap();
        socket.local_addr().unwrap().port()
    }

    #[test]
    fn excluded_app_opens_no_connection() {
        let (desk, laptop) = (machine(), machine());
        let socket = TcpListener::bind(here(0)).unwrap();
        socket.set_nonblocking(true).unwrap();
        let to = desk.knows(&laptop, socket.local_addr().unwrap().port());

        let mut from_app = text("hunter2");
        from_app.clip.source_app = Some("KeePass.exe".to_string());
        let mut wiped = text("hunter2");
        wiped.wipe = true;
        let other = clip(&[format("private-format", b"x")]);
        let gone = clip(&[format(FILE_LIST, b"file:///no/such/file")]);
        for (clip, why) in [
            (from_app, WhyNot::App),
            (wiped, WhyNot::Wipe),
            (other, WhyNot::Kind(Kind::Other)),
            (gone, WhyNot::Unreadable),
        ] {
            assert_eq!(desk.send(&to, clip), Err(SendError::NotAllowed(why)));
        }
        let accepted = socket.accept();
        assert!(matches!(accepted, Err(e) if e.kind() == io::ErrorKind::WouldBlock));

        // The same listener does see a clip that may go.
        let cancel = Arc::new(AtomicBool::new(false));
        let told = desk.start_send(&to, text("hello"), cancel.clone());
        thread::sleep(Duration::from_millis(300));
        assert!(socket.accept().is_ok());
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(told.recv_timeout(LONG), Ok(Err(SendError::Cancelled)));
    }

    #[test]
    fn unreachable_and_refused_read_differently() {
        let (desk, laptop) = (machine(), machine());
        let to = desk.knows(&laptop, free_port());
        assert_eq!(desk.send(&to, text("hello")), Err(SendError::Refused));

        // The system takes the connection, and then nobody says anything.
        let silent = TcpListener::bind(here(0)).unwrap();
        desk.knows(&laptop, silent.local_addr().unwrap().port());
        assert_eq!(desk.send(&to, text("hello")), Err(SendError::NoAnswer));

        assert_eq!(
            unreached(io::ErrorKind::HostUnreachable),
            SendError::NotFound
        );
        assert_eq!(
            unreached(io::ErrorKind::NetworkUnreachable),
            SendError::NotFound
        );
        assert_eq!(unreached(io::ErrorKind::TimedOut), SendError::NoAnswer);
    }

    #[test]
    fn cancel_ends_a_send() {
        let (desk, laptop) = (machine(), machine());
        let silent = TcpListener::bind(here(0)).unwrap();
        let to = desk.knows(&laptop, silent.local_addr().unwrap().port());
        let cancel = Arc::new(AtomicBool::new(false));
        let told = desk.start_send(&to, text("hello"), cancel.clone());
        assert!(told.recv_timeout(Duration::from_millis(300)).is_err());
        cancel.store(true, Ordering::Relaxed);
        let result = told.recv_timeout(Duration::from_secs(1));
        assert_eq!(result, Ok(Err(SendError::Cancelled)));
    }

    /// Reads up to a point and then no more, until the other end of the channel is gone.
    struct Stalls {
        stream: TcpStream,
        left: usize,
        until: mpsc::Receiver<()>,
    }

    impl Read for Stalls {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.left == 0 {
                let _ = self.until.recv();
            }
            let count = self.stream.read(buf)?;
            self.left = self.left.saturating_sub(count);
            Ok(count)
        }
    }

    impl Write for Stalls {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.stream.write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn cancel_ends_a_send_that_is_half_done() {
        let (desk, laptop) = (machine(), machine());
        let socket = TcpListener::bind(here(0)).unwrap();
        let to = desk.knows(&laptop, socket.local_addr().unwrap().port());
        let known = [Peer {
            name: "desk".to_string(),
            public: desk.peers.identity().public(),
        }];
        let (go_on, until) = mpsc::channel();
        let receiving = thread::spawn(move || {
            let stream = Stalls {
                stream: socket.accept().unwrap().0,
                left: 200_000,
                until,
            };
            hoardling_sync::receive(stream, laptop.peers.identity(), &known, MAX_BYTES).is_ok()
        });
        let cancel = Arc::new(AtomicBool::new(false));
        let large = "x".repeat(32 << 20);
        let told = desk.start_send(&to, text(&large), cancel.clone());
        assert!(told.recv_timeout(Duration::from_secs(1)).is_err());
        cancel.store(true, Ordering::Relaxed);
        let result = told.recv_timeout(Duration::from_secs(1));
        assert_eq!(result, Ok(Err(SendError::Cancelled)));
        drop(go_on);
        assert!(!receiving.join().unwrap());
    }

    #[test]
    fn public_address_is_refused() {
        for (ip, local) in [
            ("10.1.2.3", true),
            ("172.16.0.1", true),
            ("172.32.0.1", false),
            ("192.168.255.1", true),
            ("169.254.7.7", true),
            ("127.0.0.1", true),
            ("100.64.0.1", false),
            ("8.8.8.8", false),
            ("0.0.0.0", false),
            ("255.255.255.255", false),
            ("::1", true),
            ("fe80::1", true),
            ("fd00::1", true),
            ("2001:db8::1", false),
            ("::ffff:192.168.1.1", true),
            ("::ffff:8.8.8.8", false),
        ] {
            assert_eq!(is_local(ip.parse().unwrap()), local, "{ip}");
        }

        let (desk, laptop) = (machine(), machine());
        let to = desk.knows(&laptop, 1);
        let public: SocketAddr = "203.0.113.1:80".parse().unwrap();
        let laptop = desk.peers.find(&to).unwrap().peer();
        desk.peers.add(laptop, public);
        let refused = SendError::NotAllowed(WhyNot::PublicAddress);
        assert_eq!(desk.send(&to, text("hello")), Err(refused));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn file_copied_in_finder_keeps_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("my notes.txt");
        fs::write(&path, "hello").unwrap();
        let script = format!(
            "ObjC.import('Foundation'); $.NSURL.fileURLWithPath('{}').fileReferenceURL.absoluteString.js",
            path.display()
        );
        let out = std::process::Command::new("osascript")
            .args(["-l", "JavaScript", "-e", &script])
            .output()
            .unwrap();
        let uri = String::from_utf8(out.stdout).unwrap();
        assert!(uri.starts_with("file:///.file/id="), "{uri}");
        let files = read_files(&[format(FILE_LIST, uri.as_bytes())]);
        assert_eq!(files, Ok(vec![format("file:my notes.txt", b"hello")]));
    }
}
