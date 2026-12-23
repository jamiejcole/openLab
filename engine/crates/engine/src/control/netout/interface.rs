// SPDX-License-Identifier: GPL-3.0-or-later

//! Sockets bound to one network interface, for a network patch that names one (QLab 5's
//! per-patch interface choice). The choice is by name and holds when the interface's address
//! changes or it goes away and comes back. A message that cannot leave by it fails with that
//! said, is never sent by another, and the show goes on.
//!
//! macOS and Linux bind the socket to the interface. Windows has no such binding: the socket
//! is told the interface's number and bound to its address, looked up as messages are sent,
//! and only ever on a sender's worker thread.

use std::io;
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::time::Duration;

use socket2::{Domain, Protocol, SockAddr, Socket, Type};

/// What a socket is bound by. A change of it needs a new socket.
#[cfg(not(windows))]
pub(super) type Route = String;
#[cfg(windows)]
pub(super) type Route = openlab_adapters::Route;

/// Finds the route of an interface by its name.
#[cfg(not(windows))]
#[derive(Default)]
pub(super) struct Interfaces;

#[cfg(not(windows))]
impl Interfaces {
    #[allow(clippy::unused_self)] // Windows' reads and keeps the adapter list.
    pub(super) fn route(&self, name: &str, _to: &SocketAddr) -> io::Result<Route> {
        // A name no interface here can have is refused before the system sees it: Linux
        // would cut a long one short (and bind to that), and take an empty one as no choice.
        if name.is_empty() || name.len() > 15 || name.chars().any(char::is_control) {
            return Err(unknown(name));
        }
        Ok(name.to_owned())
    }
}

#[cfg(not(windows))]
fn unknown(name: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("this computer has no network interface named {name}"),
    )
}

/// How long one reading of the adapter list serves: a cue that resends 120 times a second
/// does not read it each time.
#[cfg(windows)]
const LIST_AGE: Duration = Duration::from_millis(500);

/// How long senders wait for a reading under way: well inside the age at which a message is
/// dropped as late.
#[cfg(windows)]
const LIST_WAIT: Duration = Duration::from_millis(500);

/// What a reading found, or why it failed.
#[cfg(any(windows, test))]
type Reading<T> = Result<std::sync::Arc<T>, (io::ErrorKind, String)>;

/// The last reading of something slow to read, which every sender shares. It is read at most
/// once in `age`, and never with the lock held. A reading within its age is used at once; past
/// it, senders wait for the one under way, as what they have may predate an adapter's return.
/// No wait outlasts a reading `wait` old: then they go on with the last one.
#[cfg(any(windows, test))]
struct Kept<T> {
    age: Duration,
    wait: Duration,
    state: std::sync::Mutex<KeptState<T>>,
    read: std::sync::Condvar,
}

#[cfg(any(windows, test))]
struct KeptState<T> {
    last: Option<(std::time::Instant, Reading<T>)>,
    /// When the reading under way began.
    reading: Option<std::time::Instant>,
    /// Readings finished, so a sender that waited takes the one it waited for.
    finished: u64,
    /// Senders that have begun a wait.
    #[cfg(test)]
    waited: usize,
}

#[cfg(any(windows, test))]
impl<T> Kept<T> {
    fn new(age: Duration, wait: Duration) -> Self {
        Self {
            age,
            wait,
            state: std::sync::Mutex::new(KeptState {
                last: None,
                reading: None,
                finished: 0,
                #[cfg(test)]
                waited: 0,
            }),
            read: std::sync::Condvar::new(),
        }
    }

    fn get(&self, read: impl FnOnce() -> io::Result<T>) -> io::Result<std::sync::Arc<T>> {
        let mut state = crate::lock(&self.state);
        let seen = state.finished;
        loop {
            if let Some((at, last)) = &state.last
                && (state.finished != seen || at.elapsed() < self.age)
            {
                return unkept(last);
            }
            let Some(began) = state.reading else {
                break;
            };
            let left = self.wait.saturating_sub(began.elapsed());
            if left.is_zero() {
                return match &state.last {
                    Some((_, last)) => unkept(last),
                    None => Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "the system has not listed its network interfaces",
                    )),
                };
            }
            #[cfg(test)]
            {
                state.waited += 1;
            }
            state = self
                .read
                .wait_timeout(state, left)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        state.reading = Some(std::time::Instant::now());
        drop(state);
        // Ends the reading even if `read` panics, so no sender waits for it for ever.
        let done = Done(self);
        let found = read()
            .map(std::sync::Arc::new)
            .map_err(|e| (e.kind(), e.to_string()));
        let out = unkept(&found);
        let mut state = crate::lock(&self.state);
        state.last = Some((std::time::Instant::now(), found));
        state.finished += 1;
        drop(state);
        drop(done);
        out
    }
}

