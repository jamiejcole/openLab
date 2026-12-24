// SPDX-License-Identifier: GPL-3.0-or-later

//! A stop of the whole show (a Panic, Hard Stop, Stop All or Reset All) that waits its turn is heard
//! and seen as it arrives: the voices and pictures it would reach then are hushed. Only their sound
//! and picture change. No cue, playhead or reply does, so the messages before the stop find the show
//! as they would have without it, and so does the stop, which is carried out once, in its turn.

use openlab_audio::Fade;
use openlab_core::protocol::{LogLevel, TransportAction};
use openlab_core::{CueKind, PANIC_CURVE, SampleTime};

use super::voices::{Hush, to_curve};
use super::{Control, DocCx, DocId, Flow, Inbox};

/// The stops of a message that were hushed, each a whole show's.
pub(super) type Hushed = Vec<(DocId, TransportAction)>;

/// A doc's stops that were hushed and have not had their turn.
#[derive(Default)]
pub(super) struct Hushes {
    waiting: usize,
    /// Of the message under way, those not carried out yet.
    due: usize,
    /// When the fade of the last of them ends, if it is a Panic that fades: another then cuts.
    fades_to: Option<SampleTime>,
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
    /// Hushes what the stops of a whole show in `msg` would stop now, and returns them for
    /// [`Self::handle_hushed`].
    pub(super) fn hush(&mut self, msg: &Inbox) -> Hushed {
        let mut stops = self.stops_in(msg);
        stops.retain(|(doc, action)| {
            let cx = self.cx_of(*doc);
            cx.map(|mut cx| cx.hush(action)).is_some()
        });
        if !stops.is_empty() {
            self.eng.outputs.pump();
        }
        stops
    }

    /// Handles a message in its turn. The stops hushed for it are always carried out, also one that
    /// is not to be any more (its guest may not now, its MIDI control is another): nothing stays
    /// hushed that goes on playing.
    pub(super) fn handle_hushed(&mut self, msg: Inbox, hushed: Hushed) -> Flow {
        for (doc, _) in &hushed {
            if let Some(cx) = self.cx_of(*doc) {
                cx.doc.hushes.due += 1;
            }
        }
        let flow = self.handle(msg);
        for (doc, action) in hushed {
            let Some(mut cx) = self.cx_of(doc) else {
                continue;
            };
            if cx.doc.hushes.due > 0 {
                let now = cx.now();
                cx.transport(action, now);
            }
            cx.hush_over();
        }
        flow
    }

    /// Nothing is left in line, so every hush must have had its stop: one that has not is a fault.
    pub(super) fn check_hushes(&mut self) {
        self.each_doc(|cx| {
            let left = cx.doc.hushes.waiting;
            if left > 0 {
                cx.doc.hushes = Hushes::default();
                cx.hush_over();
                cx.log(
                    LogLevel::Error,
                    format!("{left} stop(s) of the show were heard but never carried out"),
                );
            }
        });
    }
}

impl DocCx<'_> {
    fn hush(&mut self, action: &TransportAction) {
        let now = self.now();
        let engine = self.doc.model.engine();
        let hushes = &mut self.doc.hushes;
        let under_way = match hushes.waiting {
            0 => engine.panic_end(),
            _ => hushes.fades_to,
        };
        let frames = engine.panic_frames(self.doc.model.ws());
        let fades = *action == TransportAction::Panic
            && frames > 0
            && under_way.is_none_or(|end| end <= now)
            && !self.eng.outputs.is_frozen();
        hushes.fades_to = fades.then(|| now.saturating_add(frames));
        hushes.waiting += 1;
        let how = match action {
            TransportAction::StopAll => Hush::Ring,
            _ if fades => Hush::Fade(Fade::new(frames, to_curve(PANIC_CURVE))),
            _ => Hush::Cut,
        };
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
    }

    /// A stop of the whole show was carried out.
    pub(super) fn stopped_all(&mut self) {
        self.doc.hushes.due = self.doc.hushes.due.saturating_sub(1);
    }

    /// A hushed stop has had its turn: after the last of them, what starts is heard.
    fn hush_over(&mut self) {
        let hushes = &mut self.doc.hushes;
        hushes.waiting = hushes.waiting.saturating_sub(1);
        if hushes.waiting == 0 {
            hushes.fades_to = None;
            self.doc.voices.hush_over();
            self.doc.auditions.hush_over();
        }
    }
}
