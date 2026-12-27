// SPDX-License-Identifier: GPL-3.0-or-later

//! A stop that waits its turn is heard and seen as it arrives: the voices and pictures it would reach
//! then are hushed. Only their sound and picture change. No cue, playhead or reply does, so the messages
//! before the stop find the show as they would have without it, and so does the stop, which is allowed
//! or refused, and carried out, once, in its turn. Nothing brings back what was hushed: what a hush leaves
//! playing is stopped once it is over ([`DocCx::cues_stopped`]).
//!
//! **A stop of the whole show** (a Panic, Hard Stop, Stop All or Reset All) is hushed as it arrives only if
//! nobody can refuse it: one from the app on the show computer. It is the next message carried out in any
//! case (`ahead`). Closing the show or the engine meanwhile stops everything itself.
//!
//! **A stop of cues**, from the app or over OSC, is hushed as it arrives behind others, with what is in
//! those cues and what starts of them until its turn ([`Cover`]). Not if one of those others may change
//! what it stops ([`Line::settles`](super::ahead::Line::settles)): it is then heard in its turn.
//!
//! One that is carried out in the middle of a moment the cue engine takes several calls for (a GO that
//! starts a thousand cues) waits there too, until that moment is over, and then does what it would have
//! done had the GO been done before ([`DocCx::stop_waits`]). All of it is silent: what sounds and shows is
//! hushed at once, whoever asked, and what the moment still starts begins hushed. How long is for the
//! cue engine to say ([`CueEngine::stops_of_all`](openlab_core::CueEngine::stops_of_all)) and for no
//! clock. A stop of some cues that waits so is heard at once for those cues ([`DocCx::hush_cues`]).

use std::collections::VecDeque;
use std::sync::Arc;

use openlab_audio::Fade;
use openlab_core::protocol::{ClientMessage, LogLevel, TransportAction};
use openlab_core::{
    Action, CueId, CueKind, CueState, Input, PANIC_CURVE, RunId, SampleTime, descendants,
};
use openlab_core::{
    PREVIEW_RUN_BASE, PREVIEW_STOP_FADE_SECONDS, is_audition_run, seconds_to_samples,
};

use super::ahead::{Asked, Line};
use super::voices::{Cover, Hush, Until, to_curve};
use super::{Control, DocCx, DocId, Flow, Inbox};
use crate::osc::Here;

/// What the stops in a message hushed.
#[derive(Default)]
pub(super) struct Hushed {
    /// The docs it stops the whole show in, once for each.
    shows: Vec<DocId>,
    /// The covers of its stops of cues.
    cues: Option<(DocId, Until)>,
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
    /// The stops that wait in the cue engine, in order.
    stopping: VecDeque<TransportAction>,
    /// A stop of some cues was heard ahead since [`DocCx::cues_stopped`] last looked.
    cues: bool,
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
        TransportAction::Panic { .. }
            | TransportAction::StopAll
            | TransportAction::HardStopAll
            | TransportAction::ResetAll
    )
}

impl Control {
    /// Hushes what the stops in `msg`, which joins `line`, would stop now, for [`Self::handle_hushed`].
    pub(super) fn hush(&mut self, msg: &Inbox, line: &Line) -> Hushed {
        Hushed {
            shows: self.hush_shows(msg),
            cues: self.hush_cues_of(msg, line),
        }
    }

    fn hush_cues_of(&mut self, msg: &Inbox, line: &Line) -> Option<(DocId, Until)> {
        let here = |asked: &Here| match asked.names_by_number() {
            Some(true) => Asked::Number,
            Some(false) => Asked::Id,
            None => Asked::Selected,
        };
        let waits = |doc: DocId| !line.is_empty() || self.is_asked(doc);
        let (doc, until, stops, asked) = match msg {
            Inbox::Conn {
                doc: Some(doc),
                message: ClientMessage::Transport { action, .. },
                ..
            }
            | Inbox::Osc {
                doc,
                message: ClientMessage::Transport { action, .. },
                ..
            } if waits(*doc) => (*doc, line.new_cover()?, stops_of_cues(action), Asked::Id),
            Inbox::OscHere { doc, here: of, .. } if waits(*doc) && of.stops_a_cue() => {
                let stops = self.cx_of(*doc)?.osc_stops(of);
                (*doc, line.new_cover()?, stops, here(of))
            }
            Inbox::OscHush {
                doc,
                id,
                stops: of,
                judged,
            } => {
                let may = self.osc_may_stop(*doc, judged.as_deref());
                let cx = self.cx_of(*doc)?;
                // Its sender may not any more, or it only fills the field that waits for an address.
                if !may || cx.doc.osc_capture.is_some() {
                    return None;
                }
                let stops = of.iter().flat_map(|stop| cx.osc_stops(stop)).collect();
                // By number, whatever it names: it is judged once the edits in line are made, and
                // they may take its sender's rights away.
                (*doc, Until::Osc(*id), stops, Asked::Number)
            }
            _ => return None,
        };
        let moves = asked == Asked::Selected && self.is_asked(doc);
        if stops.is_empty() || moves || self.eng.guests.waits_in(doc) {
            return None;
        }
        let mut cx = self.cx_of(doc)?;
        let covers = cx.covers_of(&stops);
        if covers.is_empty() || !line.settles(&covers, asked) {
            return None;
        }
        let now = cx.now();
        cx.hush_covers(covers, until, true, now);
        Some((doc, until))
    }

