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
    /// How many of the peer's messages had passed those that wait when it arrived.
    run: u64,
}

#[derive(Clone, Copy, Debug)]
struct Sent {
    fingerprint: u64,
    at: Duration,
    /// It was handled as it arrived. `false`: it was only heard of, and waits or waited.
    handled: bool,
}

/// What is remembered of a peer.
#[derive(Clone, Copy, Debug, Default)]
struct Seen {
    handled: Option<Last>,
    /// The last message the peer sent, in the order of arrival.
    sent: Option<Sent>,
    /// How many of its messages passed those that wait.
    run: u64,
}

/// How the messages handled from now on stand to the order they arrived in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Turn {
    /// Handled as they arrive.
    #[default]
    Arriving,
    /// They waited: [`Dedupe::sent`] heard of each as it arrived, and returned this.
    Waited(u64),
    /// Handled as they arrive, before others that wait.
    Passing,
}

#[derive(Debug)]
pub struct Dedupe {
    peers: HashMap<Peer, Seen>,
    window: Duration,
    /// Of the messages handled from now on: see [`Self::set_turn`].
    turn: Turn,
}

impl Default for Dedupe {
    fn default() -> Self {
        Self {
            peers: HashMap::new(),
            window: DUPLICATE_WINDOW,
            turn: Turn::Arriving,
        }
    }
}

fn fingerprint(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

impl Dedupe {
    /// Changes the window; zero turns the dropping off.
    pub fn set_window(&mut self, window: Duration) {
        self.window = window;
    }

    /// The messages handled from now on are handled in this `turn`.
    pub fn set_turn(&mut self, turn: Turn) {
        self.turn = turn;
    }

    /// `peer` sent the message with `bytes` at `now`, and it waits to be handled. Returns what
    /// [`Turn::Waited`] takes when it is.
    pub fn sent(&mut self, peer: Peer, now: Duration, bytes: &[u8]) -> u64 {
        let fingerprint = fingerprint(bytes);
        let window = self.window;
        let Some(seen) = self.entry(peer, now) else {
            return 0;
        };
        let before = seen.sent.map(|sent| (sent.fingerprint, sent.at));
        if !repeats(before, fingerprint, now, window) {
            seen.sent = Some(Sent {
                fingerprint,
                at: now,
                handled: false,
            });
        }
        seen.run
    }

    /// Whether the message with `bytes` (its encoded form) repeats the one `peer` sent directly
    /// before it, within [`DUPLICATE_WINDOW`]. A message that is not a repeat becomes the one
    /// remembered; a dropped repeat does not refresh the time, so a message sent every 50 ms is
    /// handled every other time, as QLab does.
    ///
    /// One that waited is compared with the last handled of those that waited with it: a passing
    /// message that arrived between the two parts them. A passing one repeats only what was handled:
    /// what was heard of alone may be this very message, and a stop is never dropped for itself.
    pub fn is_duplicate(&mut self, peer: Peer, now: Duration, bytes: &[u8]) -> bool {
        let fingerprint = fingerprint(bytes);
        let (window, turn) = (self.window, self.turn);
        let Some(seen) = self.entry(peer, now) else {
            return false;
        };
        let (before, run) = match turn {
            Turn::Waited(run) => {
                let last = seen.handled.filter(|last| last.run == run);
                (last.map(|last| (last.fingerprint, last.at)), run)
            }
            Turn::Arriving | Turn::Passing => {
                let sent = seen.sent.filter(|s| s.handled || turn == Turn::Arriving);
                (sent.map(|sent| (sent.fingerprint, sent.at)), seen.run)
            }
        };
        let repeat = repeats(before, fingerprint, now, window);
        if turn == Turn::Passing {
            seen.run += 1;
        }
        if repeat {
            return true;
        }
        if !matches!(turn, Turn::Waited(_)) {
            seen.sent = Some(Sent {
                fingerprint,
                at: now,
                handled: true,
            });
        } else if let Some(sent) = &mut seen.sent {
            sent.handled |= (sent.fingerprint, sent.at) == (fingerprint, now);
        }
        if turn != Turn::Passing {
            seen.handled = Some(Last {
                fingerprint,
                at: now,
                run,
            });
        }
        false
    }

    /// What is remembered of `peer`; `None` while the table is full of others.
    fn entry(&mut self, peer: Peer, now: Duration) -> Option<&mut Seen> {
        if !self.peers.contains_key(&peer) && self.peers.len() >= MAX_PEERS {
            self.expire(now);
            if self.peers.len() >= MAX_PEERS {
                return None;
            }
        }
        Some(self.peers.entry(peer).or_default())
    }

    /// Forgets a peer (a TCP connection closed).
    pub fn forget(&mut self, peer: Peer) {
        self.peers.remove(&peer);
    }

    /// Forgets entries that are out of the window.
    pub fn expire(&mut self, now: Duration) {
        let window = self.window;
        let lives = |at: Duration| now.saturating_sub(at) < window;
        self.peers.retain(|_, seen| {
            seen.handled.is_some_and(|last| lives(last.at))
                || seen.sent.is_some_and(|sent| lives(sent.at))
        });
    }

    pub fn len(&self) -> usize {
        self.peers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.peers.is_empty()
    }
}

fn repeats(
    before: Option<(u64, Duration)>,
    fingerprint: u64,
    now: Duration,
    window: Duration,
) -> bool {
    before.is_some_and(|(last, at)| last == fingerprint && now.saturating_sub(at) < window)
}
