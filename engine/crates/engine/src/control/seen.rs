// SPDX-License-Identifier: GPL-3.0-or-later

//! A GO on what its operator saw standing by (`go_seen`, NET-06): other people may have moved the
//! playhead or pressed GO since.

use std::collections::VecDeque;

use openlab_core::protocol::{ErrorBody, ErrorCode, RequestId, Seen, TransportAction};
use openlab_core::{CueId, CueListId, HeadSeen, SampleTime};
use tokio::sync::mpsc::WeakUnboundedSender;

use super::{DocCx, ReplyTx};
use openlab_core::protocol::ServerMessage;

/// Most requests of a workspace that are remembered: more than are on their way at once.
const MOST_LEFT: usize = 256;

/// Where a request left the playhead of its list.
#[derive(Debug)]
struct Left {
    /// The connection it came on, and its number there.
    from: WeakUnboundedSender<ServerMessage>,
    id: RequestId,
    list: CueListId,
    cue: Option<CueId>,
    rev: u64,
}

/// The latest last.
#[derive(Debug, Default)]
pub(super) struct HeadsLeft(VecDeque<Left>);

impl HeadsLeft {
    fn after(&self, id: RequestId, list: CueListId, to: &ReplyTx) -> Option<(Option<CueId>, u64)> {
        let mut left = self.0.iter().rev().filter(|l| l.id == id && l.list == list);
        let own = left.find(|l| l.from.upgrade().is_some_and(|from| from.same_channel(to)));
        own.map(|l| (l.cue, l.rev))
    }
}

impl DocCx<'_> {
    /// A transport action of somebody's whose answer goes to `to`.
    pub(super) fn press(
        &mut self,
        action: TransportAction,
        to: &ReplyTx,
        now: SampleTime,
    ) -> Result<(), ErrorBody> {
        let action = match action {
            TransportAction::GoSeen {
                list,
                seen,
                audition,
            } => self.go_seen(list, seen, audition, to)?,
            action => action,
        };
        self.transport(action, now);
        Ok(())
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

    /// Request `id` of `to`'s, about the playhead of `list`, was carried out or refused.
    pub(super) fn note_head(&mut self, list: CueListId, id: RequestId, to: &ReplyTx) {
        let Some((cue, rev)) = self.doc.model.engine().head(list) else {
            return;
        };
        let left = &mut self.doc.heads_left.0;
        if left.len() >= MOST_LEFT {
            left.pop_front();
        }
        left.push_back(Left {
            from: to.downgrade(),
            id,
            list,
            cue,
            rev,
        });
    }
}