    /// Hushes what the stop of a whole show in `msg` would stop now.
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
            (ClientMessage::Panic { .. }, _) => (self.doc_ids(), &TransportAction::PANIC),
            (
                ClientMessage::Transport {
                    action: action @ TransportAction::Panic { .. },
                    ..
                },
                None,
            ) => (self.doc_ids(), action),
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
        if let Some((doc, until)) = hushed.cues {
            self.cover_ends(doc, until);
        }
        flow
    }

    /// The stops of cues whose covers last `until` now were carried out, or dropped.
    pub(super) fn cover_ends(&mut self, doc: DocId, until: Until) {
        if let Some(mut cx) = self.cx_of(doc) {
            cx.doc.voices.cover_ends(until);
            cx.doc.auditions.cover_ends(until);
            let now = cx.now();
            cx.cues_stopped(now);
        }
    }

    /// How much one call of the cue engines does: with little, every input takes several.
    #[cfg(feature = "test-support")]
    pub fn set_call_work(&mut self, work: usize) {
        for doc in self.docs.iter_mut() {
            doc.model.set_call_work(work);
        }
    }

    /// Whether any stop still keeps something silent that starts.
    #[cfg(feature = "test-support")]
    pub fn hushes_left(&mut self) -> bool {
        self.doc_ids().into_iter().any(|doc| {
            self.cx_of(doc).is_some_and(|cx| {
                let hushes = &cx.doc.hushes;
                hushes.waiting > 0
                    || hushes.cues
                    || cx.doc.voices.hushes_starts()
                    || cx.doc.auditions.hushes_starts()
            })
        })
    }
}

/// The stops of cues in `action`; none of a batch that does more than stop, as what it starts after them is
/// to be heard.
pub(super) fn stops_of_cues(action: &TransportAction) -> Vec<TransportAction> {
    let stops = |action: &TransportAction| {
        matches!(
            action,
            TransportAction::Stop { .. }
                | TransportAction::HardStop { .. }
                | TransportAction::PanicCue { .. }
                | TransportAction::Reset { .. }
        )
    };
    match action {
        TransportAction::Batch { actions } if actions.iter().all(stops) => actions.clone(),
        action if stops(action) => vec![action.clone()],
        _ => Vec::new(),
    }
}

