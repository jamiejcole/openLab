// SPDX-License-Identifier: GPL-3.0-or-later

use super::drain::Drains;
use super::*;

/// Where a message goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    pub host: String,
    pub port: u16,
    pub protocol: NetworkProtocol,
    /// The network interface to send from; none: the system routes it.
    pub interface: Option<String>,
}

impl Destination {
    pub(super) fn of(patch: &NetworkPatch) -> Self {
        Self {
            host: patch.host.clone(),
            port: patch.port,
            protocol: patch.protocol,
            interface: patch.interface.clone(),
        }
    }
}

impl fmt::Display for Destination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let proto = match self.protocol {
            NetworkProtocol::Udp => "udp",
            NetworkProtocol::Tcp => "tcp",
        };
        write!(f, "{proto}://{}:{}", self.host, self.port)?;
        match &self.interface {
            Some(interface) => write!(f, " via {interface}"),
            None => Ok(()),
        }
    }
}

/// The things done on the network, replaceable in tests. All block, and only ever run on
/// worker threads.
pub trait Transport: Send + Sync {
    /// Delivers one packet (UDP: a datagram; TCP: connects and writes the SLIP frame).
    /// `resolved` is what the last successful look-up of the host found, empty if there is
    /// none (an IP address, or a name not looked up yet): then the sender resolves it itself.
    fn send(&self, to: &Destination, resolved: &[SocketAddr], packet: &[u8]) -> Result<(), String>;
    /// Delivers the bytes of a text or hex message, unframed (UDP: a datagram; TCP: a
    /// connection of its own, which then waits for [`Transport::drain`]).
    fn send_raw(
        &self,
        to: &Destination,
        resolved: &[SocketAddr],
        packet: &[u8],
    ) -> Result<(), String> {
        self.send(to, resolved, packet)
    }
    /// Looks, without waiting, at the connections to `to` that wait for the device to close its
    /// end; whether any is left to look at again.
    fn drain(&self, _to: &Destination) -> bool {
        false
    }
    /// The addresses of `host`: a name look-up only.
    fn resolve(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, String>;
    /// Milliseconds on a monotonic clock; only differences matter. The age of a queued
    /// message is measured on it (tests move it by hand).
    fn now_ms(&self) -> u64 {
        monotonic_ms()
    }
}

pub(super) fn set_cache(cache: &Resolved, addrs: &[SocketAddr]) {
    let mut c = crate::lock(cache);
    c.clear();
    c.extend_from_slice(addrs);
}

pub(super) fn monotonic_ms() -> u64 {
    static BASE: OnceLock<Instant> = OnceLock::new();
    let base = BASE.get_or_init(Instant::now);
    u64::try_from(base.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// The real network.
#[derive(Default)]
pub struct SystemTransport {
    /// By address family (true: IPv4) and interface (none: the system's choice).
    udp: Mutex<UdpSockets>,
    interfaces: interface::Interfaces,
    pub(super) drains: Mutex<Drains>,
}

/// Keyed by address family (true: IPv4) and interface route (none: the system's choice).
type UdpSockets = HashMap<UdpKey, Arc<UdpSocket>>;
type UdpKey = (bool, Option<interface::Route>);

/// Sockets kept at once. A show names a handful of interfaces; past this the table starts
/// again (a sender holding a dropped socket keeps using it).
const MAX_UDP_SOCKETS: usize = 16;

impl SystemTransport {
    /// One socket per address family and interface, kept so every UDP message leaves from the
    /// same source port (a receiver that answers, or filters by source, sees one sender).
    fn udp(&self, key: &UdpKey) -> Result<Arc<UdpSocket>, String> {
        let (v4, route) = key;
        let v4 = *v4;
        let mut sockets = self
            .udp
            .lock()
            .map_err(|_| "socket state poisoned".to_owned())?;
        if let Some(socket) = sockets.get(key) {
            return Ok(Arc::clone(socket));
        }
        let socket = match route {
            Some(route) => interface::udp_socket(v4, route).map_err(|e| e.to_string())?,
            None => {
                let bind = if v4 {
                    SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
                } else {
                    SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
                };
                let socket = UdpSocket::bind(bind).map_err(|e| e.to_string())?;
                // A patch may name a broadcast address, which a socket must ask to send to.
                if v4 {
                    socket.set_broadcast(true).map_err(|e| e.to_string())?;
                }
                socket
            }
        };
        let socket = Arc::new(socket);
        if sockets.len() >= MAX_UDP_SOCKETS {
            sockets.clear();
        }
        sockets.insert(key.clone(), Arc::clone(&socket));
        Ok(socket)
    }
}

impl SystemTransport {
    /// Sends one datagram by the interface named, or as the system routes it. A socket bound
    /// to an interface that fails is dropped, so the next one is made afresh.
    fn send_udp(
        &self,
        interface: Option<&str>,
        to: &SocketAddr,
        packet: &[u8],
    ) -> Result<(), String> {
        // Found before the sockets are locked: looking may wait on the system, and the
        // destinations that name no interface must not wait with it.
        let key = (to.is_ipv4(), self.route(interface, to)?);
        let socket = self.udp(&key)?;
        socket.send_to(packet, to).map(|_| ()).map_err(|e| {
            if key.1.is_some()
                && let Ok(mut sockets) = self.udp.lock()
            {
                sockets.remove(&key);
            }
            e.to_string()
        })
    }

    /// The route of the interface a destination names, if it names one.
    fn route(
        &self,
        interface: Option<&str>,
        to: &SocketAddr,
    ) -> Result<Option<interface::Route>, String> {
        interface
            .map(|name| self.interfaces.route(name, to))
            .transpose()
            .map_err(|e| e.to_string())
    }
}

/// A host without the brackets an IPv6 address may be written in.
fn bare(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host)
}

pub(super) fn addresses(host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    let found: Vec<SocketAddr> = (bare(host), port)
        .to_socket_addrs()
        .map_err(|e| e.to_string())?
        .collect();
    if found.is_empty() {
        Err("the host has no address".to_owned())
    } else {
        Ok(found)
    }
}

/// IPv4 addresses first, each family in the resolver's order. Most OSC receivers bind IPv4
/// only, and on macOS a name such as `localhost` can resolve to `::1` first, which a UDP
/// sender would never learn was the wrong choice (QLab's behaviour here is unverified).
pub fn prefer_ipv4(addrs: &[SocketAddr]) -> Vec<SocketAddr> {
    let (v4, v6): (Vec<SocketAddr>, Vec<SocketAddr>) =
        addrs.iter().copied().partition(SocketAddr::is_ipv4);
    v4.into_iter().chain(v6).collect()
}

/// The IP address a host is written as, if it is one.
pub(super) fn literal(host: &str) -> Option<std::net::IpAddr> {
    bare(host).parse().ok()
}

/// The address a message goes to, of those found for its host ([`prefer_ipv4`]).
pub(super) fn first_address(addrs: &[SocketAddr]) -> Option<&SocketAddr> {
    (addrs.iter().find(|a| a.is_ipv4())).or_else(|| addrs.first())
}

/// Where a message to `to` goes: the addresses found for it, or its host resolved now.
fn found(to: &Destination, resolved: &[SocketAddr]) -> Result<Vec<SocketAddr>, String> {
    Ok(prefer_ipv4(&if resolved.is_empty() {
        addresses(&to.host, to.port)?
    } else {
        resolved.to_vec()
    }))
}

impl SystemTransport {
    /// A TCP connection to the first of `found` that takes one.
    fn connect(&self, to: &Destination, found: Vec<SocketAddr>) -> Result<TcpStream, String> {
        let mut last = "the host has no address".to_owned();
        for addr in found {
            let connected = match self.route(to.interface.as_deref(), &addr) {
                Ok(Some(route)) => {
                    interface::tcp_connect(&addr, &route, TCP_TIMEOUT).map_err(|e| e.to_string())
                }
                Ok(None) => {
                    TcpStream::connect_timeout(&addr, TCP_TIMEOUT).map_err(|e| e.to_string())
                }
                Err(e) => Err(e),
            };
            match connected {
                Ok(stream) => {
                    stream.set_nodelay(true).map_err(|e| e.to_string())?;
                    return Ok(stream);
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// Writes `packet` to a new connection and gives it back.
    fn write_tcp(
        &self,
        to: &Destination,
        found: Vec<SocketAddr>,
        packet: &[u8],
    ) -> Result<TcpStream, String> {
        let mut stream = self.connect(to, found)?;
        stream
            .set_write_timeout(Some(TCP_TIMEOUT))
            .and_then(|()| stream.write_all(packet))
            .and_then(|()| stream.flush())
            .map_err(|e| e.to_string())?;
        Ok(stream)
    }
}

impl Transport for SystemTransport {
    fn send(&self, to: &Destination, resolved: &[SocketAddr], packet: &[u8]) -> Result<(), String> {
        let found = found(to, resolved)?;
        match to.protocol {
            NetworkProtocol::Udp => {
                let first = found.first().ok_or("the host has no address")?;
                let interface = to.interface.as_deref();
                let sent = self.send_udp(interface, first, packet);
                if sent.is_ok() || interface.is_none() {
                    return sent;
                }
                // The interface may have gone and come back since its socket was made: once
                // more, on a new one bound by the same name.
                self.send_udp(interface, first, packet)
            }
            NetworkProtocol::Tcp => self.write_tcp(to, found, packet).map(drop),
        }
    }

    fn send_raw(
        &self,
        to: &Destination,
        resolved: &[SocketAddr],
        packet: &[u8],
    ) -> Result<(), String> {
        match to.protocol {
            NetworkProtocol::Udp => self.send(to, resolved, packet),
            NetworkProtocol::Tcp => {
                let stream = self.write_tcp(to, found(to, resolved)?, packet)?;
                crate::lock(&self.drains).add(to, stream, self.now_ms());
                Ok(())
            }
        }
    }

    fn drain(&self, to: &Destination) -> bool {
        crate::lock(&self.drains).tend(to, self.now_ms())
    }

    fn resolve(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
        addresses(host, port)
    }
}

/// The transport a [`Control`](super::Control) uses.
#[derive(Clone)]
pub struct NetTransport(pub Arc<dyn Transport>);

impl Default for NetTransport {
    fn default() -> Self {
        Self(Arc::new(SystemTransport::default()))
    }
}

impl fmt::Debug for NetTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NetTransport")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The loopback interface, by this system's name for it.
    #[cfg(target_os = "macos")]
    fn loopback() -> String {
        "lo0".to_owned()
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn loopback() -> String {
        "lo".to_owned()
    }
    #[cfg(windows)]
    fn loopback() -> String {
        let all = openlab_adapters::adapters().unwrap();
        openlab_adapters::listed(&all)
            .into_iter()
            .find(|(_, a)| *a == Ipv4Addr::LOCALHOST)
            .unwrap()
            .0
            .to_owned()
    }

    fn listening() -> (UdpSocket, Destination) {
        let listener = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let to = Destination {
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
            protocol: NetworkProtocol::Udp,
            interface: Some(loopback()),
        };
        (listener, to)
    }

    /// A socket left from an interface that went away fails its first send: the message still
    /// goes, on a new socket bound to the same interface.
    #[test]
    fn the_first_message_after_an_interface_comes_back_is_not_lost() {
        let (listener, to) = listening();
        let transport = SystemTransport::default();
        let at = listener.local_addr().unwrap();
        let key = (true, transport.route(to.interface.as_deref(), &at).unwrap());
        // A socket shut for writing stands for the stale one: its sends fail.
        let stale = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        stale.connect(at).unwrap();
        socket2::SockRef::from(&stale)
            .shutdown(std::net::Shutdown::Write)
            .unwrap();
        assert!(stale.send_to(b"lost", at).is_err());
        crate::lock(&transport.udp).insert(key, Arc::new(stale));
        transport.send(&to, &[], b"ping").unwrap();
        let mut buf = [0; 8];
        assert_eq!(listener.recv(&mut buf).unwrap(), 4);
        assert_eq!(&buf[..4], b"ping");
    }

    /// A broadcast address is one a patch may name, with an interface or without.
    #[test]
    fn udp_messages_may_go_to_a_broadcast_address() {
        let (listener, mut to) = listening();
        let transport = SystemTransport::default();
        for interface in [None, to.interface.clone()] {
            to.interface = interface;
            transport.send(&to, &[], b"ping").unwrap();
        }
        let sockets = crate::lock(&transport.udp);
        assert_eq!(sockets.len(), 2);
        assert!(sockets.values().all(|s| s.broadcast().unwrap()));
        drop(sockets);
        drop(listener);
        // Only Linux's loopback takes a broadcast to deliver.
        #[cfg(target_os = "linux")]
        {
            let listener = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
            listener
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            to.host = "127.255.255.255".into();
            to.port = listener.local_addr().unwrap().port();
            for interface in [None, Some(loopback())] {
                to.interface = interface;
                transport.send(&to, &[], b"ping").unwrap();
                assert_eq!(listener.recv(&mut [0; 8]).unwrap(), 4);
            }
        }
    }
}
