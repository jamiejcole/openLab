// SPDX-License-Identifier: GPL-3.0-or-later

//! What waits for its turn while the loop is busy, and what never does.
//!
//! A stop, pause, panic or reset is carried out as it comes out of the inbox, whatever it comes
//! from. The rest of what the OSC listeners send waits in their line, and MIDI past a turn's share
//! in its own (`midi`), each with its place in the order of arrival. The cue engine notes what is
//! started and stopped meanwhile (`cue_engine/waiting.rs`), so that at its turn a start leaves alone
//! what was started or stopped after it arrived.

use openlab_core::is_stop;
use openlab_core::protocol::{ClientMessage, LogLevel, TransportAction};

use super::transport::transport_input;
use super::{Control, DocCx, Flow, Inbox};

/// The answer to a start that came to nothing.
pub(super) const OVERTAKEN: &str = "what it is about was stopped or started before its turn";

/// A message that waits, and its place in the order of arrival at its show if it is a start.
#[derive(Debug)]
pub(super) struct Held {
    place: Option<u64>,
    msg: Inbox,
}

impl DocCx<'_> {
    /// Whether `action` is a stop: never held in a line, never refused for want of room.
    pub(super) fn is_stop(&self, action: &TransportAction) -> bool {
        let ws = self.doc.model.ws();
        let cue = |id| self.doc.media.index().locate(ws, id);
        let list = |id| (ws.cue_lists.iter().find(|l| l.id == id)).map(|l| &*l.settings);
        is_stop(action, &cue, &list)
    }

    /// `action`, or what is left of a batch, unless it waited and is to do nothing now.
    pub(super) fn not_void(&mut self, action: TransportAction) -> Option<TransportAction> {
        let Some(place) = self.eng.waited else {
            return Some(action);
        };
        let model = &self.doc.model;
        let stands = |action: &TransportAction| {
            transport_input(action.clone()).is_none_or(|input| !model.is_void(&input, place))
        };
        let left = match action {
            TransportAction::Batch { mut actions } if !actions.is_empty() => {
                actions.retain(stands);
                (!actions.is_empty()).then_some(TransportAction::Batch { actions })
            }
            action => stands(&action).then_some(action),
        };
        if left.is_none() {
            let now_ms = self.eng.config.clock.now_ms();
            if let Some(n) = self.eng.void_starts.hit(now_ms, 1) {
                let text = format!("{n} start(s) that waited not carried out: {OVERTAKEN}");
                self.eng.log(LogLevel::Warn, text);
            }
        }
        left
    }
}

impl Control {
    /// Puts `msg` in the OSC listeners' line if it is one of theirs that waits; gives back any
    /// other, to be carried out now.
    pub(super) fn or_hold(&mut self, msg: Inbox) -> Option<Inbox> {
        let Inbox::Osc(osc) = &msg else {
            return Some(msg);
        };
        let place = match &**osc {
            Inbox::Trigger { .. }
            | Inbox::Conn {
                message: ClientMessage::Panic { .. },
                ..
            } => return Some(msg),
            Inbox::Conn {
                doc: Some(doc),
                message: ClientMessage::Transport { action, .. },
                ..
            } => match self.cx_of(*doc) {
                Some(cx) if cx.is_stop(action) => return Some(msg),
                cx => cx.map(|cx| cx.doc.model.waits()),
            },
            _ => None,
        };
        self.eng.osc_line.push_back(Held { place, msg });
        None
    }

    /// Whether something waits that the loop is not to sleep on.
    pub(super) fn lines_wait(&self) -> bool {
        !self.eng.osc_line.is_empty() || self.eng.midi.waits()
    }

    /// Handles the first message of the OSC line; `None`: none waits.
    pub(super) fn handle_osc(&mut self) -> Option<Flow> {
        let Held { place, msg } = self.eng.osc_line.pop_front()?;
        self.eng.waited = place;
        let flow = self.carry_out(msg);
        self.eng.waited = None;
        Some(flow)
    }

    /// The end of a wake: with nothing waiting, what was noted for it is forgotten.
    pub(super) fn end_waiting(&mut self) {
        if !self.lines_wait() && !self.eng.guests.wait() {
            for doc in &mut self.docs {
                doc.model.nothing_waits();
            }
        }
    }
}
