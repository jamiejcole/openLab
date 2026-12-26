// SPDX-License-Identifier: GPL-3.0-or-later

//! This computer's network adapters on Windows, and which of them a message leaves by. The
//! engine sends by them and the Windows app lists them, so both read the same list. Choosing
//! is pure, and works on every system; only reading the list and pinning a socket are
//! Windows'. Both talk to the system and may wait on it: neither is for a thread that draws,
//! runs the show or renders audio. [`time_awake`], the one other thing the engine asks of
//! Windows alone, never waits, and nor does [`steady_ms`], a clock the app and the engine share on
//! every system. The other things of the system the programs share are here as well:
//! [`leave_power_throttling`], the keys held in Show Mode ([`key_hold`]) and the desktops' pictures ([`desktop`]).
//! [`fetch`] is the Windows app's alone: the engine asks nothing of the internet.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr};

pub mod desktop;
pub mod fetch;
pub mod key_hold;
#[cfg(windows)]
mod win32;
#[cfg(windows)]
pub use win32::{send_by, time_awake};

/// Milliseconds on the computer's own steady clock: every program reads the same time on it, nobody can
/// set it, and it counts while the computer sleeps. `None`: this system has none.
pub fn steady_ms() -> Option<u64> {
    #[cfg(windows)]
    return Some(win32::steady_ms());
    #[cfg(not(windows))]
    unix::steady_ms()
}

/// Asks the system not to slow this process down to save power, however little of it is seen
/// (`on`), or leaves that to the system again. An error is for the log alone: nothing stops for it.
/// Windows' own: elsewhere it does nothing.
pub fn leave_power_throttling(on: bool) -> std::io::Result<()> {
    #[cfg(windows)]
    return win32::leave_power_throttling(on);
    #[cfg(not(windows))]
    {
        let _ = on;
        Ok(())
    }
}

#[cfg(not(windows))]
mod unix {
    #[cfg(target_os = "macos")]
    pub fn steady_ms() -> Option<u64> {
        /// `CLOCK_MONOTONIC_RAW`, which goes on in a sleep.
        const CLOCK: i32 = 4;
        unsafe extern "C" {
            fn clock_gettime_nsec_np(clock: i32) -> u64;
        }
        // SAFETY: takes a plain number and gives one back; 0 is its error.
        let ns = unsafe { clock_gettime_nsec_np(CLOCK) };
        (ns > 0).then_some(ns / 1_000_000)
    }

    /// The time since the computer started, sleep counted (`CLOCK_BOOTTIME`), as the kernel tells it.
    #[cfg(not(target_os = "macos"))]
    pub fn steady_ms() -> Option<u64> {
        let text = std::fs::read_to_string("/proc/uptime").ok()?;
        let (seconds, part) = text.split_whitespace().next()?.split_once('.')?;
        let hundredths = part.get(..2)?.parse::<u64>().ok()?;
        (seconds.parse::<u64>().ok()?.checked_mul(1000)?).checked_add(hundredths * 10)
    }
}

/// One IPv4 address of an adapter, with the length of its subnet's prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ipv4 {
    pub address: Ipv4Addr,
    pub prefix: u8,
}

/// A network adapter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Adapter {
    /// The name Windows shows for it (`Ethernet 2`, `Wi-Fi`).
    pub name: String,
    /// Whether it is connected and working.
    pub up: bool,
    /// The system's numbers for it, for IPv4 and for IPv6; zero: it does not have that one.
    pub index: u32,
    pub index_v6: u32,
    pub ipv4: Vec<Ipv4>,
}

/// The adapters of this computer, in the system's order. Systems other than Windows list
/// none here.
pub fn adapters() -> std::io::Result<Vec<Adapter>> {
    #[cfg(windows)]
    return win32::adapters();
    #[cfg(not(windows))]
    Ok(Vec::new())
}

/// The adapters a destination can be sent by, each with its first IPv4 address: those that
/// are up and have one, the loopback included (a patch may send to this computer), each name
/// once. The macOS app lists its interfaces by the same rule.
pub fn listed(all: &[Adapter]) -> Vec<(&str, Ipv4Addr)> {
    let mut out: Vec<(&str, Ipv4Addr)> = Vec::new();
    for adapter in all.iter().filter(|a| a.up) {
        if let Some(first) = adapter.ipv4.first()
            && !out.iter().any(|(name, _)| *name == adapter.name)
        {
            out.push((&adapter.name, first.address));
        }
    }
    out
}

/// How a message leaves by one adapter.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Route {
    /// The adapter's number for the destination's address family.
    pub index: u32,
    /// The adapter's address an IPv4 message leaves from.
    pub source: Option<Ipv4Addr>,
}

/// Why a message cannot leave by the adapter a destination names. It is never sent by
/// another instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Missing {
    /// The computer has no adapter of that name.
    Unknown(String),
    /// It has one, not connected or without an address.
    Down(String),
    /// It has one with no IPv6, and the destination is an IPv6 address.
    NoIpv6(String),
}

impl fmt::Display for Missing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(name) => {
                write!(f, "this computer has no network interface named {name}")
            }
            Self::Down(name) => write!(f, "the network interface {name} is not connected"),
            Self::NoIpv6(name) => write!(f, "the network interface {name} has no IPv6"),
        }
    }
}

impl std::error::Error for Missing {}

