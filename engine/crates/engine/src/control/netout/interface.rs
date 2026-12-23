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

    /// Nothing is kept between sends here.
    #[allow(clippy::unused_self)]
    pub(super) fn forget(&self) {}
}

#[cfg(not(windows))]
fn unknown(name: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("this computer has no network interface named {name}"),
    )
}

/// How long one reading of the adapter list serves: a cue that resends 120 times a second
/// does not read it each time, and an adapter that comes back is used at once.
#[cfg(windows)]
const LIST_AGE: Duration = Duration::from_millis(500);

#[cfg(windows)]
type Listed = Option<(std::time::Instant, Vec<openlab_adapters::Adapter>)>;

#[cfg(windows)]
pub(super) struct Interfaces {
    read: Box<dyn Fn() -> io::Result<Vec<openlab_adapters::Adapter>> + Send + Sync>,
    age: Duration,
    listed: std::sync::Mutex<Listed>,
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
            age,
            listed: std::sync::Mutex::new(None),
        }
    }

    pub(super) fn route(&self, name: &str, to: &SocketAddr) -> io::Result<Route> {
        let mut listed = crate::lock(&self.listed);
        if let Some((at, all)) = &*listed
            && at.elapsed() < self.age
            && let Ok(route) = openlab_adapters::route(all, name, to.ip())
        {
            return Ok(route);
        }
        // Too old, or without the adapter, which may be back since: read it again.
        *listed = None;
        let all = (self.read)()?;
        let route = openlab_adapters::route(&all, name, to.ip());
        *listed = Some((std::time::Instant::now(), all));
        route.map_err(|e| io::Error::new(io::ErrorKind::NotFound, e))
    }

    /// Has the next send read the adapters again.
    pub(super) fn forget(&self) {
        *crate::lock(&self.listed) = None;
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
