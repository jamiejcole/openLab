// SPDX-License-Identifier: GPL-3.0-or-later

//! The order in which one client, an app here or a guest at another computer, is sent a doc's
//! messages (docs/protocol.md, "Ordering and gaps"). Broadcasts and answers come to it on two
//! channels: what it was sent already is skipped, and a `result` that names a revision waits for
//! that `model_changed`.

use std::collections::VecDeque;

use openlab_core::protocol::{Outcome, ServerMessage};
use tokio::time::Instant;

use super::hub::Kind;

/// A `result` waiting for the `model_changed` it reports.
struct Held {
    revision: u64,
    deadline: Instant,
    message: ServerMessage,
}

#[derive(Default)]
pub(super) struct Order {
    /// Last `model_changed` revision / `runtime` seq the client has been sent or was told by a
    /// snapshot; older broadcasts are skipped.
    last_rev: u64,
    last_seq: u64,
    /// Results held back for their `model_changed`, in arrival order.
    held: VecDeque<Held>,
}

impl Order {
    /// Whether a broadcast of this kind is news to the client; it then counts as sent.
    pub(super) fn admit(&mut self, kind: Kind) -> bool {
        match kind {
            Kind::Revision(revision) if revision <= self.last_rev => return false,
            Kind::Revision(revision) => self.last_rev = revision,
            Kind::Seq(seq) if seq <= self.last_seq => return false,
            Kind::Seq(seq) => self.last_seq = seq,
            // The requester already has it as its reply (a snapshot from the same numbering, or
            // a later one); everyone else takes it and restarts its filters from it, like any
            // snapshot.
            Kind::Snapshot { revision, seq } => {
                if revision <= self.last_rev && seq <= self.last_seq {
                    return false;
                }
                (self.last_rev, self.last_seq) = (revision, seq);
            }
            Kind::Closed | Kind::State | Kind::Lossy => {}
        }
        true
    }

    /// The client is sent a snapshot at `revision` and `seq` as an answer: it starts from there.
    /// `true`: that is behind what it was sent before.
    pub(super) fn restart(&mut self, revision: u64, seq: u64) -> bool {
        let behind = revision < self.last_rev || seq < self.last_seq;
        (self.last_rev, self.last_seq) = (revision, seq);
        behind
    }

    /// Gives a `result` back to be sent now, or holds it until its `model_changed` was sent, at
    /// most until `deadline`.
    pub(super) fn hold(
        &mut self,
        message: ServerMessage,
        deadline: Instant,
    ) -> Option<ServerMessage> {
        if let ServerMessage::Result {
            outcome: Outcome::Ok(ok),
            ..
        } = &message
            && let Some(revision) = ok.revision
            && revision > self.last_rev
        {
            self.held.push_back(Held {
                revision,
                deadline,
                message,
            });
            return None;
        }
        Some(message)
    }

    /// The next held result whose `model_changed` was sent, or covered by a snapshot. With
    /// `late`, also one whose deadline has passed by then: its `model_changed` was lost.
    pub(super) fn release(&mut self, late: Option<Instant>) -> Option<ServerMessage> {
        let due = |h: &Held| h.revision <= self.last_rev || late.is_some_and(|t| h.deadline <= t);
        let at = self.held.iter().position(due)?;
        self.held.remove(at).map(|h| h.message)
    }

    /// The next held result, due or not: no later `model_changed` will come.
    pub(super) fn release_any(&mut self) -> Option<ServerMessage> {
        self.held.pop_front().map(|h| h.message)
    }

    /// When the first held result has waited long enough.
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.held.iter().map(|h| h.deadline).min()
    }
}
