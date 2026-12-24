// SPDX-License-Identifier: GPL-3.0-or-later

//! A playhead another computer has just moved (NET-06) and a GO sent by somebody who cannot have
//! been told yet: it is made from the cue that stood by for them. Whoever has been told says
//! themselves which cue they saw (`go_from`), and nothing here is asked.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use openlab_core::protocol::TransportAction;
use openlab_core::{CueId, CueListId, GuestId};

use super::super::DocCx;

/// How long the news of a move can be on its way to an app, or to a screen beside a console.
const ON_ITS_WAY: Duration = Duration::from_millis(100);
/// Moves of one list kept; a guest makes a few in that time.
const MOST: usize = 32;

struct Move {
    by: GuestId,
    from: Option<CueId>,
    at: Instant,
}

#[derive(Default)]
pub(in crate::control) struct Heads {
    /// Each list's last moves, all by guests: anything else that moves the playhead, or a GO on
    /// it, ends them.
    moves: BTreeMap<CueListId, Vec<Move>>,
    /// A guest's move of a playhead is being carried out: the apps are told whose it is.
    pub guest_moves: bool,
    /// How long ago the guest whose action is carried out sent it, if that is known.
    pub sent_ago: Option<Duration>,
}

impl Heads {
    /// The playhead of `list` changed, and no guest moved it.
    pub(in crate::control) fn forget(&mut self, list: CueListId) {
        self.moves.remove(&list);
    }
}

/// The list whose playhead `action` moves and does nothing else to.
fn moved_list(action: &TransportAction) -> Option<CueListId> {
    match action {
        TransportAction::SetPlayhead { list, .. }
        | TransportAction::SetPlayheadByNumber { list, .. }
        | TransportAction::PlayheadNext { list }
        | TransportAction::PlayheadPrevious { list }
        | TransportAction::PlayheadNextSequence { list }
        | TransportAction::PlayheadPreviousSequence { list } => Some(*list),
        _ => None,
    }
}

impl DocCx<'_> {
    fn guests_clock(&self) -> Option<Instant> {
        let guests = self.eng.config.guests.as_ref()?;
        Some(guests.clock.now())
    }

    /// The cue that stood by (`Some(None)`: none) for whoever sent `action`, a GO on a list whose
    /// playhead a guest has moved since. The moves are remembered no longer than for one GO, and
    /// not past a playhead action from here, one that leaves the playhead where it is included.
    pub(in crate::control) fn stood_by_before(
        &mut self,
        action: &TransportAction,
    ) -> Option<Option<CueId>> {
        let who = self.doc.guest_acts;
        let list = match action {
            TransportAction::Go { list, .. } | TransportAction::StartList { list } => *list,
            TransportAction::GoFrom { list, .. } => {
                self.doc.heads.forget(*list);
                return None;
            }
            action => {
                if let Some(list) = moved_list(action)
                    && who.is_none()
                {
                    self.doc.heads.forget(list);
                }
                return None;
            }
        };
        let moves = self.doc.heads.moves.remove(&list)?;
        let now = self.guests_clock()?;
        let ago = who.and(self.doc.heads.sent_ago).unwrap_or_default();
        let sent = now.checked_sub(ago).unwrap_or(now);
        // Whoever moved it knows where they put it, but not of a later move of another's.
        let own = (moves.iter()).rposition(|m| Some(m.by) == who);
        let first = (moves.iter().skip(own.map_or(0, |own| own + 1)))
            .find(|m| sent.saturating_duration_since(m.at) < ON_ITS_WAY)?;
        // One deleted since cannot be meant.
        let there = |cue: CueId| self.doc.media.index().contains(cue);
        first.from.is_none_or(there).then_some(first.from)
    }

    /// Where the playhead stands that a guest's `action` is about to move.
    pub(in crate::control) fn guest_move_begins(
        &mut self,
        action: &TransportAction,
    ) -> Option<(GuestId, CueListId, Option<CueId>)> {
        let (by, list) = (self.doc.guest_acts?, moved_list(action)?);
        self.doc.heads.guest_moves = true;
        Some((by, list, self.doc.model.engine().playhead(list)))
    }

    /// Also one that left it where it was is remembered: that guest knows what stands by.
    pub(in crate::control) fn guest_move_ends(
        &mut self,
        moving: Option<(GuestId, CueListId, Option<CueId>)>,
    ) {
        self.doc.heads.guest_moves = false;
        let (Some((by, list, from)), Some(at)) = (moving, self.guests_clock()) else {
            return;
        };
        // What is past is of no use any more, a list's that is gone included.
        let on_its_way = |m: &Move| at.saturating_duration_since(m.at) < ON_ITS_WAY;
        self.doc.heads.moves.retain(|_, moves| {
            moves.retain(on_its_way);
            !moves.is_empty()
        });
        let moves = self.doc.heads.moves.entry(list).or_default();
        if moves.len() >= MOST {
            moves.remove(0);
        }
        moves.push(Move { by, from, at });
    }
}