impl DocCx<'_> {
    /// Hushes what `action`, a stop of the whole show, would stop now, until [`Self::hush_ends`].
    pub(super) fn hush(&mut self, action: &TransportAction) {
        let now = self.now();
        let engine = self.doc.model.engine();
        let over = match action {
            TransportAction::Panic { over } => *over,
            _ => None,
        };
        let frames = engine.panic_frames_over(self.doc.model.ws(), over);
        let hushes = &mut self.doc.hushes;
        hushes.waiting += 1;
        let under_way = match hushes.sent {
            Some(Heard::Fade(end)) => Some(end),
            Some(_) => None,
            None => engine.panic_end(),
        };
        let fades = matches!(action, TransportAction::Panic { .. })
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
        self.silence(how, None, true, now);
        match how {
            Hush::Ring => {}
            Hush::Fade(fade) => self.silence_outputs(fade, now),
            Hush::Cut => self.silence_outputs(Fade::NONE, now),
        }
        self.eng.outputs.pump();
    }

    /// Hushes what sounds and shows as `how` says: all of it, or what `only` holds; with `auditions` theirs too.
    fn silence(&mut self, how: Hush, only: Option<&Cover>, auditions: bool, now: SampleTime) {
        let seen = match how {
            Hush::Fade(fade) => fade.frames,
            Hush::Ring | Hush::Cut => 0,
        };
        let covers = |cue: CueId, run: RunId| only.is_none_or(|only| only.holds(cue, run));
        let shown = self.eng.hush_pictures(self.doc.id, covers, now, seen);
        let mut auditioned = Vec::new();
        if auditions {
            self.each_audition_place(now, |cx, _| {
                auditioned.extend(cx.eng.hush_pictures(cx.doc.id, covers, now, seen));
            });
        }
        let floor = self.stop_floor();
        let doc = &mut *self.doc;
        let (ws, index) = (doc.model.ws(), doc.media.index());
        let timecode = |cue| {
            let cue = index.locate(ws, cue).or_else(|| ws.find_cue(cue));
            matches!(cue.map(|c| &c.kind), Some(CueKind::Timecode { .. }))
        };
        let commands = (doc.voices).hush(how, &shown, covers, (now, floor), timecode);
        let theirs = match auditions {
            true => (doc.auditions).hush(how, &auditioned, covers, (now, floor), timecode),
            false => Vec::new(),
        };
        self.eng.send_commands(commands);
        self.eng.send_routed(theirs, true);
    }

    /// `action`, a stop of the whole show, waits in the cue engine. `arrived`: it was hushed as it came,
    /// for the length of its message; `hushed`: it was just now.
    pub(super) fn stop_waits(&mut self, action: TransportAction, arrived: bool, hushed: bool) {
        let now = self.now();
        if arrived {
            self.doc.hushes.waiting += 1;
            self.hush_again(now);
        } else if !hushed {
            self.hush(&action);
        }
        if self.doc.model.engine().stops_of_all() > self.doc.hushes.stopping.len() {
            self.doc.hushes.stopping.push_back(action);
            self.doc.voices.hush_starts(true);
            self.doc.auditions.hush_starts(true);
        } else {
            // One more of the same: the cue engine has none for it.
            self.hush_ends();
        }
    }

    /// What started since the last hush is hushed as that one was.
    fn hush_again(&mut self, now: SampleTime) {
        let hushes = &mut self.doc.hushes;
        if !std::mem::take(&mut hushes.started) {
            return;
        }
        let how = match hushes.sent {
            None => return,
            Some(Heard::Ring) => Hush::Ring,
            Some(Heard::Fade(end)) if end > now => {
                Hush::Fade(Fade::new(end - now, to_curve(PANIC_CURVE)))
            }
            Some(Heard::Fade(_) | Heard::Cut) => Hush::Cut,
        };
        self.silence(how, None, true, now);
        self.eng.outputs.pump();
    }

    /// Finishes the stops of the whole show that the cue engine has made since: what they still have to
    /// do here, then the hush.
    pub(super) fn stops_over(&mut self, now: SampleTime) {
        while self.doc.hushes.stopping.len() > self.doc.model.engine().stops_of_all() {
            let Some(action) = self.doc.hushes.stopping.pop_front() else {
                break;
            };
            self.silence_with(super::output_chains::silences_after(&action), now);
            self.after_stop_of_all(&action, now);
            self.hush_ends();
        }
        if self.doc.hushes.stopping.is_empty() {
            self.doc.voices.hush_starts(false);
            self.doc.auditions.hush_starts(false);
        }
        self.cues_stopped(now);
    }

    /// Whether a stop was given to the cue engine that it has not handed out.
    pub(super) fn stop_to_come(&self) -> bool {
        let (given, done) = self.doc.model.engine().stops();
        given > done
    }

    /// Hushes what `stops`, of some cues, stop, and what starts of it until they are over, as they wait in
    /// the cue engine. A pause is heard in its turn: a hush would lose the sound.
    pub(super) fn hush_cues(
        &mut self,
        stops: &[TransportAction],
        auditions: bool,
        now: SampleTime,
    ) {
        let (given, _) = self.doc.model.engine().stops();
        let covers = self.covers_of(stops);
        self.hush_covers(covers, Until::Stop(given), auditions, now);
    }

    /// What `stops`, of some cues, stop, and how it sounds.
    fn covers_of(&self, stops: &[TransportAction]) -> Vec<(Cover, Hush)> {
        let rate = self.eng.rate;
        let fade = |frames, curve| match frames {
            0 => Hush::Cut,
            _ => Hush::Fade(Fade::new(frames, to_curve(curve))),
        };
        let frames = self.doc.model.engine().panic_frames(self.doc.model.ws());
        let panicked = fade(frames, PANIC_CURVE);
        let frames = seconds_to_samples(PREVIEW_STOP_FADE_SECONDS, rate);
        let previewed = fade(frames, PANIC_CURVE);
        // Those of a batch that stop alike go together.
        let (mut ring, mut cut) = (Cover::default(), Cover::default());
        let (mut panic, mut preview) = (Cover::default(), Cover::default());
        preview.previews = true;
        let mut all = Vec::new();
        for stop in stops {
            match stop {
                TransportAction::Stop { cue, fade_out } => match fade_out {
                    None => self.cover(&mut ring, *cue),
                    Some(f) => {
                        let mut one = Cover::default();
                        self.cover(&mut one, *cue);
                        all.push((one, fade(seconds_to_samples(f.duration, rate), f.curve)));
                    }
                },
                TransportAction::HardStop { cue } | TransportAction::Reset { cue } => {
                    self.cover(&mut cut, *cue);
                }
                TransportAction::PanicCue { cue } => self.cover(&mut panic, *cue),
                TransportAction::StopPreview { cue: Some(cue) } => self.cover(&mut preview, *cue),
                TransportAction::StopPreview { cue: None } => preview.every = true,
                _ => {}
            }
        }
        all.extend([
            (ring, Hush::Ring),
            (cut, Hush::Cut),
            (panic, panicked),
            (preview, previewed),
        ]);
        all.retain(|(cover, _)| cover.every || !cover.cues.is_empty());
        all
    }

    /// Hushes what `covers` hold, and `until` then what starts of it.
    fn hush_covers(
        &mut self,
        covers: Vec<(Cover, Hush)>,
        until: Until,
        auditions: bool,
        now: SampleTime,
    ) {
        if covers.is_empty() {
            return;
        }
        for (cover, how) in covers {
            self.silence(how, Some(&cover), auditions, now);
            let cover = Arc::new(cover);
            (self.doc.auditions).hush_starts_of(until, Arc::clone(&cover));
            self.doc.voices.hush_starts_of(until, cover);
        }
        self.doc.hushes.cues = true;
        self.eng.outputs.pump();
    }

    /// Adds `cue` and what is in it.
    fn cover(&self, cover: &mut Cover, cue: CueId) {
        let model = self.doc.media.index().locate(self.doc.model.ws(), cue);
        let inner = model.iter().flat_map(|c| descendants(c.children()));
        cover.cues.extend(inner.map(|c| c.id));
        cover.cues.insert(cue);
    }

    /// Once every stop of cues that was heard ahead was made, a cue that was hushed for one and plays on (an
    /// edit took it out of the group that was stopped, or the stop was dropped) is stopped: it cannot be
    /// heard again.
    fn cues_stopped(&mut self, now: SampleTime) {
        let (_, done) = self.doc.model.engine().stops();
        self.doc.auditions.covers_over(done);
        let waits = self.doc.voices.covers_over(done);
        let engine = self.doc.model.engine();
        let hushes = &mut self.doc.hushes;
        if !hushes.cues || hushes.waiting > 0 || waits {
            return;
        }
        hushes.cues = false;
        self.doc.voices.hush_over();
        self.doc.auditions.hush_over();
        let model = &self.doc.model;
        let plays = |(cue, run): &(CueId, RunId)| {
            let state = match is_audition_run(*run) {
                true => engine.audition_state(*cue),
                false => engine.state(*cue),
            };
            run.0 < PREVIEW_RUN_BASE
                && model.holds_run(*cue, *run)
                && matches!(state, CueState::Running | CueState::Paused)
        };
        let voices = [&self.doc.voices, &self.doc.auditions];
        let left = voices.iter().flat_map(|v| v.hushed()).filter(plays);
        let inputs: Vec<_> = left.map(|(cue, _)| Input::HardStop { cue }).collect();
        if !inputs.is_empty() {
            let count = inputs.len();
            let text = format!("{count} cues that a stop had silenced went on playing: stopped");
            self.log(LogLevel::Warn, text);
            self.feed(Input::Each { inputs }, now);
        }
    }

    /// Notes whether `action` has something sound or show that did not.
    pub(super) fn note_start(&mut self, action: &Action) {
        if !self.doc.hushes.stopping.is_empty() {
            return;
        }
        self.doc.hushes.started |= matches!(
            action,
            Action::StartVoice { .. } | Action::PreviewStart { .. } | Action::ResumeVoice { .. }
        );
    }

    /// A stop of the whole show has its turn. Whether it was hushed as it arrived.
    pub(super) fn stopped_all(&mut self) -> bool {
        let due = &mut self.doc.hushes.due;
        let hushed = *due > 0;
        *due = due.saturating_sub(1);
        hushed
    }

    /// A hush is over: after the last of them, what starts is heard.
    pub(super) fn hush_ends(&mut self) {
        let hushes = &mut self.doc.hushes;
        hushes.waiting = hushes.waiting.saturating_sub(1);
        if hushes.waiting == 0 {
            hushes.sent = None;
            self.doc.voices.hush_over();
            self.doc.auditions.hush_over();
        }
    }

    /// The message of a hushed stop was handled. One that was not carried out is a fault, as what it
    /// silenced plays on unheard.
    fn hush_over(&mut self) {
        let missed = std::mem::take(&mut self.doc.hushes.due) > 0;
        self.hush_ends();
        if missed {
            let text = "a stop of the show was heard but not carried out";
            self.log(LogLevel::Error, text.to_owned());
        }
    }
}
