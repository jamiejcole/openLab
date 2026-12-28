// SPDX-License-Identifier: GPL-3.0-or-later

//! Network input off (Override Controls): what is heard all the same, and what the others are told.

use std::net::IpAddr;
use std::time::Duration;

use openlab_core::OscControlAction;

use super::dispatch::{self, Named, heard_with_input_off};
use super::{Address, DocShow, Osc, Outcome, OverrideSwitch, Parsed, Peer, Reply, Scope};

/// What the sender of a message that is held back is told.
pub const INPUT_OFF: &str = "network input is off here, so this was held back";
/// What follows such a message in the show log.
pub(super) const LOG_MARK: &str = " (held back: network input is off)";

/// A sender is told of in the log at most this often.
pub const WARN_EVERY: Duration = Duration::from_secs(60);
/// Senders told of by their address within [`WARN_EVERY`]; more share one line.
pub const WARNED_SENDERS: usize = 32;

/// Who was told of, and when.
#[derive(Debug)]
pub(crate) struct Warned<K> {
    senders: Vec<(K, Duration)>,
    others: Option<Duration>,
}

/// How a sender is told of now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tell {
    ByName,
    /// With all those past the most that are named.
    AsOneOfMore,
}

impl<K> Default for Warned<K> {
    fn default() -> Self {
        Self {
            senders: Vec::new(),
            others: None,
        }
    }
}

impl<K: PartialEq> Warned<K> {
    /// Whether `sender` is told of at `now`: not within [`WARN_EVERY`] of the last time.
    pub(crate) fn due(&mut self, sender: K, now: Duration) -> Option<Tell> {
        let fresh = |at: Duration| now.saturating_sub(at) < WARN_EVERY;
        self.senders.retain(|(_, at)| fresh(*at));
        if self.senders.iter().any(|(known, _)| *known == sender) {
            return None;
        }
        if self.senders.len() < WARNED_SENDERS {
            self.senders.push((sender, now));
            return Some(Tell::ByName);
        }
        if self.others.is_some_and(fresh) {
            return None;
        }
        self.others = Some(now);
        Some(Tell::AsOneOfMore)
    }
}

/// The line for a message held back from `ip` at `now`, if one is due.
fn line(warned: &mut Warned<IpAddr>, ip: IpAddr, now: Duration, from: &str) -> Option<String> {
    Some(match warned.due(ip, now)? {
        Tell::ByName => format!("OSC from {ip} was held back: network input from {from} is off"),
        Tell::AsOneOfMore => "OSC from more senders was held back: network input is off".to_owned(),
    })
}

impl Osc {
    /// Which input switch the messages handled from now on come under (their sender's).
    pub fn set_input(&mut self, input: Option<OverrideSwitch>) {
        self.input = input;
    }

    pub(super) fn is_input_off(&self) -> bool {
        self.input
            .is_some_and(|input| self.overrides_off & input.bit() != 0)
    }

    /// The docs that hear a message with its input off (none: it is held back); `None`: all of them, as
    /// with input on.
    pub(super) fn heard_by<'a>(
        &self,
        parsed: Option<&Parsed>,
        docs: &[DocShow<'a>],
    ) -> Option<Vec<DocShow<'a>>> {
        if !self.is_input_off() {
            return None;
        }
        let parsed = match parsed {
            Some(parsed) if heard_with_input_off(&parsed.address) => return None,
            Some(parsed) => parsed,
            None => return Some(Vec::new()),
        };
        let Address::Other(path) = &parsed.address else {
            return Some(Vec::new());
        };
        // A workspace's own address for a panic, where it is that.
        let only = match parsed
            .workspace
            .as_deref()
            .map(|id| dispatch::find_doc(docs, id))
        {
            None => None,
            Some(Named::Doc(doc)) => Some(doc.doc),
            Some(Named::None | Named::Ambiguous) => return Some(Vec::new()),
        };
        let panics = docs.iter().filter(|d| {
            only.is_none_or(|doc| doc == d.doc)
                && d.show.osc_control(path) == Some(OscControlAction::PanicAll)
        });
        Some(panics.copied().collect())
    }

    /// Answers a message that is held back, and tells the log of its sender.
    pub(super) fn hold_back(
        &mut self,
        peer: Peer,
        now: Duration,
        asked: &str,
        path: &str,
        docs: &[DocShow<'_>],
        out: &mut Outcome,
    ) {
        self.stats.held_back += 1;
        let from = match self.input {
            Some(OverrideSwitch::NetworkLocalInput) => "this computer",
            _ => "other devices",
        };
        out.warnings
            .extend(line(&mut self.held_back, peer.ip(), now, from));
        let ask = self.app_asked(peer, now, asked, path, docs);
        self.push_reply(&ask, &Reply::error_for(INPUT_OFF).scoped(Scope::App), out);
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    #[test]
    fn a_flood_of_senders_makes_a_bounded_number_of_lines() {
        let mut warned = Warned::default();
        let ip = |n: u32| IpAddr::V4(Ipv4Addr::from(0x0A00_0000 + n));
        let lines = |warned: &mut Warned<IpAddr>, at: u64| {
            (0..5000)
                .filter_map(|n| line(warned, ip(n), Duration::from_secs(at), "other devices"))
                .count()
        };
        assert_eq!(lines(&mut warned, 0), WARNED_SENDERS + 1);
        assert_eq!(lines(&mut warned, 59), 0);
        assert_eq!(lines(&mut warned, 60), WARNED_SENDERS + 1);
        assert!(warned.senders.len() <= WARNED_SENDERS);
    }
}
