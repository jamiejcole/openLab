// SPDX-License-Identifier: GPL-3.0-or-later

//! The addresses other computers reach this one at, to be typed on one that joins.
//!
//! Told is one for each network this computer is on, the one it reaches the most by first, as on a
//! computer with a cable and a wireless network. Nothing is sent to find them out.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};

use if_addrs::{IfAddr, Interface};
use openlab_core::COLLAB_PORT;

/// More would not be read, and each is a line of the page's room.
const MOST: usize = 4;

/// One address of this computer, as far as it matters here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Own {
    ip: IpAddr,
    /// The bits of `ip` that name the network it is on.
    prefix: u8,
    up: bool,
    /// It leads to one other place, as a private network's tunnel does.
    tunnel: bool,
}

impl Own {
    fn network(&self) -> (bool, u128) {
        let (bits, width) = match self.ip {
            IpAddr::V4(ip) => (u128::from(u32::from(ip)), 32),
            IpAddr::V6(ip) => (u128::from(ip), 128),
        };
        let host = width - u32::from(self.prefix).min(width);
        (self.ip.is_ipv4(), bits.checked_shr(host).unwrap_or(0))
    }

    /// Whether another computer can type it. One of IPv6 for a single cable or air (fe80) needs
    /// the name of the other computer's own interface with it.
    fn is_typed(&self) -> bool {
        self.up
            && !self.ip.is_loopback()
            && !self.ip.is_unspecified()
            && match self.ip {
                IpAddr::V4(_) => true,
                IpAddr::V6(ip) => ip.segments()[0] & 0xffc0 != 0xfe80,
            }
    }

    /// An address a computer gave itself because nobody else did: good between two computers
    /// joined by a cable, and seldom what is meant where there is another.
    fn is_makeshift(&self) -> bool {
        matches!(self.ip, IpAddr::V4(ip) if ip.is_link_local())
    }
}

/// This computer's own, from the system. It can take long: never on a thread others wait for.
pub fn of_this_computer() -> io::Result<Vec<IpAddr>> {
    let own: Vec<Own> = if_addrs::get_if_addrs()?.iter().map(own).collect();
    Ok(to_type(&own, first_choice()))
}

fn own(interface: &Interface) -> Own {
    let prefix = match &interface.addr {
        IfAddr::V4(v4) => v4.prefixlen,
        IfAddr::V6(v6) => v6.prefixlen,
    };
    Own {
        ip: interface.ip(),
        prefix,
        up: interface.is_oper_up(),
        tunnel: interface.is_p2p(),
    }
}

/// The address this computer would call from. Nothing is sent: a datagram socket is only told
/// whom it would send to (an address kept for examples, RFC 5737).
fn first_choice() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// Those worth typing, the likeliest first: of each network one, IPv6 where there is no IPv4.
fn to_type(own: &[Own], first: Option<IpAddr>) -> Vec<IpAddr> {
    let mut own: Vec<Own> = own.iter().copied().filter(Own::is_typed).collect();
    if own.iter().any(|o| o.ip.is_ipv4()) {
        own.retain(|o| o.ip.is_ipv4());
    }
    // All of this computer's calls may leave by a tunnel, and the computer beside it not know of it.
    if own.iter().any(|o| !o.tunnel) {
        own.retain(|o| !o.tunnel);
    }
    own.sort_by_key(|o| (o.is_makeshift(), Some(o.ip) != first));
    let mut networks = Vec::new();
    own.retain(|o| {
        let new = !networks.contains(&o.network());
        networks.push(o.network());
        new
    });
    own.into_iter().map(|o| o.ip).take(MOST).collect()
}

/// As a joining computer takes it: the port only where it is not the usual one.
pub fn written(ip: IpAddr, port: u16) -> String {
    match port {
        COLLAB_PORT => ip.to_string(),
        port => SocketAddr::new(ip, port).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use openlab_core::CollabAddress;

    use super::*;

    fn up(ip: &str, prefix: u8) -> Own {
        Own {
            ip: ip.parse().unwrap(),
            prefix,
            up: true,
            tunnel: false,
        }
    }

    fn told(own: &[Own], first: &str) -> Vec<String> {
        let told = to_type(own, first.parse().ok());
        told.iter().map(IpAddr::to_string).collect()
    }

    #[test]
    fn one_address_of_each_network_is_told_and_none_that_is_of_this_computer_alone() {
        let own = [
            up("127.0.0.1", 8),
            up("::1", 128),
            up("fe80::1", 64),
            up("169.254.7.7", 16),
            up("10.0.0.5", 24),
            up("192.168.0.3", 24),
            up("192.168.0.121", 24),
            up("2001:db8::5", 64),
            Own {
                up: false,
                ..up("172.16.0.9", 16)
            },
        ];
        // The one it calls from leads, and stands for its network.
        let wireless = ["192.168.0.121", "10.0.0.5", "169.254.7.7"];
        assert_eq!(told(&own, "192.168.0.121"), wireless);
        assert_eq!(
            told(&own, ""),
            ["10.0.0.5", "192.168.0.3", "169.254.7.7"],
            "with no way out, as the system lists them"
        );
        assert_eq!(told(&own[..3], ""), [""; 0]);
        assert_eq!(told(&own[7..], ""), ["2001:db8::5"], "no IPv4 there");
        let tunnel = Own {
            tunnel: true,
            ..up("10.8.0.2", 32)
        };
        assert_eq!(
            told(&[tunnel, up("10.0.0.5", 24)], "10.8.0.2"),
            ["10.0.0.5"]
        );
        assert_eq!(told(&[tunnel], "10.8.0.2"), ["10.8.0.2"], "all there is");
        let many: Vec<Own> = (0..20).map(|n| up(&format!("10.0.{n}.1"), 24)).collect();
        assert_eq!(told(&many, "").len(), MOST);
    }

    #[test]
    fn an_address_is_written_as_the_connect_window_reads_it() {
        for (ip, port, text) in [
            ("192.168.0.3", COLLAB_PORT, "192.168.0.3"),
            ("192.168.0.3", 4000, "192.168.0.3:4000"),
            ("2001:db8::5", COLLAB_PORT, "2001:db8::5"),
            ("2001:db8::5", 4000, "[2001:db8::5]:4000"),
        ] {
            let ip = ip.parse().unwrap();
            assert_eq!(written(ip, port), text);
            let read = CollabAddress::parse(text).unwrap();
            assert_eq!((read.host.parse(), read.port), (Ok(ip), port));
        }
    }

    /// Whatever networks the computer of a test is on.
    #[test]
    fn the_system_is_asked_without_a_failure() {
        let told = of_this_computer().unwrap();
        assert!(told.iter().all(|ip| !ip.is_loopback()));
    }
}
