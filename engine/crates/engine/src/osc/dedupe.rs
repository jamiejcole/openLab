// SPDX-License-Identifier: GPL-3.0-or-later

//! Drops a message identical to the previous one from the same peer received a moment before
//! (QLab 5 does: measured, same address and arguments within about 100 ms, `/go` included, no
//! action and no reply). Bounded: one fingerprint per peer, and no more peers than
//! [`MAX_PEERS`] are tracked at once.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Duration;

use super::Peer;

/// A repeat closer than this to the message it repeats is dropped.
pub const DUPLICATE_WINDOW: Duration = Duration::from_millis(100);
/// Peers whose last message is remembered. A peer past it is not deduplicated until an entry
/// leaves the window (that is at most 100 ms away), so the table never grows and never evicts
/// one that is working.
pub const MAX_PEERS: usize = 1024;

/// The last message handled for a peer.
#[derive(Clone, Copy, Debug)]
struct Last {
    fingerprint: u64,
    at: Duration,
    /// Its place in the order of arrival.
    place: u64,
    /// The place of the last message of the peer that was handled before others that wait.
    passed: u64,
}

#[derive(Debug)]
pub struct Dedupe {
    last: HashMap<Peer, Last>,
    window: Duration,
    /// Of the messages handled from now on: see [`Self::set_place`].
    place: u64,
    passes: bool,
}

impl Default for Dedupe {
    fn default() -> Self {
        Self {
            last: HashMap::new(),
            window: DUPLICATE_WINDOW,
            place: 0,
            passes: false,
        }
    }
}

impl Dedupe {
    /// Changes the window; zero turns the dropping off.
    pub fn set_window(&mut self, window: Duration) {
        self.window = window;
    }

    /// The messages handled from now on arrived at `place` in the order of arrival. `passes`: they are
    /// handled before others that wait. One and what is handled after it do not follow each other as
    /// they were sent, so neither it nor a message across it is taken for a repeat.
    pub fn set_place(&mut self, place: u64, passes: bool) {
        (self.place, self.passes) = (place, passes);
    }

    /// Whether the message with `bytes` (its encoded form) repeats the one handled for `peer`
    /// within [`DUPLICATE_WINDOW`]. A message that is not a repeat becomes the one remembered; a
    /// dropped repeat does not refresh the time, so a message sent every 50 ms is handled every
    /// other time, as QLab does.
    pub fn is_duplicate(&mut self, peer: Peer, now: Duration, bytes: &[u8]) -> bool {
        let mut hasher = DefaultHasher::new();
        bytes.hash(&mut hasher);
        let fingerprint = hasher.finish();
        let before = self.last.get(&peer).copied();
        let passed = match before {
            _ if self.passes => self.place,
            Some(last) => last.passed,
            None => 0,
        };
        if let Some(last) = before
            && last.fingerprint == fingerprint
            && now.saturating_sub(last.at) < self.window
            && !(last.place < passed && passed <= self.place)
        {
            return true;
        }
        if !self.last.contains_key(&peer) && self.last.len() >= MAX_PEERS {
            self.expire(now);
            if self.last.len() >= MAX_PEERS {
                return false;
            }
        }
        let last = Last {
            fingerprint,
            at: now,
            place: self.place,
            passed,
        };
        self.last.insert(peer, last);
        false
    }

    /// Forgets a peer (a TCP connection closed).
    pub fn forget(&mut self, peer: Peer) {
        self.last.remove(&peer);
    }

    /// Forgets entries that are out of the window.
    pub fn expire(&mut self, now: Duration) {
        let window = self.window;
        self.last
            .retain(|_, last| now.saturating_sub(last.at) < window);
    }

    pub fn len(&self) -> usize {
        self.last.len()
    }

    pub fn is_empty(&self) -> bool {
        self.last.is_empty()
    }
}
