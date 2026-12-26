// SPDX-License-Identifier: GPL-3.0-or-later

//! The Win32 calls: the adapter list, the option that sends a socket's messages by one, the
//! time the computer has been awake, and leaving power throttling.

use std::io;
use std::os::windows::io::{AsRawSocket, BorrowedSocket};
use std::time::Duration;

use windows::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses,
    IP_ADAPTER_ADDRESSES_LH, IP_ADAPTER_UNICAST_ADDRESS_LH,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::WinSock::{
    AF_INET, AF_UNSPEC, IP_UNICAST_IF, IPPROTO_IP, IPPROTO_IPV6, IPV6_UNICAST_IF,
    IpDadStateDeprecated, IpDadStatePreferred, SOCKADDR_IN, SOCKET, WSAGetLastError, setsockopt,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
    PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetProcessInformation,
};
use windows::Win32::System::WindowsProgramming::{
    QueryInterruptTimePrecise, QueryUnbiasedInterruptTimePrecise,
};

use crate::{Adapter, Ipv4};

const NO_ERROR: u32 = 0;
const ERROR_BUFFER_OVERFLOW: u32 = 111;
const ERROR_NO_DATA: u32 = 232;
/// Room for a computer's usual adapters; the call says when it needs more.
const FIRST_BYTES: u32 = 32 * 1024;
/// The list can grow between two calls; past this many tries the query fails.
const TRIES: usize = 4;
/// Bounds on what is walked, far past what a computer has.
const MOST_ADAPTERS: usize = 1024;
const MOST_ADDRESSES: usize = 256;

pub(crate) fn adapters() -> io::Result<Vec<Adapter>> {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut bytes = FIRST_BYTES;
    for _ in 0..TRIES {
        // Of u64, so the structures the call writes into it are aligned.
        let mut buffer = vec![0u64; (bytes as usize).div_ceil(8)];
        let head = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: `head` points at `buffer`, which holds at least `bytes` bytes and outlives
        // the call; `bytes` is what the call is told and where it answers with what it needs.
        let code = unsafe {
            GetAdaptersAddresses(u32::from(AF_UNSPEC.0), flags, None, Some(head), &mut bytes)
        };
        match code {
            // SAFETY: the call succeeded, so `head` starts its list, every pointer of which
            // is null or points into `buffer`, alive until `read` returns.
            NO_ERROR => return Ok(unsafe { read(head) }),
            ERROR_NO_DATA => return Ok(Vec::new()),
            ERROR_BUFFER_OVERFLOW => {}
            code => return Err(io::Error::from_raw_os_error(code.cast_signed())),
        }
    }
    Err(io::Error::other("the adapter list kept changing"))
}

/// The adapters of the list starting at `next`.
///
/// # Safety
/// `next` must be null or the head of a list `GetAdaptersAddresses` wrote, still alive.
unsafe fn read(mut next: *const IP_ADAPTER_ADDRESSES_LH) -> Vec<Adapter> {
    let mut out = Vec::new();
    // SAFETY: by this function's contract each `Next` is null or the next entry of the list.
    while let Some(entry) = unsafe { next.as_ref() } {
        if out.len() >= MOST_ADAPTERS {
            break;
        }
        next = entry.Next;
        let name = if entry.FriendlyName.is_null() {
            continue;
        } else {
            // SAFETY: a non-null `FriendlyName` is a NUL-terminated UTF-16 string in the list.
            String::from_utf16_lossy(unsafe { entry.FriendlyName.as_wide() })
        };
        // SAFETY: the union's structure view is the one the system fills.
        let index = unsafe { entry.Anonymous1.Anonymous.IfIndex };
        out.push(Adapter {
            name,
            up: entry.OperStatus == IfOperStatusUp,
            index,
            index_v6: entry.Ipv6IfIndex,
            // SAFETY: the entry's address list is part of the same live list.
            ipv4: unsafe { ipv4_of(entry.FirstUnicastAddress) },
        });
    }
    out
}

/// The usable IPv4 addresses of the list starting at `next`.
///
/// # Safety
/// `next` must be null or the head of an entry's unicast address list, still alive.
unsafe fn ipv4_of(mut next: *const IP_ADAPTER_UNICAST_ADDRESS_LH) -> Vec<Ipv4> {
    let mut out = Vec::new();
    let mut seen = 0;
    // SAFETY: by this function's contract each `Next` is null or the next address.
    while let Some(entry) = unsafe { next.as_ref() } {
        if seen >= MOST_ADDRESSES {
            break;
        }
        seen += 1;
        next = entry.Next;
        // One still being checked, or in use elsewhere, cannot be bound.
        if entry.DadState != IpDadStatePreferred && entry.DadState != IpDadStateDeprecated {
            continue;
        }
        let address = entry.Address.lpSockaddr;
        if (entry.Address.iSockaddrLength as usize) < size_of::<SOCKADDR_IN>() {
            continue;
        }
        // SAFETY: a non-null socket address of at least that length, which begins with its
        // family.
        let Some(family) = (unsafe { address.as_ref() }).map(|a| a.sa_family) else {
            continue;
        };
        if family != AF_INET {
            continue;
        }
        // SAFETY: an AF_INET address of this length is a `SOCKADDR_IN`; it is read unaligned
        // because a `SOCKADDR` promises less alignment.
        let v4 = unsafe { address.cast::<SOCKADDR_IN>().read_unaligned() };
        // SAFETY: every view of the union is the same four bytes, in network order.
        let octets = unsafe { v4.sin_addr.S_un.S_addr }.to_ne_bytes();
        out.push(Ipv4 {
            address: octets.into(),
            prefix: entry.OnLinkPrefixLength,
        });
    }
    out
}

