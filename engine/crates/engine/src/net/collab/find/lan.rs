// SPDX-License-Identifier: GPL-3.0-or-later

//! The network itself: one socket on multicast DNS's port, which other software on this computer
//! shares, joined to its group on every network this computer is on. IPv4 only: a network with
//! no IPv4 at all is left to typing the address.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::Duration;

use socket2::{Domain, Protocol, SockRef, Socket, Type};

use super::directory::Local;

const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const PORT: u16 = 5353;
/// Networks used at once.
const MAX_LOCALS: usize = 16;

/// What finding shows needs of the network; tests have one of their own.
pub trait Net: Send {
    /// The addresses of this computer that others on its networks reach it by.
    fn locals(&mut self) -> io::Result<Vec<Local>>;
    /// Listens on these networks from now on, and on no others; on none: not at all.
    fn listen(&mut self, on: &[Local]) -> io::Result<()>;
    /// To everybody on the network of `from`.
    fn send(&mut self, from: Ipv4Addr, message: &[u8]);
    /// The length of the next message and where it came from; `None`: none came within `wait`.
    fn receive(&mut self, into: &mut [u8], wait: Duration)
    -> io::Result<Option<(usize, Ipv4Addr)>>;
}

/// This computer's own networks.
#[derive(Debug, Default)]
pub struct Lan {
    /// This computer alone, on a port of a test's own.
    loopback: Option<u16>,
    /// For tests: the other computer's port. Messages go to it alone, with no multicast.
    peer: Option<u16>,
    socket: Option<UdpSocket>,
}

impl Lan {
    /// For tests: nothing leaves this computer or comes from elsewhere.
    #[cfg(feature = "test-support")]
    pub fn loopback(port: u16) -> Self {
        Self {
            loopback: Some(port),
            peer: None,
            socket: None,
        }
    }

    /// As [`Lan::loopback`], but two computers that each have a port and say everything to the
    /// other's: for two engines on a machine that hands multicast to one of them only.
    #[cfg(feature = "test-support")]
    pub fn loopback_pair(port: u16, peer: u16) -> Self {
        Self {
            peer: Some(peer),
            ..Self::loopback(port)
        }
    }

    /// Another on the same networks, not listening.
    pub(super) fn again(&self) -> Self {
        Self {
            loopback: self.loopback,
            peer: self.peer,
            socket: None,
        }
    }

    fn port(&self) -> u16 {
        self.loopback.unwrap_or(PORT)
    }

    /// The port what is heard comes from.
    fn heard_port(&self) -> u16 {
        self.peer.unwrap_or_else(|| self.port())
    }

    fn open(&self, on: &[Local]) -> io::Result<UdpSocket> {
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        // The system's own service has the port too: every socket on it gets every message.
        socket.set_reuse_address(true)?;
        #[cfg(unix)]
        socket.set_reuse_port(true)?;
        socket.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, self.port())).into())?;
        if self.peer.is_some() {
            return Ok(socket.into());
        }
        socket.set_multicast_ttl_v4(255)?;
        // One network that refuses does not keep the others from working.
        let joined = on
            .iter()
            .map(|local| socket.join_multicast_v4(&GROUP, &local.address));
        let results: Vec<io::Result<()>> = joined.collect();
        if results.iter().all(Result::is_err)
            && let Some(Err(e)) = results.into_iter().next()
        {
            return Err(e);
        }
        Ok(socket.into())
    }
}

impl Net for Lan {
    fn locals(&mut self) -> io::Result<Vec<Local>> {
        let mut locals = Vec::new();
        for interface in if_addrs::get_if_addrs()? {
            let if_addrs::IfAddr::V4(v4) = &interface.addr else {
                continue;
            };
            // A tunnel to one other computer carries no multicast.
            let wanted = if self.loopback.is_some() {
                v4.ip == Ipv4Addr::LOCALHOST
            } else {
                interface.is_oper_up() && !interface.is_loopback() && !interface.is_p2p()
            };
            if wanted && locals.len() < MAX_LOCALS {
                locals.push(Local {
                    address: v4.ip,
                    mask: v4.netmask,
                });
            }
        }
        Ok(locals)
    }

    fn listen(&mut self, on: &[Local]) -> io::Result<()> {
        // The old one first: it is on networks that may be gone.
        self.socket = None;
        if !on.is_empty() {
            self.socket = Some(self.open(on)?);
        }
        Ok(())
    }

    fn send(&mut self, from: Ipv4Addr, message: &[u8]) {
        if let Some(socket) = &self.socket {
            // A network just gone, or one the system keeps this program off: what is said there
            // is lost, as on any network, and said again when it is asked for.
            if SockRef::from(socket).set_multicast_if_v4(&from).is_ok() {
                let to = match self.peer {
                    Some(peer) => SocketAddrV4::new(Ipv4Addr::LOCALHOST, peer),
                    None => SocketAddrV4::new(GROUP, self.port()),
                };
                let _ = socket.send_to(message, to);
            }
        }
    }

    fn receive(
        &mut self,
        into: &mut [u8],
        wait: Duration,
    ) -> io::Result<Option<(usize, Ipv4Addr)>> {
        let heard_port = self.heard_port();
        let Some(socket) = &self.socket else {
            return Ok(None);
        };
        // No wait at all would be read as one without end.
        socket.set_read_timeout(Some(wait.max(Duration::from_millis(1))))?;
        match socket.recv_from(into) {
            // Every answer comes from that port (RFC 6762, 6), and so do openLab's questions.
            Ok((length, SocketAddr::V4(from))) if from.port() == heard_port => {
                Ok(Some((length, *from.ip())))
            }
            Ok(_) => Ok(Some((0, Ipv4Addr::UNSPECIFIED))),
            Err(e) if is_too_long(&e) => Ok(Some((0, Ipv4Addr::UNSPECIFIED))),
            Err(e) => match e.kind() {
                io::ErrorKind::WouldBlock
                | io::ErrorKind::TimedOut
                | io::ErrorKind::Interrupted => Ok(None),
                _ => Err(e),
            },
        }
    }
}

/// Windows gives a message longer than the buffer as an error (WSAEMSGSIZE); the others cut it.
fn is_too_long(error: &io::Error) -> bool {
    cfg!(windows) && error.raw_os_error() == Some(10040)
}
