// SPDX-License-Identifier: GPL-3.0-or-later

//! The TCP connection a text or hex patch keeps for the messages that follow. Closing it straight
//! after a write can lose the message: a device that greets first and whose greeting is still
//! unread gets a reset, which takes what it has not read yet with it. So the connection stays
//! open a moment, what comes back is read and thrown away, and it closes in order. One worker
//! owns it: whatever its device does holds up no other destination.
//!
//! What the sender cannot know: a device that closes its end as a message is on its way loses it
//! without a word (a reset says so, and is reported). Sending it again could do it twice, so only
//! a message of which nothing was written is sent anew.

use super::*;

use std::io::{ErrorKind, Read};
use std::net::Shutdown;

/// A kept connection closes this long after its last message.
pub const KEPT_IDLE: Duration = Duration::from_secs(2);
/// A kept connection takes no message once this old: one to a device that has gone dead swallows
/// messages without an error, so a new one is tried this often at least.
pub const KEPT_AGE: Duration = Duration::from_secs(10);
/// What comes back is read this often while the connection is idle.
const KEPT_POLL: Duration = Duration::from_millis(100);
/// Most bytes read and thrown away at one time; a device that sends more waits.
const KEPT_READ: usize = 64 * 1024;
/// Longest wait for the device to close its end after ours.
const KEPT_CLOSE: Duration = Duration::from_millis(100);

struct Open {
    stream: TcpStream,
    to: SocketAddr,
    since: Instant,
    used: Instant,
    /// More than one message went out on it.
    reused: bool,
}

/// What a look at the connection found.
#[derive(PartialEq)]
enum Seen {
    Open,
    /// The device closed its end.
    Closed,
    /// It was reset: what the device had not read is lost.
    Reset,
}

/// One destination's kept connection, if it has one now.
pub struct Kept {
    open: Option<Open>,
    idle: Duration,
    age: Duration,
}

impl Default for Kept {
    fn default() -> Self {
        Self::new(KEPT_IDLE, KEPT_AGE)
    }
}

impl Kept {
    pub(super) fn new(idle: Duration, age: Duration) -> Self {
        Self {
            open: None,
            idle,
            age,
        }
    }

    #[cfg(test)]
    pub(super) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// How long the worker may wait for a message before the next [`Self::tend`]; `None`: with
    /// no connection there is nothing to tend.
    pub(super) fn wait(&self) -> Option<Duration> {
        let open = self.open.as_ref()?;
        Some(self.idle.saturating_sub(open.used.elapsed()).min(KEPT_POLL))
    }

    /// Between messages: reads what came back, and closes a connection that is idle or that the
    /// device closed. An error: the last message may be lost.
    pub(super) fn tend(&mut self) -> Result<(), String> {
        let Some(open) = &mut self.open else {
            return Ok(());
        };
        let reused = open.reused;
        match open.drain() {
            Seen::Open if open.used.elapsed() < self.idle => return Ok(()),
            Seen::Open => self.close(),
            Seen::Closed => self.open = None,
            Seen::Reset => {
                self.open = None;
                if reused {
                    return Err(
                        "the device closed the connection as the message arrived; it may be lost"
                            .to_owned(),
                    );
                }
            }
        }
        Ok(())
    }

    /// Writes `packet` to the connection there is, or to a new one from `connect`. `known`: the
    /// destination's addresses now; a connection to another is not used.
    pub(super) fn send(
        &mut self,
        packet: &[u8],
        known: &[SocketAddr],
        connect: impl FnOnce() -> Result<(TcpStream, SocketAddr), String>,
    ) -> Result<(), String> {
        let usable = self.open.as_mut().is_some_and(|open| {
            open.since.elapsed() < self.age
                && (known.is_empty() || known.contains(&open.to))
                && open.drain() == Seen::Open
        });
        if !usable {
            self.close();
        }
        if let Some(open) = &mut self.open {
            open.reused = true;
            match open.write(packet) {
                Ok(()) => return Ok(()),
                // Closed since the look above, with nothing of the message sent: once more, on a
                // new connection.
                Err((0, e)) if !timed_out(&e) => self.open = None,
                Err((_, e)) => {
                    self.open = None;
                    return Err(e.to_string());
                }
            }
        }
        let (stream, to) = connect()?;
        let now = Instant::now();
        let mut open = Open {
            stream,
            to,
            since: now,
            used: now,
            reused: false,
        };
        open.write(packet).map_err(|(_, e)| e.to_string())?;
        self.open = Some(open);
        Ok(())
    }

    /// Closes in order: our end first, then what still comes is read until the device closes its
    /// own, a moment at most.
    pub(super) fn close(&mut self) {
        let Some(open) = self.open.take() else {
            return;
        };
        let mut stream = open.stream;
        if stream.shutdown(Shutdown::Write).is_err() {
            return;
        }
        let end = Instant::now() + KEPT_CLOSE;
        let mut buf = [0; 4096];
        let mut left = KEPT_READ;
        while left > 0 {
            let wait = end.saturating_duration_since(Instant::now());
            if wait.is_zero() || stream.set_read_timeout(Some(wait)).is_err() {
                return;
            }
            match stream.read(&mut buf) {
                Ok(0) => return,
                Ok(n) => left = left.saturating_sub(n),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => return,
            }
        }
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.close();
    }
}

fn timed_out(e: &std::io::Error) -> bool {
    matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock)
}