#[cfg(any(windows, test))]
struct Done<'a, T>(&'a Kept<T>);

#[cfg(any(windows, test))]
impl<T> Drop for Done<'_, T> {
    fn drop(&mut self) {
        crate::lock(&self.0.state).reading = None;
        self.0.read.notify_all();
    }
}

#[cfg(any(windows, test))]
fn unkept<T>(reading: &Reading<T>) -> io::Result<std::sync::Arc<T>> {
    match reading {
        Ok(found) => Ok(std::sync::Arc::clone(found)),
        Err((kind, why)) => Err(io::Error::new(*kind, why.clone())),
    }
}

#[cfg(windows)]
pub(super) struct Interfaces {
    read: Box<dyn Fn() -> io::Result<Vec<openlab_adapters::Adapter>> + Send + Sync>,
    listed: Kept<Vec<openlab_adapters::Adapter>>,
}

#[cfg(windows)]
impl Default for Interfaces {
    fn default() -> Self {
        Self::reading(Box::new(openlab_adapters::adapters), LIST_AGE)
    }
}

#[cfg(windows)]
impl Interfaces {
    fn reading(
        read: Box<dyn Fn() -> io::Result<Vec<openlab_adapters::Adapter>> + Send + Sync>,
        age: Duration,
    ) -> Self {
        Self {
            read,
            listed: Kept::new(age, LIST_WAIT),
        }
    }

    pub(super) fn route(&self, name: &str, to: &SocketAddr) -> io::Result<Route> {
        let all = self.listed.get(&self.read)?;
        openlab_adapters::route(&all, name, to.ip())
            .map_err(|e| io::Error::new(io::ErrorKind::NotFound, e))
    }
}

/// A UDP socket that sends by `route`, bound to any port.
pub(super) fn udp_socket(v4: bool, route: &Route) -> io::Result<UdpSocket> {
    let domain = if v4 { Domain::IPV4 } else { Domain::IPV6 };
    let socket = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
    bind_device(&socket, route, v4)?;
    #[cfg(windows)]
    match route.source {
        Some(source) => socket.set_multicast_if_v4(&source)?,
        None => socket.set_multicast_if_v6(route.index)?,
    }
    if v4 {
        socket.set_broadcast(true)?;
    }
    socket.bind(&SockAddr::from(local(v4, route)))?;
    Ok(socket.into())
}

/// A TCP connection to `to` leaving by `route`.
pub(super) fn tcp_connect(
    to: &SocketAddr,
    route: &Route,
    timeout: Duration,
) -> io::Result<TcpStream> {
    let socket = Socket::new(Domain::for_address(*to), Type::STREAM, Some(Protocol::TCP))?;
    bind_device(&socket, route, to.is_ipv4())?;
    #[cfg(windows)]
    socket.bind(&SockAddr::from(local(to.is_ipv4(), route)))?;
    socket.connect_timeout(&SockAddr::from(*to), timeout)?;
    Ok(socket.into())
}

/// The address a socket is bound to before it sends: on Windows the adapter's own for IPv4,
/// so the system cannot send by another; elsewhere any.
fn local(v4: bool, route: &Route) -> SocketAddr {
    #[cfg(windows)]
    if let Some(source) = route.source {
        return SocketAddr::from((source, 0));
    }
    #[cfg(not(windows))]
    let _ = route;
    if v4 {
        SocketAddr::from(([0, 0, 0, 0], 0))
    } else {
        SocketAddr::from(([0u16; 8], 0))
    }
}

#[cfg(windows)]
fn bind_device(socket: &Socket, route: &Route, v4: bool) -> io::Result<()> {
    use std::os::windows::io::AsSocket;
    openlab_adapters::send_by(socket.as_socket(), v4, route.index)
}

#[cfg(target_os = "macos")]
fn bind_device(socket: &Socket, interface: &str, v4: bool) -> io::Result<()> {
    let index = index_of(interface)?;
    if v4 {
        socket.bind_device_by_index_v4(Some(index))
    } else {
        socket.bind_device_by_index_v6(Some(index))
    }
}