/// Has `socket` send by the adapter numbered `index` (for its address family, `v4` or not).
pub fn send_by(socket: BorrowedSocket<'_>, v4: bool, index: u32) -> io::Result<()> {
    // IPv4 takes the number in network order, IPv6 as it is.
    let (level, option, value) = if v4 {
        (IPPROTO_IP.0, IP_UNICAST_IF, index.to_be_bytes())
    } else {
        (IPPROTO_IPV6.0, IPV6_UNICAST_IF, index.to_ne_bytes())
    };
    let socket = SOCKET(socket.as_raw_socket() as usize);
    // SAFETY: `socket` is open for as long as it is borrowed, and the option's four bytes
    // are only read during the call.
    let code = unsafe { setsockopt(socket, level, option, Some(&value)) };
    if code == 0 {
        Ok(())
    } else {
        // SAFETY: reads this thread's last socket error.
        let error = unsafe { WSAGetLastError() };
        Err(io::Error::from_raw_os_error(error.0))
    }
}

/// How long the computer has been awake since it started: `Instant` on Windows counts the time it
/// slept or hibernated too, this does not.
pub fn time_awake() -> Duration {
    // SAFETY: takes nothing and gives back a plain number.
    let ticks = unsafe { QueryUnbiasedInterruptTimePrecise() };
    // In units of 100 ns.
    Duration::from_micros(ticks / 10) + Duration::from_nanos(ticks % 10 * 100)
}

/// How long the computer has been on, asleep or not, in milliseconds.
pub fn steady_ms() -> u64 {
    // SAFETY: takes nothing and gives back a plain number, in units of 100 ns.
    unsafe { QueryInterruptTimePrecise() / 10_000 }
}

/// [`crate::leave_power_throttling`].
pub(crate) fn leave_power_throttling(on: bool) -> io::Result<()> {
    if !on {
        // Nothing named: the system decides about everything again.
        return set_throttling(0);
    }
    let speed = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
    // Windows 10 does not know the second: there the first alone is asked for.
    set_throttling(speed | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION)
        .or_else(|_| set_throttling(speed))
}

/// Turns off the kinds of throttling in `kinds` for this process; the others are the system's.
fn set_throttling(kinds: u32) -> io::Result<()> {
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: kinds,
        StateMask: 0,
    };
    // SAFETY: `state` is the structure this class takes, of the size named, and is only read
    // during the call; the pseudo handle of this process needs no closing.
    unsafe {
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&raw const state).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    }
    .map_err(io::Error::from)
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, UdpSocket};
    use std::os::windows::io::AsSocket;

    use windows::Win32::Networking::WinSock::getsockopt;
    use windows::core::PSTR;

    use super::*;

    #[test]
    fn the_time_awake_goes_on() {
        let first = time_awake();
        assert!(first > Duration::ZERO);
        let on = (0..100_000_000).map(|_| time_awake()).find(|t| *t != first);
        assert!(on.is_some_and(|t| t > first));
    }

    #[test]
    fn power_throttling_is_left_and_given_back() {
        leave_power_throttling(true).unwrap();
        leave_power_throttling(false).unwrap();
    }

    #[test]
    fn this_computers_loopback_is_listed_by_the_name_windows_shows() {
        let all = adapters().unwrap();
        let listed = crate::listed(&all);
        let (name, _) = listed
            .iter()
            .find(|(_, address)| *address == Ipv4Addr::LOCALHOST)
            .unwrap_or_else(|| panic!("no loopback adapter in {all:?}"));
        assert!(!name.is_empty());
        let route = crate::route(&all, name, IpAddr::V4(Ipv4Addr::LOCALHOST)).unwrap();
        assert_ne!(route.index, 0);
        assert_eq!(route.source, Some(Ipv4Addr::LOCALHOST));
    }

    #[test]
    fn a_socket_told_an_adapter_holds_its_number() {
        let all = adapters().unwrap();
        let (name, _) = crate::listed(&all)[0];
        let index = all.iter().find(|a| a.name == name).unwrap().index;
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        send_by(socket.as_socket(), true, index).unwrap();
        let mut value = [0u8; 4];
        let mut length = 4;
        // SAFETY: the socket is open and `value` holds the `length` bytes the call may write.
        let code = unsafe {
            getsockopt(
                SOCKET(socket.as_raw_socket() as usize),
                IPPROTO_IP.0,
                IP_UNICAST_IF,
                PSTR(value.as_mut_ptr()),
                &mut length,
            )
        };
        assert_eq!(code, 0);
        // Windows takes the number in network order and gives it back in the computer's own.
        assert_eq!(u32::from_ne_bytes(value), index);
    }

    #[test]
    fn an_adapter_the_computer_lacks_cannot_be_set() {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        assert!(send_by(socket.as_socket(), true, 0x00ff_fffe).is_err());
    }
}