/// The route to `to` by the adapter Windows calls `name`.
pub fn route(all: &[Adapter], name: &str, to: IpAddr) -> Result<Route, Missing> {
    // Of two with one name, the one that can be used, which is the one `listed` shows.
    let named = || all.iter().filter(|a| a.name == name);
    let adapter = named()
        .find(|a| a.up && !a.ipv4.is_empty())
        .or_else(|| named().find(|a| a.up))
        .or_else(|| named().next())
        .ok_or_else(|| Missing::Unknown(name.to_owned()))?;
    let down = || Missing::Down(name.to_owned());
    if !adapter.up {
        return Err(down());
    }
    match to {
        IpAddr::V4(to) => {
            // With several addresses, the one on the destination's subnet.
            let source = adapter
                .ipv4
                .iter()
                .find(|a| same_subnet(a, to))
                .or_else(|| adapter.ipv4.first())
                .ok_or_else(down)?;
            if adapter.index == 0 {
                return Err(down());
            }
            Ok(Route {
                index: adapter.index,
                source: Some(source.address),
            })
        }
        IpAddr::V6(_) if adapter.index_v6 == 0 => Err(Missing::NoIpv6(name.to_owned())),
        IpAddr::V6(_) => Ok(Route {
            index: adapter.index_v6,
            source: None,
        }),
    }
}

fn same_subnet(own: &Ipv4, to: Ipv4Addr) -> bool {
    let mask = u32::MAX
        .checked_shl(32u32.saturating_sub(u32::from(own.prefix)))
        .unwrap_or(0);
    u32::from(own.address) & mask == u32::from(to) & mask
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The one clock both sides of a connection go by: another program reads the same time on it.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_steady_clock_goes_on() {
        let first = steady_ms().unwrap();
        assert!(first > 0);
        let on = (0..100_000_000)
            .filter_map(|_| steady_ms())
            .find(|t| *t != first);
        assert!(on.is_some_and(|t| t > first && t < first + 60_000));
    }

    fn adapter(name: &str, index: u32, up: bool, addresses: &[([u8; 4], u8)]) -> Adapter {
        Adapter {
            name: name.to_owned(),
            up,
            index,
            index_v6: 0,
            ipv4: addresses
                .iter()
                .map(|&(a, prefix)| Ipv4 {
                    address: a.into(),
                    prefix,
                })
                .collect(),
        }
    }

    fn pc() -> Vec<Adapter> {
        vec![
            adapter(
                "Ethernet 2",
                7,
                true,
                &[([10, 0, 0, 5], 24), ([192, 168, 1, 5], 24)],
            ),
            adapter("Wi-Fi", 9, false, &[([10, 0, 0, 6], 24)]),
            adapter("Bluetooth", 11, true, &[]),
            adapter("Loopback", 1, true, &[([127, 0, 0, 1], 8)]),
        ]
    }

    #[test]
    fn the_list_holds_the_adapters_that_are_up_with_an_address() {
        assert_eq!(
            listed(&pc()),
            [
                ("Ethernet 2", Ipv4Addr::new(10, 0, 0, 5)),
                ("Loopback", Ipv4Addr::LOCALHOST),
            ]
        );
    }

    #[test]
    fn a_message_leaves_by_the_adapter_named_from_its_address_on_the_destinations_subnet() {
        let to = |a: [u8; 4]| route(&pc(), "Ethernet 2", IpAddr::from(a));
        let from = |a: [u8; 4]| {
            Ok(Route {
                index: 7,
                source: Some(a.into()),
            })
        };
        assert_eq!(to([192, 168, 1, 40]), from([192, 168, 1, 5]));
        assert_eq!(to([10, 0, 0, 40]), from([10, 0, 0, 5]));
        // Broadcast, multicast and another network leave from the first.
        assert_eq!(to([255, 255, 255, 255]), from([10, 0, 0, 5]));
        assert_eq!(to([239, 1, 2, 3]), from([10, 0, 0, 5]));
    }

    #[test]
    fn an_adapter_that_cannot_be_used_is_said_and_none_stands_in() {
        let to = IpAddr::from([10, 0, 0, 40]);
        let said = |name| route(&pc(), name, to).unwrap_err().to_string();
        assert_eq!(
            said("en0"),
            "this computer has no network interface named en0"
        );
        // Names are the whole of what Windows shows.
        assert!(matches!(
            route(&pc(), "Ethernet", to),
            Err(Missing::Unknown(_))
        ));
        assert_eq!(
            said("Wi-Fi"),
            "the network interface Wi-Fi is not connected"
        );
        assert!(matches!(
            route(&pc(), "Bluetooth", to),
            Err(Missing::Down(_))
        ));
        let v6 = IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1]);
        assert!(matches!(
            route(&pc(), "Ethernet 2", v6),
            Err(Missing::NoIpv6(_))
        ));
    }

    #[test]
    fn of_two_adapters_with_one_name_the_one_that_is_up_is_listed_and_used() {
        let both = [
            adapter("Ethernet", 3, false, &[([10, 0, 0, 3], 24)]),
            adapter("Ethernet", 4, true, &[([10, 0, 0, 4], 24)]),
        ];
        assert_eq!(listed(&both), [("Ethernet", Ipv4Addr::new(10, 0, 0, 4))]);
        let route = route(&both, "Ethernet", IpAddr::from([10, 0, 0, 40])).unwrap();
        assert_eq!(route.index, 4);
    }

    #[test]
    fn a_whole_or_an_empty_prefix_is_a_subnet_too() {
        let own = |prefix| Ipv4 {
            address: Ipv4Addr::new(10, 0, 0, 5),
            prefix,
        };
        assert!(same_subnet(&own(0), Ipv4Addr::new(200, 1, 1, 1)));
        assert!(same_subnet(&own(32), Ipv4Addr::new(10, 0, 0, 5)));
        assert!(!same_subnet(&own(32), Ipv4Addr::new(10, 0, 0, 6)));
    }
}
