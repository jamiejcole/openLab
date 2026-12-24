// SPDX-License-Identifier: GPL-3.0-or-later

//! A stop of the whole show (a Panic, Hard Stop, Stop All or Reset All) that waits its turn is heard
//! and seen as it arrives: the voices and pictures it would reach then are hushed. Only their sound
//! and picture change. No cue, playhead or reply does, so the messages before the stop find the show
//! as they would have without it, and so does the stop, which is allowed or refused, and carried out,
//! once, in its turn.
//!
//! So only a stop nobody can refuse is hushed: one from the app on the show computer. Nothing could
//! bring back what another had silenced, and whether it will be allowed cannot be told before its
//! turn. Closing the show or the engine meanwhile stops everything itself.

use openlab_audio::Fade;
use openlab_core::protocol::{ClientMessage, LogLevel, TransportAction};
use openlab_core::{Action, CueKind, PANIC_CURVE, SampleTime};

use super::voices::{Hush, to_curve};
use super::{Control, DocCx, DocId, Flow, Inbox};

/// The docs whose stops in a message were hushed, once for each.
pub(super) type Hushed = Vec<DocId>;

/// A doc's stops that were hushed and have not had their turn.
#[derive(Default)]
pub(super) struct Hushes {
    waiting: usize,
    /// Of the message under way, those not carried out yet.
    due: usize,
    /// What the last hush for them was. Another is sent only if it asks for more, or something has
    /// started since: a flood of stops costs one.
    sent: Option<Heard>,
    started: bool,
}

/// How much a hush took, the least first.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Heard {
    /// Effects ring on.
    Ring,
    /// Until that sample; another Panic by then cuts.
    Fade(SampleTime),
    Cut,
}

/// Whether `action` stops the whole show, and is hushed before its turn. A Pause All is not: it would
/// lose sound on the resume.
pub(super) fn stops_all(action: &TransportAction) -> bool {
    matches!(
        action,
        TransportAction::Panic
            | TransportAction::StopAll
            | TransportAction::HardStopAll
            | TransportAction::ResetAll
    )
}

impl Control {
    /// Hushes what the stop of a whole show in `msg` would stop now, for [`Self::handle_hushed`].
    pub(super) fn hush(&mut self, msg: &Inbox) -> Hushed {
        // Over OSC it is an [`Inbox::Osc`].
        let Inbox::Conn { doc, message, .. } = msg else {
            return Hushed::new();
        };
        let (docs, action) = match (message, *doc) {
            (ClientMessage::Transport { action, .. }, Some(doc)) if stops_all(action) => {
                (vec![doc], action)
            }
            // Every show's, from any connection of the app.
            (ClientMessage::Panic { .. }, _)
            | (
                ClientMessage::Transport {
                    action: TransportAction::Panic,
                    ..
                },
                None,
            ) => (self.doc_ids(), &TransportAction::Panic),
            _ => return Hushed::new(),
        };
        let hushed = docs.into_iter().filter(|doc| {
            let cx = self.cx_of(*doc);
            cx.map(|mut cx| cx.hush(action)).is_some()
        });
        hushed.collect()
    }

    /// Handles a message in its turn, in which the stops hushed for it are carried out.
    pub(super) fn handle_hushed(&mut self, msg: Inbox, hushed: Hushed) -> Flow {
        for doc in &hushed {
            if let Some(cx) = self.cx_of(*doc) {
                cx.doc.hushes.due += 1;
            }
        }
        let flow = self.handle(msg);
        for doc in hushed {
            if let Some(mut cx) = self.cx_of(doc) {
                cx.hush_over();
            }
        }
        flow
    }
}

impl DocCx<'_> {
    fn hush(&mut self, action: &TransportAction) {
        let now = self.now();
        let engine = self.doc.model.engine();
        let frames = engine.panic_frames(self.doc.model.ws());
        let hushes = &mut self.doc.hushes;
        hushes.waiting += 1;
        let under_way = match hushes.sent {
            Some(Heard::Fade(end)) => Some(end),
            Some(_) => None,
            None => engine.panic_end(),
        };
        let fades = *action == TransportAction::Panic
            && frames > 0
            && under_way.is_none_or(|end| end <= now)
            && !self.eng.outputs.is_frozen();
        let (how, heard) = match action {
            TransportAction::StopAll if !matches!(hushes.sent, Some(Heard::Fade(_))) => {
                (Hush::Ring, Heard::Ring)
            }
            _ if fades => {
                let fade = Fade::new(frames, to_curve(PANIC_CURVE));
                (Hush::Fade(fade), Heard::Fade(now.saturating_add(frames)))
            }
            _ => (Hush::Cut, Heard::Cut),
        };
        if !hushes.started && hushes.sent.is_some_and(|sent| sent >= heard) {
            return;
        }
        (hushes.sent, hushes.started) = (Some(heard), false);
        let seen = if fades { frames } else { 0 };
        let shown = self.eng.hush_pictures(self.doc.id, now, seen);
        let mut auditioned = Vec::new();
        self.each_audition_place(now, |cx, _| {
            auditioned.extend(cx.eng.hush_pictures(cx.doc.id, now, seen));
        });
        let floor = self.stop_floor();
        let doc = &mut *self.doc;
        let (ws, index) = (doc.model.ws(), doc.media.index());
        let timecode = |cue| {
            let cue = index.locate(ws, cue).or_else(|| ws.find_cue(cue));
            matches!(cue.map(|c| &c.kind), Some(CueKind::Timecode { .. }))
        };
        let commands = doc.voices.hush(how, &shown, (now, floor), timecode);
        let auditions = (doc.auditions).hush(how, &auditioned, (now, floor), timecode);
        self.eng.send_commands(commands);
        self.eng.send_routed(auditions, true);
        match how {
            Hush::Ring => {}
            Hush::Fade(fade) => self.silence_outputs(fade, now),
            Hush::Cut => self.silence_outputs(Fade::NONE, now),
        }
        self.eng.outputs.pump();
    }

    /// Notes whether `action` has something sound or show that did not.
    pub(super) fn note_start(&mut self, action: &Action) {
        self.doc.hushes.started |= matches!(
            action,
            Action::StartVoice { .. } | Action::PreviewStart { .. } | Action::ResumeVoice { .. }
        );
    }

    /// A stop of the whole show was carried out.
    pub(super) fn stopped_all(&mut self) {
        self.doc.hushes.due = self.doc.hushes.due.saturating_sub(1);
    }

    /// A hushed stop has had its turn: after the last of them, what starts is heard. One that was not
    /// carried out is a fault, as what it silenced plays on unheard.
    fn hush_over(&mut self) {
        let hushes = &mut self.doc.hushes;
        hushes.waiting = hushes.waiting.saturating_sub(1);
        let missed = std::mem::take(&mut hushes.due) > 0;
        if hushes.waiting == 0 {
            hushes.sent = None;
            self.doc.voices.hush_over();
            self.doc.auditions.hush_over();
        }
        if missed {
            let text = "a stop of the show was heard but not carried out";
            self.log(LogLevel::Error, text.to_owned());
        }
    }
}