impl Open {
    /// Reads and throws away what the device has sent, up to [`KEPT_READ`], without waiting.
    fn drain(&mut self) -> Seen {
        if self.stream.set_nonblocking(true).is_err() {
            return Seen::Closed;
        }
        let mut buf = [0; 4096];
        let mut left = KEPT_READ;
        let mut seen = Seen::Open;
        while left > 0 {
            match self.stream.read(&mut buf) {
                Ok(0) => {
                    seen = Seen::Closed;
                    break;
                }
                Ok(n) => left = left.saturating_sub(n),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => {
                    seen = Seen::Reset;
                    break;
                }
            }
        }
        if self.stream.set_nonblocking(false).is_err() && seen == Seen::Open {
            seen = Seen::Closed;
        }
        seen
    }

    /// Writes all of `packet` within [`TCP_TIMEOUT`], or says how much went before it failed.
    fn write(&mut self, packet: &[u8]) -> Result<(), (usize, std::io::Error)> {
        let end = Instant::now() + TCP_TIMEOUT;
        let mut sent = 0;
        while let Some(rest) = packet.get(sent..).filter(|r| !r.is_empty()) {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err((sent, ErrorKind::TimedOut.into()));
            }
            let wrote =
                (self.stream.set_write_timeout(Some(left))).and_then(|()| self.stream.write(rest));
            match wrote {
                Ok(0) => return Err((sent, ErrorKind::WriteZero.into())),
                Ok(n) => sent += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err((sent, e)),
            }
        }
        self.used = Instant::now();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    const GUARD: Duration = Duration::from_secs(10);

    struct Device {
        listener: TcpListener,
        at: SocketAddr,
    }

    impl Device {
        fn new() -> Self {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let at = listener.local_addr().unwrap();
            Self { listener, at }
        }

        fn send(&self, kept: &mut Kept, packet: &[u8]) -> Result<(), String> {
            kept.send(packet, &[self.at], || {
                let stream =
                    TcpStream::connect_timeout(&self.at, TCP_TIMEOUT).map_err(|e| e.to_string())?;
                Ok((stream, self.at))
            })
        }

        fn accept(&self) -> TcpStream {
            let (stream, _) = self.listener.accept().unwrap();
            stream.set_read_timeout(Some(GUARD)).unwrap();
            stream
        }
    }

    fn read(stream: &mut TcpStream, n: usize) -> Vec<u8> {
        let mut bytes = vec![0; n];
        stream.read_exact(&mut bytes).unwrap();
        bytes
    }

    /// Waits until the device's close has reached this end.
    fn closed(kept: &mut Kept) {
        let stream = &mut kept.open.as_mut().unwrap().stream;
        stream.set_read_timeout(Some(GUARD)).unwrap();
        assert_eq!(stream.read(&mut [0; 8]).unwrap(), 0);
    }

    #[test]
    fn messages_share_a_connection_and_a_greeting_is_thrown_away() {
        let device = Device::new();
        let mut kept = Kept::new(GUARD, GUARD);
        device.send(&mut kept, b"one").unwrap();
        let mut stream = device.accept();
        stream.write_all(&[b'x'; 3000]).unwrap();
        device.send(&mut kept, b"two").unwrap();
        kept.tend().unwrap();
        assert_eq!(read(&mut stream, 6), b"onetwo");
        // Closed in order: the device reads the end, not a reset.
        drop(kept);
        assert_eq!(stream.read(&mut [0; 8]).unwrap(), 0);
    }

    #[test]
    fn a_connection_the_device_closed_is_opened_again_for_the_next_message() {
        let device = Device::new();
        let mut kept = Kept::new(GUARD, GUARD);
        device.send(&mut kept, b"one").unwrap();
        let mut stream = device.accept();
        assert_eq!(read(&mut stream, 3), b"one");
        drop(stream);
        closed(&mut kept);
        device.send(&mut kept, b"two").unwrap();
        assert_eq!(read(&mut device.accept(), 3), b"two");
    }

    #[test]
    fn an_idle_connection_closes_and_an_old_or_moved_one_takes_no_more_messages() {
        let device = Device::new();
        let mut idle = Kept::new(Duration::ZERO, GUARD);
        device.send(&mut idle, b"one").unwrap();
        assert_eq!(idle.wait(), Some(Duration::ZERO));
        let mut stream = device.accept();
        idle.tend().unwrap();
        assert!(!idle.is_open() && idle.wait().is_none());
        assert_eq!(read(&mut stream, 3), b"one");
        assert_eq!(stream.read(&mut [0; 8]).unwrap(), 0);

        let mut old = Kept::new(GUARD, Duration::ZERO);
        device.send(&mut old, b"one").unwrap();
        device.send(&mut old, b"two").unwrap();
        assert_eq!(read(&mut device.accept(), 3), b"one");
        assert_eq!(read(&mut device.accept(), 3), b"two");

        // The host is at another address now: the connection to the old one is not used.
        let (other, mut kept) = (Device::new(), Kept::new(GUARD, GUARD));
        device.send(&mut kept, b"one").unwrap();
        other.send(&mut kept, b"two").unwrap();
        assert_eq!(read(&mut other.accept(), 3), b"two");
    }

    /// A device that sends without end holds neither a message nor the worker: what is read at
    /// one time is bounded.
    #[test]
    fn a_device_that_never_stops_sending_does_not_hold_the_worker() {
        let device = Device::new();
        let mut kept = Kept::new(GUARD, GUARD);
        device.send(&mut kept, b"one").unwrap();
        let mut stream = device.accept();
        let mut flood = stream.try_clone().unwrap();
        let writer = thread::spawn(move || while flood.write_all(&[b'x'; 65536]).is_ok() {});
        for _ in 0..20 {
            device.send(&mut kept, b"two").unwrap();
            kept.tend().unwrap();
        }
        assert_eq!(read(&mut stream, 63).len(), 63);
        drop(kept);
        drop(stream);
        writer.join().unwrap();
    }
}
