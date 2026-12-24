// SPDX-License-Identifier: GPL-3.0-or-later

//! A GO on what its operator saw standing by (`go_seen`, NET-06): other people may have moved the
//! playhead or pressed GO since.

use std::collections::VecDeque;

use openlab_core::protocol::{ErrorBody, ErrorCode, RequestId, Seen, TransportAction};
use openlab_core::{CueId, CueListId, HeadSeen, HeadUse, SampleTime};
use tokio::sync::mpsc::WeakUnboundedSender;

use super::{DocCx, ReplyTx};
use openlab_core::protocol::ServerMessage;

/// Most requests of a workspace that are remembered: more than are on their way at once.
const MOST_LEFT: usize = 256;

/// Where a request left playheads: each list's cue standing by, and the change that put it there.
#[derive(Debug)]
struct Left {
    /// The connection it came on, and its number there.
    from: WeakUnboundedSender<ServerMessage>,
    id: RequestId,
    heads: Vec<(CueListId, Option<CueId>, u64)>,
}

/// Of the latest requests, the latest last, those whose result their sender could count on: a GO
/// for a cue it named or saw, a move to a cue, a reset, and a GoTo it started. One that was refused
/// or did nothing is not here, nor one that went from wherever the playhead was: a GO that comes
/// after it starts nothing.
#[derive(Debug, Default)]
pub(super) struct HeadsLeft(VecDeque<Left>);

impl HeadsLeft {
    fn after(&self, id: RequestId, list: CueListId, to: &ReplyTx) -> Option<(Option<CueId>, u64)> {
        let mut left = self.0.iter().rev().filter(|l| l.id == id);
        let own = left.find(|l| l.from.upgrade().is_some_and(|from| from.same_channel(to)))?;
        let (_, cue, rev) = own.heads.iter().find(|(of, ..)| *of == list)?;
        Some((*cue, *rev))
    }
}

impl DocCx<'_> {
    /// Request `id` of somebody's, a transport action whose answer goes to `to`.
    pub(super) fn press(
        &mut self,
        action: TransportAction,
        id: RequestId,
        to: &ReplyTx,
        now: SampleTime,
    ) -> Result<(), ErrorBody> {
        let used = action.head_use();
        let before = self.doc.model.engine().head_rev();
        let action = match action {
            TransportAction::GoSeen {
                list,
                seen,
                audition,
            } => self.go_seen(list, seen, audition, to)?,
            action => action,
        };
        self.transport(action, now);
        self.note_heads(&used, before, id, to);
        Ok(())
    }

    /// Request `id` of `to`'s did `used`; `before`: the last change of a playhead before it.
    pub(super) fn note_heads(&mut self, used: &HeadUse, before: u64, id: RequestId, to: &ReplyTx) {
        let engine = self.doc.model.engine();
        let head = |list: &CueListId| engine.head(*list).map(|(cue, rev)| (*list, cue, rev));
        let heads: Vec<_> = match used {
            HeadUse::Nothing | HeadUse::Blind(_) => return,
            // A GO held off changes nothing.
            HeadUse::Go(list) => head(list)
                .filter(|(.., rev)| *rev > before)
                .into_iter()
                .collect(),
            HeadUse::Put(list, cue) => head(list)
                .filter(|(_, stands, _)| stands == cue)
                .into_iter()
                .collect(),
            HeadUse::First => (self.doc.model.ws().cue_lists.iter())
                .filter_map(|l| head(&l.id))
                .collect(),
            HeadUse::Starts(_) => engine.heads_put_since(before).collect(),
        };
        if heads.is_empty() {
            return;
        }
        let left = &mut self.doc.heads_left.0;
        if left.len() >= MOST_LEFT {
            left.pop_front();
        }
        let from = to.downgrade();
        left.push_back(Left { from, id, heads });
    }

    /// The GO it comes to.
    fn go_seen(
        &self,
        list: CueListId,
        seen: Seen,
        audition: bool,
        to: &ReplyTx,
    ) -> Result<TransportAction, ErrorBody> {
        let engine = self.doc.model.engine();
        let seen = match seen {
            Seen::At { cue, rev } => Some((cue, rev)),
            Seen::After(id) => self.doc.heads_left.after(id, list, to),
        };
        let found = seen.map_or(HeadSeen::Outdated, |(cue, rev)| {
            engine.head_seen(self.doc.model.ws(), list, cue, rev, audition)
        });
        let (code, why) = match found {
            HeadSeen::StandsBy => return Ok(TransportAction::Go { list, audition }),
            HeadSeen::Elsewhere(cue) => {
                return Ok(TransportAction::GoFrom {
                    list,
                    cue,
                    audition,
                });
            }
            HeadSeen::Started => (
                ErrorCode::AlreadyStarted,
                "somebody had just pressed GO for that cue",
            ),
            HeadSeen::Outdated => (
                ErrorCode::GoOutdated,
                "the list was changed as GO was pressed",
            ),
        };
        Err(ErrorBody::new(code, why))
    }
}
