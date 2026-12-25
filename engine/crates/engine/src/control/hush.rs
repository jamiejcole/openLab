// SPDX-License-Identifier: GPL-3.0-or-later

//! A stop that waits its turn is heard and seen as it arrives: the voices and pictures it would reach
//! then are hushed. Only their sound and picture change. No cue, playhead or reply does, so the messages
//! before the stop find the show as they would have without it, and so does the stop, which is allowed
//! or refused, and carried out, once, in its turn.
//!
//! **A stop of cues** (Stop, Hard Stop, Panic Cue, from the app or over OSC) hushes what of them, and in
//! them, sounds or shows, in the way it will stop it. Its hush ends with its turn, whatever became of it
//! ([`Control::cues_unhushed`]): a cue it did not stop, as it was refused or finds the cue gone, moved or
//! at another number, is heard and seen again where it is by then. What starts after the stop arrived
//! is never hushed by it.
//!
//! **A stop of the whole show** (Panic, Hard Stop, Stop All, Reset All) is hushed only if nobody can
//! refuse it: one from the app on the show computer. It is the next message carried out in any case.
//! Closing the show or the engine meanwhile stops everything itself.

use std::collections::HashSet;

use openlab_audio::Fade;
use openlab_core::protocol::{ClientMessage, LogLevel, TransportAction};
use openlab_core::{Action, CueId, CueKind, PANIC_CURVE, SampleTime, seconds_to_samples};

use super::ahead::Line;
use super::transport::Scope;
use super::voices::{Hush, HushId, to_curve};
use super::{Control, DocCx, DocId, Flow, Inbox};

/// What the stops in a message hushed.
#[derive(Default)]
pub(super) struct Hushed {
    /// The docs it stops the whole show in, once for each.
    shows: Vec<DocId>,
    /// The hush of its stops of cues.
    cues: Option<(DocId, HushId)>,
}

impl Hushed {
    pub(super) fn has_cues(&self) -> bool {
        self.cues.is_some()
    }
}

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
    /// The panics of cues whose fade is heard already, and until when: a second one cuts.
    panics: Vec<(HushId, CueId, SampleTime)>,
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
pub(crate) fn stops_all(action: &TransportAction) -> bool {
    matches!(
        action,
        TransportAction::Panic
            | TransportAction::StopAll
            | TransportAction::HardStopAll
            | TransportAction::ResetAll
    )
}

impl Control {
    /// Hushes what the stops in `msg`, which joins `line`, would stop now, for [`Self::handle_hushed`].
    pub(super) fn hush(&mut self, msg: &Inbox, line: &Line) -> Hushed {
        let shows = self.hush_shows(msg);
        let (doc, id, stops) = match msg {
            Inbox::Conn {
                doc: Some(doc),
                message: ClientMessage::Transport { action, .. },
                ..
            }
            | Inbox::Osc {
                doc,
                message: ClientMessage::Transport { action, .. },
                ..
            } => (*doc, line.new_hush(), stops_of_cues(action)),
            // One of the selected cue, which a message before it may change.
            Inbox::OscHere { doc, here, .. }
                if here.stops_a_cue() && line.leaves_the_playheads() =>
            {
                let stops = self.cx_of(*doc).map(|cx| cx.osc_stops(here));
                (*doc, line.new_hush(), stops.unwrap_or_default())
            }
            Inbox::OscHush { doc, id, stops } => {
                let cx = self.cx_of(*doc);
                let stops = cx.map(|cx| stops.iter().flat_map(|s| cx.osc_stops(s)).collect());
                (*doc, Some(HushId::Osc(*id)), stops.unwrap_or_default())
            }
            _ => return Hushed { shows, cues: None },
        };
        let Some(id) = id.filter(|_| !stops.is_empty()) else {
            return Hushed { shows, cues: None };
        };
        if let Some(mut cx) = self.cx_of(doc) {
            cx.hush_cues(id, &stops);
        }
        Hushed {
            shows,
            cues: Some((doc, id)),
        }
    }

    fn hush_shows(&mut self, msg: &Inbox) -> Vec<DocId> {
        // Over OSC it is an [`Inbox::Osc`].
        let Inbox::Conn { doc, message, .. } = msg else {
            return Vec::new();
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
            _ => return Vec::new(),
        };
        let hushed = docs.into_iter().filter(|doc| {
            let cx = self.cx_of(*doc);
            cx.map(|mut cx| cx.hush(action)).is_some()
        });
        hushed.collect()
    }

    /// Handles a message in its turn, in which the stops hushed for it are carried out.
    pub(super) fn handle_hushed(&mut self, msg: Inbox, hushed: Hushed) -> Flow {
        for doc in &hushed.shows {
            if let Some(cx) = self.cx_of(*doc) {
                cx.doc.hushes.due += 1;
            }
        }
        let flow = self.handle(msg);
        for doc in hushed.shows {
            if let Some(mut cx) = self.cx_of(doc) {
                cx.hush_over();
            }
        }
        if let Some((doc, id)) = hushed.cues {
            self.cues_unhushed(doc, id);
        }
        flow
    }

    /// The stops of cues that `id` hushed have had their turn: what they did not stop comes back.
    pub(super) fn cues_unhushed(&mut self, doc: DocId, id: HushId) {
        if let Some(mut cx) = self.cx_of(doc) {
            cx.unhush_cues(id);
        }
    }
}