/// The system's number for the interface named `name`.
#[cfg(target_os = "macos")]
fn index_of(name: &str) -> io::Result<std::num::NonZeroU32> {
    use std::ffi::{CString, c_char, c_uint};
    unsafe extern "C" {
        fn if_nametoindex(name: *const c_char) -> c_uint;
    }
    let c_name = CString::new(name)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "bad interface name"))?;
    // SAFETY: `c_name` is a NUL-terminated string that outlives the call, which only reads it.
    let index = unsafe { if_nametoindex(c_name.as_ptr()) };
    std::num::NonZeroU32::new(index).ok_or_else(|| unknown(name))
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn bind_device(socket: &Socket, interface: &str, _v4: bool) -> io::Result<()> {
    const ENODEV: i32 = 19;
    socket
        .bind_device(Some(interface.as_bytes()))
        .map_err(|e| match e.raw_os_error() {
            Some(ENODEV) => unknown(interface),
            _ => e,
        })
}

#[cfg(not(any(
    windows,
    target_os = "macos",
    target_os = "linux",
    target_os = "android"
)))]
fn bind_device(_: &Socket, _: &str, _: bool) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "choosing a network interface is not supported on this system",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "android"))]
    use std::io::{Read, Write};
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "android"))]
    use std::net::{Ipv4Addr, TcpListener};

    /// The loopback interface's name on this system.
    #[cfg(target_os = "macos")]
    const LOOPBACK: &str = "lo0";
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const LOOPBACK: &str = "lo";

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "android"))]
    #[test]
    fn a_udp_socket_bound_to_the_loopback_interface_reaches_a_listener_on_it() {
        let listener = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let sender = udp_socket(true, &LOOPBACK.to_owned()).unwrap();
        sender
            .send_to(b"ping", listener.local_addr().unwrap())
            .unwrap();
        let mut buf = [0u8; 8];
        let (n, _) = listener.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"ping");
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "android"))]
    #[test]
    fn a_tcp_connection_bound_to_the_loopback_interface_reaches_a_listener_on_it() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut out = tcp_connect(
            &listener.local_addr().unwrap(),
            &LOOPBACK.to_owned(),
            Duration::from_secs(5),
        )
        .unwrap();
        out.write_all(b"ping").unwrap();
        drop(out);
        let (mut got, _) = listener.accept().unwrap();
        let mut text = Vec::new();
        got.read_to_end(&mut text).unwrap();
        assert_eq!(text, b"ping");
    }

    /// An interface the computer does not have fails the send with its name, on every path.
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "android"))]
    #[test]
    fn an_interface_the_computer_lacks_is_refused_by_name() {
        let name = "nosuch9".to_owned();
        let to = SocketAddr::from((Ipv4Addr::LOCALHOST, 9));
        for e in [
            udp_socket(true, &name).unwrap_err(),
            tcp_connect(&to, &name, Duration::from_secs(1)).unwrap_err(),
        ] {
            assert!(
                e.to_string().contains("no network interface named nosuch9"),
                "{e}"
            );
        }
    }

    /// A Windows name, or one cut short to a real interface's, is never bound.
    #[cfg(not(windows))]
    #[test]
    fn a_name_no_interface_here_can_have_is_refused_before_the_system_sees_it() {
        let to = SocketAddr::from(([127, 0, 0, 1], 9));
        for name in ["", "Ethernet (USB adapter)", "lo\0x"] {
            let e = Interfaces.route(name, &to).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::NotFound, "{name:?}");
        }
    }

    /// A missing adapter and a fade at 120 messages a second do not read the list each time.
    #[test]
    fn one_reading_serves_every_send_within_its_age_a_failed_one_too() {
        let reads = std::cell::Cell::new(0);
        let read = |found: io::Result<u8>| {
            reads.set(reads.get() + 1);
            found
        };
        let kept = Kept::new(Duration::from_secs(3600), Duration::ZERO);
        for _ in 0..240 {
            assert_eq!(*kept.get(|| read(Ok(7))).unwrap(), 7);
        }
        assert_eq!(reads.get(), 1);

        let kept = Kept::<u8>::new(Duration::from_secs(3600), Duration::ZERO);
        for _ in 0..240 {
            let e = kept
                .get(|| read(Err(io::Error::other("no list"))))
                .unwrap_err();
            assert_eq!(e.to_string(), "no list");
        }
        assert_eq!(reads.get(), 2);

        // One too old is read again.
        let kept = Kept::new(Duration::ZERO, Duration::ZERO);
        kept.get(|| read(Ok(1))).unwrap();
        assert_eq!(*kept.get(|| read(Ok(2))).unwrap(), 2);
        assert_eq!(reads.get(), 4);
    }

    /// A read that does not end holds up no sender past the bound: they go on with the last
    /// list, and with none yet they are told so. Neither reads a second time.
    #[test]
    fn a_reading_that_overruns_is_not_waited_for_and_the_lock_is_free() {
        let kept = Kept::<u8>::new(Duration::ZERO, Duration::ZERO);
        let first = kept.get(|| {
            let e = kept.get(|| panic!("read twice at once")).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::TimedOut);
            Ok(1)
        });
        assert_eq!(*first.unwrap(), 1);
        let fresh = kept.get(|| {
            assert!(kept.state.try_lock().is_ok());
            assert_eq!(*kept.get(|| panic!("read twice at once"))?, 1);
            Ok(2)
        });
        assert_eq!(*fresh.unwrap(), 2);
    }

    /// Cues fired together just after an adapter returns: the second must not be answered from
    /// the list made while it was away, while the first is still reading the new one.
    #[test]
    fn a_sender_takes_the_reading_under_way_over_one_past_its_age() {
        let kept = Kept::new(Duration::ZERO, Duration::from_secs(3600));
        kept.get(|| Ok("away")).unwrap();
        let (begun, has_begun) = std::sync::mpsc::channel();
        let (finish, may_finish) = std::sync::mpsc::channel::<()>();
        std::thread::scope(|scope| {
            let kept = &kept;
            scope.spawn(move || {
                kept.get(|| {
                    begun.send(()).unwrap();
                    may_finish.recv().unwrap();
                    Ok("back")
                })
                .unwrap();
            });
            has_begun.recv().unwrap();
            let second = scope.spawn(|| *kept.get(|| panic!("read twice at once")).unwrap());
            crate::spin::spin_until("the second sender neither waited nor answered", || {
                second.is_finished() || crate::lock(&kept.state).waited > 0
            });
            finish.send(()).unwrap();
            assert_eq!(second.join().unwrap(), "back");
        });
    }

    #[cfg(windows)]
    mod windows {
        use std::io::{Read, Write};
        use std::net::{Ipv4Addr, TcpListener};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        use openlab_adapters::{Adapter, adapters, listed};

        use super::*;

        fn loopback() -> (String, Route) {
            let all = adapters().unwrap();
            let name = listed(&all)
                .into_iter()
                .find(|(_, a)| *a == Ipv4Addr::LOCALHOST)
                .unwrap()
                .0
                .to_owned();
            let to = SocketAddr::from((Ipv4Addr::LOCALHOST, 9));
            let route = Interfaces::default().route(&name, &to).unwrap();
            (name, route)
        }

        #[test]
        fn udp_and_tcp_by_the_loopback_adapter_reach_listeners_on_it() {
            let (_, route) = loopback();
            let listener = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            listener
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let sender = udp_socket(true, &route).unwrap();
            assert!(sender.broadcast().unwrap());
            sender
                .send_to(b"ping", listener.local_addr().unwrap())
                .unwrap();
            let mut buf = [0u8; 8];
            let (n, _) = listener.recv_from(&mut buf).unwrap();
            assert_eq!(&buf[..n], b"ping");

            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let to = listener.local_addr().unwrap();
            let mut out = tcp_connect(&to, &route, Duration::from_secs(5)).unwrap();
            out.write_all(b"ping").unwrap();
            drop(out);
            let (mut got, _) = listener.accept().unwrap();
            let mut text = Vec::new();
            got.read_to_end(&mut text).unwrap();
            assert_eq!(text, b"ping");
        }

        /// The loopback adapter has no way to another network, and no other is used.
        #[test]
        fn a_destination_the_adapter_cannot_reach_is_not_sent_by_another() {
            let (_, route) = loopback();
            let sender = udp_socket(true, &route).unwrap();
            assert!(sender.send_to(b"ping", "192.0.2.1:9").is_err());
        }

        #[test]
        fn an_adapter_that_goes_away_is_said_and_used_again_when_it_is_back() {
            let (name, route) = loopback();
            let here = Arc::new(AtomicBool::new(true));
            let seen = Arc::clone(&here);
            let interfaces = Interfaces::reading(
                Box::new(move || {
                    let all: Vec<Adapter> = adapters()?;
                    let keep = seen.load(Ordering::SeqCst);
                    Ok(if keep { all } else { Vec::new() })
                }),
                Duration::ZERO,
            );
            let to = SocketAddr::from((Ipv4Addr::LOCALHOST, 9));
            assert_eq!(interfaces.route(&name, &to).unwrap(), route);
            here.store(false, Ordering::SeqCst);
            let e = interfaces.route(&name, &to).unwrap_err();
            assert!(e.to_string().contains(&name), "{e}");
            here.store(true, Ordering::SeqCst);
            assert_eq!(interfaces.route(&name, &to).unwrap(), route);
        }
    }
}
