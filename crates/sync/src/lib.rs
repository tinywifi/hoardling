mod keys;
mod pair;
#[cfg(test)]
mod pipe;

pub use keys::Identity;
pub use pair::{Peer, accept_pairing, new_code, offer_pairing};

use std::{
    fmt,
    io::{self, Read, Write},
    time::{Duration, Instant},
};

const PROTOCOL: u8 = 1;
const MAX_HANDSHAKE: usize = 512;
const PATIENCE: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub enum SyncError {
    Io(io::Error),
    TimedOut,
    Closed,
    BadCode,
    SpentCode,
    WrongCode,
    BadName,
    Version,
    /// Something did not decrypt, or did not make sense once it had.
    Rejected,
}

impl fmt::Display for SyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SyncError::Io(e) => write!(f, "{e}"),
            SyncError::TimedOut => write!(f, "the other machine took too long to answer"),
            SyncError::Closed => write!(f, "the other machine ended the connection"),
            SyncError::BadCode => write!(f, "a pairing code has eight digits"),
            SyncError::SpentCode => write!(f, "this code was already used, get a new one"),
            SyncError::WrongCode => write!(f, "the codes do not match"),
            SyncError::BadName => write!(f, "the machine name cannot be used"),
            SyncError::Version => write!(f, "the other machine runs a different version"),
            SyncError::Rejected => write!(f, "the other machine could not be verified"),
        }
    }
}

impl std::error::Error for SyncError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SyncError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for SyncError {
    fn from(e: io::Error) -> SyncError {
        use io::ErrorKind::*;
        match e.kind() {
            // Unix reports a socket timeout as WouldBlock, Windows as TimedOut.
            WouldBlock | TimedOut => SyncError::TimedOut,
            UnexpectedEof | BrokenPipe | ConnectionReset | ConnectionAborted => SyncError::Closed,
            _ => SyncError::Io(e),
        }
    }
}

impl From<snow::Error> for SyncError {
    fn from(_: snow::Error) -> SyncError {
        SyncError::Rejected
    }
}

/// A stream's own timeout starts again with every byte. This one ends the whole exchange,
/// so nobody can hold it open by sending very slowly.
struct Timed<S> {
    stream: S,
    until: Instant,
}

impl<S> Timed<S> {
    fn new(stream: S) -> Timed<S> {
        Timed {
            stream,
            until: Instant::now() + PATIENCE,
        }
    }

    fn check(&self) -> io::Result<()> {
        if Instant::now() >= self.until {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }
}

impl<S: Read> Read for Timed<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.check()?;
        self.stream.read(buf)
    }
}

impl<S: Write> Write for Timed<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.check()?;
        self.stream.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

fn write_frame(s: &mut impl Write, body: &[u8]) -> Result<(), SyncError> {
    let len = u16::try_from(body.len()).map_err(|_| SyncError::Rejected)?;
    let mut frame = Vec::with_capacity(2 + body.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(body);
    s.write_all(&frame)?;
    s.flush()?;
    Ok(())
}

fn read_frame(s: &mut impl Read, max: usize) -> Result<Vec<u8>, SyncError> {
    let mut len = [0; 2];
    s.read_exact(&mut len)?;
    let len = usize::from(u16::from_be_bytes(len));
    if len > max {
        return Err(SyncError::Rejected);
    }
    let mut body = vec![0; len];
    s.read_exact(&mut body)?;
    Ok(body)
}

/// The first message in each direction carries the protocol version.
fn write_first(s: &mut impl Write, message: &[u8]) -> Result<(), SyncError> {
    write_frame(s, &[&[PROTOCOL], message].concat())
}

fn read_first(s: &mut impl Read) -> Result<Vec<u8>, SyncError> {
    let frame = read_frame(s, MAX_HANDSHAKE)?;
    match frame.split_first() {
        Some((&PROTOCOL, message)) => Ok(message.to_vec()),
        Some(_) => Err(SyncError::Version),
        None => Err(SyncError::Rejected),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Takes and gives one byte at a time, without end.
    struct Drip(usize);

    impl Read for Drip {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0 += 1;
            buf[0] = 1;
            Ok(1)
        }
    }

    impl Write for Drip {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            self.0 += 1;
            Ok(1)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_slow_drip_runs_out_of_time() {
        let mut late = Timed::new(Drip(0));
        late.until = Instant::now();
        let read = read_frame(&mut late, MAX_HANDSHAKE);
        assert!(matches!(read, Err(SyncError::TimedOut)), "{read:?}");
        let written = write_frame(&mut late, b"hello");
        assert!(matches!(written, Err(SyncError::TimedOut)), "{written:?}");
        assert_eq!(late.stream.0, 0);
    }

    // Anyone on the network can send this, paired or not.
    #[test]
    fn a_frame_is_measured_before_it_is_read() {
        let mut stream = Drip(0);
        let max = 256;
        let read = read_frame(&mut stream, max);
        assert!(matches!(read, Err(SyncError::Rejected)), "{read:?}");
        assert_eq!(stream.0, 2);
    }
}
