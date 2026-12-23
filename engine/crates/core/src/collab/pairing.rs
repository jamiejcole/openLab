// SPDX-License-Identifier: GPL-3.0-or-later

//! What two computers know each other by: the address typed to reach one, the one-time code of a
//! first join, and the key each remembers the other by afterwards.

use std::fmt;
use std::net::Ipv6Addr;

use serde::{Deserialize, Serialize};

use super::is_invisible;
use crate::validate::{host_problem, interface_problem};

/// The TCP port a computer sharing a show listens on for guests; an address without a port means
/// this one.
pub const COLLAB_PORT: u16 = 53100;
/// Characters in a join code.
pub const COLLAB_CODE_LEN: usize = 10;
/// Longest name of a computer, bytes.
pub const MAX_COMPUTER_NAME_BYTES: usize = 128;

/// The letters and digits of a code: none that reads as another (no I, L, O, U).
const CODE_CHARS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// A one-time join code, as the show computer shows it: [`COLLAB_CODE_LEN`] letters and digits.
/// It is a secret: its `Debug` does not say it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CollabCode(String);

impl CollabCode {
    /// The code of random bytes from the caller (core has no randomness): five bits of each.
    pub fn from_random(bytes: [u8; COLLAB_CODE_LEN]) -> Self {
        Self(
            bytes
                .iter()
                .filter_map(|b| CODE_CHARS.get(usize::from(b % 32)))
                .map(|&c| char::from(c))
                .collect(),
        )
    }

    /// The code someone typed: in either case, spaces and hyphens left out, and `O`, `I` and `L`
    /// read as the digits they look like. `None`: not a code.
    pub fn parse(typed: &str) -> Option<Self> {
        let mut code = String::with_capacity(COLLAB_CODE_LEN);
        for c in typed.chars().filter(|c| !matches!(c, ' ' | '-')) {
            let c = match c.to_ascii_uppercase() {
                'O' => '0',
                'I' | 'L' => '1',
                c => c,
            };
            if code.len() == COLLAB_CODE_LEN
                || !u8::try_from(c).is_ok_and(|c| CODE_CHARS.contains(&c))
            {
                return None;
            }
            code.push(c);
        }
        (code.len() == COLLAB_CODE_LEN).then_some(Self(code))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for CollabCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CollabCode(..)")
    }
}

impl TryFrom<String> for CollabCode {
    type Error = &'static str;
    fn try_from(typed: String) -> Result<Self, Self::Error> {
        Self::parse(&typed).ok_or("not a join code")
    }
}

impl From<CollabCode> for String {
    fn from(code: CollabCode) -> Self {
        code.0
    }
}

/// The computer at the other end: the SHA-256 of its public key, 64 lower-case hex digits.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CollabKey(String);

impl CollabKey {
    pub fn from_hash(hash: [u8; 32]) -> Self {
        Self(hash.iter().map(|b| format!("{b:02x}")).collect())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for CollabKey {
    type Error = &'static str;
    fn try_from(text: String) -> Result<Self, Self::Error> {
        let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        if text.len() == 64 && text.bytes().all(hex) {
            Ok(Self(text))
        } else {
            Err("not a computer's key")
        }
    }
}

impl From<CollabKey> for String {
    fn from(key: CollabKey) -> Self {
        key.0
    }
}

/// Where a computer sharing a show is reached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollabAddress {
    /// A name, an IPv4 address, or an IPv6 address without brackets.
    pub host: String,
    pub port: u16,
}

impl CollabAddress {
    /// The address someone typed: `host`, `host:port`, `[ipv6]:port` or a bare IPv6 address.
    /// `None`: not one. Nothing is looked up.
    pub fn parse(typed: &str) -> Option<Self> {
        let typed = typed.trim();
        let (host, port) = if let Some(rest) = typed.strip_prefix('[') {
            let (host, after) = rest.split_once(']')?;
            is_ipv6(host).then_some(())?;
            let port = match after.strip_prefix(':') {
                Some(port) => Some(port),
                None if after.is_empty() => None,
                None => return None,
            };
            (host, port)
        } else if is_ipv6(typed) {
            (typed, None)
        } else {
            let (host, port) = match typed.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (typed, None),
            };
            let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_');
            (!host.is_empty() && host.bytes().all(plain)).then_some(())?;
            (host, port)
        };
        let port = match port {
            // `parse` alone also takes a sign.
            Some(p) if p.bytes().all(|b| b.is_ascii_digit()) => {
                p.parse().ok().filter(|&p| p > 0)?
            }
            Some(_) => return None,
            None => COLLAB_PORT,
        };
        host_problem(host).is_none().then(|| Self {
            host: host.to_owned(),
            port,
        })
    }
}

/// An IPv6 address, with the interface it is on when it has one (`fe80::1%en0`).
fn is_ipv6(text: &str) -> bool {
    let (address, zone) = match text.split_once('%') {
        Some((address, zone)) => (address, Some(zone)),
        None => (text, None),
    };
    address.parse::<Ipv6Addr>().is_ok() && zone.is_none_or(|z| interface_problem(z).is_none())
}

/// Why a computer cannot be listed as `name`, if it cannot: names come from the other computer.
pub fn computer_name_problem(name: &str) -> Option<&'static str> {
    if name.trim().is_empty() {
        Some("a computer's name is not empty")
    } else if name.len() > MAX_COMPUTER_NAME_BYTES {
        Some("a computer's name is at most 128 bytes")
    } else if name.chars().any(|c| c.is_control() || is_invisible(c)) {
        Some("a computer's name has no control or invisible characters")
    } else {
        None
    }
}
