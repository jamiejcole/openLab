// SPDX-License-Identifier: GPL-3.0-or-later

//! This computer's network addresses, for a console to be pointed at.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};

/// The IPv4 addresses of this computer on its networks, each once: none with no network. Looked
/// up by the computer's own name, which Windows answers from its own adapters; it may still wait
/// on the system, so it is not for the thread that draws.
pub fn ipv4() -> Vec<Ipv4Addr> {
    let own = std::env::var("COMPUTERNAME").ok();
    let named = own
        .and_then(|name| (name.as_str(), 0).to_socket_addrs().ok())
        .into_iter()
        .flatten()
        .map(|a| a.ip());
    networks(named.chain(outward()))
}

/// Where a message for another network leaves from. Nothing is sent: a datagram socket's
/// connection is only a choice of route.
fn outward() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // An address kept for documentation: no real computer's.
    let elsewhere = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 1), 9));
    socket.connect(elsewhere).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

fn networks(found: impl Iterator<Item = IpAddr>) -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    for ip in found {
        if let IpAddr::V4(ip) = ip
            && !ip.is_loopback()
            && !ip.is_unspecified()
            && !out.contains(&ip)
        {
            out.push(ip);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_told_once_and_the_computers_own_loop_never() {
        let found = [
            "10.0.0.4",
            "127.0.0.1",
            "::1",
            "0.0.0.0",
            "10.0.0.4",
            "192.168.1.9",
        ];
        let found = found.iter().filter_map(|a| a.parse().ok());
        assert_eq!(
            networks(found),
            [Ipv4Addr::new(10, 0, 0, 4), Ipv4Addr::new(192, 168, 1, 9)]
        );
    }
}
