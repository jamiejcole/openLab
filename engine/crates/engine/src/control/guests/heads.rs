// SPDX-License-Identifier: GPL-3.0-or-later

//! A playhead another computer has just moved (NET-06) and a GO that was meant for the cue
//! standing by before: whoever presses GO as the playhead goes elsewhere under their hand saw the
//! cue before it. For a moment after such a move a GO of anybody else first puts the playhead
//! back, so the cue that was seen standing by is the one that starts.

use std::collections::BTreeMap;

use openlab_core::protocol::TransportAction;
use openlab_core::{CueId, CueListId, GuestId, Input, SampleTime};

use super::super::DocCx;

/// How long a move counts as not seen: it is told, drawn and read, and a hand on its way down
/// still comes down. In milliseconds.
const UNSEEN_MS: u64 = 300;
/// Moves of one list kept; a guest makes a few in that time.
const MOST: usize = 32;

struct Move {
    by: GuestId,
    from: Option<CueId>,
    to: Option<CueId>,
    at: SampleTime,
}

#[derive(Default)]
pub(in crate::control) struct Heads {
    /// Each list's moves by guests that follow each other, the last where its playhead stands.
    moves: BTreeMap<CueListId, Vec<Move>>,
    /// A guest's move of a playhead is being carried out: the apps are told whose it is.
    pub guest_moves: bool,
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
    /// Before a GO on a list whose playhead another computer moved a moment ago: the playhead goes
    /// back to where it was.
    pub(in crate::control) fn before_unseen_moves(
        &mut self,
        action: &TransportAction,
        now: SampleTime,
    ) {
        let (TransportAction::Go { list, .. } | TransportAction::StartList { list }) = action
        else {
            return;
        };
        let Some(moves) = self.doc.heads.moves.remove(list) else {
            return;
        };
        let who = self.doc.guest_acts;
        let stands = self.doc.model.engine().playhead(*list);
        // The playhead went on since (a GO, an edit, a move from here), or this GO is of whoever
        // moved it.
        if moves
            .last()
            .is_none_or(|m| m.to != stands || Some(m.by) == who)
        {
            return;
        }
        let rate = u64::from(self.eng.rate.get());
        let unseen = |m: &&Move| now.saturating_sub(m.at).saturating_mul(1000) < UNSEEN_MS * rate;
        if let Some(first) = moves.iter().find(unseen) {
            let (list, cue) = (*list, first.from);
            self.feed(Input::SetPlayhead { list, cue }, now);
        }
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

    pub(in crate::control) fn guest_move_ends(
        &mut self,
        moving: Option<(GuestId, CueListId, Option<CueId>)>,
        at: SampleTime,
    ) {
        self.doc.heads.guest_moves = false;
        let Some((by, list, from)) = moving else {
            return;
        };
        let to = self.doc.model.engine().playhead(list);
        if to == from {
            return;
        }
        let rate = u64::from(self.eng.rate.get());
        let moves = self.doc.heads.moves.entry(list).or_default();
        // Those before it are of no use once something else moved the playhead in between.
        if moves.last().is_some_and(|m| m.to != from) {
            moves.clear();
        }
        moves.retain(|m| at.saturating_sub(m.at).saturating_mul(1000) < UNSEEN_MS * rate);
        if moves.len() >= MOST {
            moves.remove(0);
        }
        moves.push(Move { by, from, to, at });
    }
}
