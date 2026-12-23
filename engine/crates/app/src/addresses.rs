// SPDX-License-Identifier: GPL-3.0-or-later

//! This computer's network addresses, for a console to be pointed at.

use std::net::Ipv4Addr;
#[cfg(not(windows))]
use std::net::{IpAddr, SocketAddr, UdpSocket};

use openlab_adapters::Adapter;

/// The IPv4 addresses of this computer on its networks, each once: none with no network. They
/// are those of the adapters that are up, the list the engine sends by.
pub fn ipv4(adapters: &[Adapter]) -> Vec<Ipv4Addr> {
    let listed = adapters
        .iter()
        .filter(|a| a.up)
        .flat_map(|a| &a.ipv4)
        .map(|a| a.address);
    // Only Windows lists adapters (the app ships only there): elsewhere, where its tests run,
    // the address a message for another network leaves from.
    #[cfg(not(windows))]
    let listed = listed.chain(outward());
    networks(listed)
}

/// Where a message for another network leaves from. Nothing is sent: a datagram socket's
/// connection is only a choice of route.
#[cfg(not(windows))]
fn outward() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // An address kept for documentation: no real computer's.
    let elsewhere = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 1), 9));
    socket.connect(elsewhere).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) => Some(ip),
        IpAddr::V6(_) => None,
    }
}

fn networks(found: impl Iterator<Item = Ipv4Addr>) -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    for ip in found {
        if !ip.is_loopback() && !ip.is_unspecified() && !out.contains(&ip) {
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