/// The stops of cues in `action`.
pub(super) fn stops_of_cues(action: &TransportAction) -> Vec<TransportAction> {
    let stops = |action: &&TransportAction| {
        matches!(
            action,
            TransportAction::Stop { .. }
                | TransportAction::HardStop { .. }
                | TransportAction::PanicCue { .. }
        )
    };
    match action {
        TransportAction::Batch { actions } => actions.iter().filter(stops).cloned().collect(),
        action => Some(action).filter(stops).cloned().into_iter().collect(),
    }
}

impl DocCx<'_> {
    /// Hushes what `stops` would stop now, as hush `id`.
    fn hush_cues(&mut self, id: HushId, stops: &[TransportAction]) {
        let now = self.now();
        let mut ways: Vec<(Hush, HashSet<CueId>)> = Vec::new();
        for stop in stops {
            let (cue, how) = match stop {
                TransportAction::Stop { cue, fade_out } => {
                    let fade = fade_out.map(|f| {
                        let frames = seconds_to_samples(f.duration, self.eng.rate);
                        Fade::new(frames, to_curve(f.curve))
                    });
                    let fade = fade.filter(|f| f.frames > 0);
                    (*cue, fade.map_or(Hush::Ring, Hush::Fade))
                }
                TransportAction::PanicCue { cue } => (*cue, self.panic_of(id, *cue, now)),
                TransportAction::HardStop { cue } => (*cue, Hush::Cut),
                _ => continue,
            };
            match ways.last_mut().filter(|(last, _)| *last == how) {
                Some((_, cues)) => {
                    cues.insert(cue);
                }
                None => ways.push((how, HashSet::from([cue]))),
            }
        }
        for (how, cues) in ways {
            self.silence(id, Scope::Cues(&cues), how, now);
        }
        self.eng.outputs.pump();
    }

    /// How a panic of `cue` alone sounds now: its fade, or a cut if one is under way or heard already.
    fn panic_of(&mut self, id: HushId, cue: CueId, now: SampleTime) -> Hush {
        let engine = self.doc.model.engine();
        let frames = engine.panic_frames(self.doc.model.ws());
        let panics = &mut self.doc.hushes.panics;
        let again = engine.is_panicking(cue)
            || (panics.iter()).any(|(of, c, end)| *of != id && *c == cue && *end > now);
        if again || frames == 0 {
            return Hush::Cut;
        }
        panics.push((id, cue, now.saturating_add(frames)));
        Hush::Fade(Fade::new(frames, to_curve(PANIC_CURVE)))
    }

    fn unhush_cues(&mut self, id: HushId) {
        let now = self.now();
        self.doc.hushes.panics.retain(|(of, ..)| *of != id);
        let runs = self.doc.voices.hush_over(id);
        let auditioned = self.doc.auditions.hush_over(id);
        if runs.is_empty() && auditioned.is_empty() {
            return;
        }
        let floor = self.stop_floor();
        let voices = self.doc.voices.unhush(&runs, (now, floor));
        let auditions = self.doc.auditions.unhush(&auditioned, (now, floor));
        self.eng.send_commands(voices);
        self.eng.send_routed(auditions, true);
        self.eng.unhush_pictures(self.doc.id, &runs);
        self.each_audition_place(now, |cx, _| {
            cx.eng.unhush_pictures(cx.doc.id, &auditioned);
        });
        self.eng.outputs.pump();
    }

    /// Hushes what sounds and shows of the cues in `scope`, in the show and in auditions.
    fn silence(&mut self, id: HushId, scope: Scope<'_>, how: Hush, now: SampleTime) {
        let seen = match how {
            Hush::Fade(fade) => fade.frames,
            Hush::Ring | Hush::Cut => 0,
        };
        let doc = &*self.doc;
        let of = |cue| scope.holds(cue, doc.model.ws(), doc.media.index());
        let shown = self.eng.hush_pictures(doc.id, of, now, seen);
        let mut auditioned = Vec::new();
        self.each_audition_place(now, |cx, _| {
            let doc = &*cx.doc;
            let of = |cue| scope.holds(cue, doc.model.ws(), doc.media.index());
            auditioned.extend(cx.eng.hush_pictures(doc.id, of, now, seen));
        });
        let floor = self.stop_floor();
        let doc = &mut *self.doc;
        let (ws, index) = (doc.model.ws(), doc.media.index());
        let of = |cue| scope.holds(cue, ws, index);
        let timecode = |cue| {
            let cue = index.locate(ws, cue).or_else(|| ws.find_cue(cue));
            matches!(cue.map(|c| &c.kind), Some(CueKind::Timecode { .. }))
        };
        let commands = (doc.voices).hush(id, of, how, &shown, (now, floor), timecode);
        let auditions = (doc.auditions).hush(id, of, how, &auditioned, (now, floor), timecode);
        self.eng.send_commands(commands);
        self.eng.send_routed(auditions, true);
    }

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
        self.silence(HushId::Show, Scope::All, how, now);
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
            self.doc.voices.hush_over(HushId::Show);
            self.doc.auditions.hush_over(HushId::Show);
        }
        if missed {
            let text = "a stop of the show was heard but not carried out";
            self.log(LogLevel::Error, text.to_owned());
        }
    }
}
