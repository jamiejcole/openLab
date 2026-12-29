// SPDX-License-Identifier: GPL-3.0-or-later

//! One GO's sequence (QLab 5 manual p. 680: a sequence starts only once every cue in it is
//! ready): the cues one cue-engine call starts (a GO with the cues it auto-continues into at
//! once, a fire-all group's children) wait together while a Video cue among them has its picture
//! still opening, so pictures and sounds started together stay in step whichever were opened
//! ahead. Once every picture among them is open they all start, each as far after the sample
//! it was dated as the first was held (those dated alike in the order the call started them: the
//! later lies on top), so their spacing is kept and each one's end moves by the hold
//! (`ActionLength` counts it, for a sound as for a picture).
//!
//! A sound held so is a start the mixer's voices keep waiting (`Voices::apply_gated`): a stop,
//! panic, pause, resume or level change on it is carried out on that waiting start as on any
//! (a stop ends it with nothing heard, a pause keeps it from starting until its resume, a level
//! change is queued for its start), and the sequence lets it go (`Voices::open_gate`).
//!
//! The stops the same call makes of pictures already drawn and of sounds already playing (a
//! Stop cue in the group) are held with it too, and sent after its plays, as late as they
//! were, so nothing goes before what replaces it starts: the stage host draws once for each
//! burst of lines it reads together, and a stop in a burst before the play's leaves a frame
//! with neither picture (black, or the stage's background), for the whole open if the new
//! picture's file is not open yet; a sound stopped on the GO's sample would leave silence for
//! as long as the open. Read after the play, the old picture is under the new one (later
//! started, on top) for that frame.
//!
//! A picture stop a later call makes (a Fade cue's stop when done, a Stop cue after a wait, the
//! next GO) while a sequence still waits for a picture on the same stage is held with that
//! sequence too, so the stage is not left empty until the new picture opens; that call's sound
//! stops are held with it. No stop is held longer than `STOP_HOLD_LIMIT_S`: past it, an open
//! that slow (a hung disk) no longer keeps up what the operator stopped; it goes then, the
//! sequence still waiting. A picture whose stop is held is kept among those up, so the stage
//! host is told the clock until that stop, once sent, is over.

use openlab_audio::CommandKind;
use openlab_core::{Action, CueId, RunId, SampleTime};

use openlab_core::protocol::LogLevel;
use openlab_core::{StageId, seconds_to_samples};

use super::super::voices::{ChainCommand, Effects, Env};
use super::{DocCx, DocId, ToStage, Wait};

/// The most a stop is held for the sequence that replaces it (seconds).
const STOP_HOLD_LIMIT_S: f64 = 2.0;

#[derive(Default)]
pub(in crate::control) struct Sequences {
    /// The sequence of the call being carried out, while it starts a picture.
    batch: Option<u64>,
    next: u64,
    /// Stops held with a sequence.
    stops: Vec<Held>,
    /// The sequence a picture stop of the call being carried out (one that starts no picture)
    /// was held with: that call's sound stops are held with it too.
    later: Option<u64>,
}

/// A stop held with a sequence.
struct Held {
    doc: DocId,
    group: u64,
    /// When it was held, for `STOP_HOLD_LIMIT_S`.
    since: SampleTime,
    /// Made by the sequence's own call: it moves with the sequence's hold. A later call's
    /// stop keeps its date (never before it is sent).
    shifts: bool,
    stop: HeldStop,
}

/// A stop held with a sequence.
enum HeldStop {
    /// A picture's `stop` line.
    Picture(ToStage),
    /// A sound's mixer stop, and its date.
    Sound(SampleTime, CommandKind),
    /// The same of a sound whose effects ring on.
    Ringing(SampleTime, ChainCommand),
}

impl Sequences {
    /// Sequences numbered from after `first`, for a table that has its own.
    pub(super) fn numbered(first: u64) -> Self {
        Self {
            next: first,
            ..Self::default()
        }
    }

    pub(super) fn holds_stops_of(&self, doc: DocId) -> bool {
        self.stops.iter().any(|h| h.doc == doc)
    }

    /// Forgets the held stops of pictures: their stage host is gone.
    pub(super) fn drop_picture_stops(&mut self) {
        (self.stops).retain(|h| !matches!(h.stop, HeldStop::Picture(..)));
    }

    pub(super) fn batch(&self) -> Option<u64> {
        self.batch
    }

    /// Carries out what follows as part of sequence `batch` (a start its probe held, released
    /// later): returns the batch before, to put back.
    pub(super) fn set_batch(&mut self, batch: Option<u64>) -> Option<u64> {
        std::mem::replace(&mut self.batch, batch)
    }

    /// A doc closed: its held stops go with its pictures.
    pub(super) fn drop_doc(&mut self, doc: DocId) {
        self.stops.retain(|h| h.doc != doc);
    }

    /// The pictures whose stop is held.
    pub(super) fn held_pictures(&self) -> Vec<u64> {
        (self.stops.iter())
            .filter_map(|h| match h.stop {
                HeldStop::Picture(ToStage::Stop { picture, .. }) => Some(picture),
                _ => None,
            })
            .collect()
    }
}

impl DocCx<'_> {
    /// Before one call's voice actions (`pictures` marks a Video cue's): a call that starts a
    /// picture is a sequence, and its sound starts (marked in the second value) are held with
    /// it. Returns the sequence.
    pub(in crate::control) fn begin_sequence(
        &mut self,
        actions: &[Action],
        pictures: &[bool],
    ) -> (Option<u64>, Vec<bool>) {
        let starts = (actions.iter().zip(pictures))
            .any(|(a, p)| *p && matches!(a, Action::StartVoice { .. }));
        let seq = &mut self.eng.pictures.sequence;
        seq.later = None;
        seq.batch = starts.then(|| {
            seq.next += 1;
            seq.next
        });
        let hold = (actions.iter().zip(pictures))
            .map(|(a, p)| starts && !p && matches!(a, Action::StartVoice { .. }))
            .collect();
        (seq.batch, hold)
    }

    /// The sequence of the call being carried out, if it starts a picture.
    pub(in crate::control) fn sequence_begun(&self) -> Option<u64> {
        self.eng.pictures.sequence.batch
    }

    /// After one call's picture actions: its sequence starts now if every picture in it is
    /// open. The call's sound stops are held with it, as its picture stops are (`hold_stop`);
    /// a later call's are held with the sequence it held a picture stop with, so a scene
    /// stopped after a wait keeps its sound as long as its picture.
    pub(in crate::control) fn end_sequence(&mut self, fx: &mut Effects) {
        let seq = &mut self.eng.pictures.sequence;
        let (group, shifts) = match (seq.batch.take(), seq.later.take()) {
            (Some(group), _) => (group, true),
            (None, Some(group)) => (group, false),
            (None, None) => return,
        };
        let (doc, since) = (self.doc.id, self.now());
        let (stops, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut fx.commands)
            .into_iter()
            .partition(|(_, c)| matches!(c, CommandKind::StopVoice { .. }));
        fx.commands = rest;
        let (rings, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut fx.chains)
            .into_iter()
            .partition(|(_, c)| matches!(c, ChainCommand::Release { .. }));
        fx.chains = rest;
        let stops = stops.into_iter().map(|(at, c)| HeldStop::Sound(at, c));
        let rings = rings.into_iter().map(|(at, c)| HeldStop::Ringing(at, c));
        let held = stops.chain(rings).map(|stop| Held {
            doc,
            group,
            since,
            shifts,
            stop,
        });
        self.eng.pictures.sequence.stops.extend(held);
        if shifts {
            self.start_sequence_if_open(group, fx);
        }
    }

    /// Starts sequence `group` if every picture in it waiting (not paused) is open, or nothing
    /// would open it (the stage host down; a picture held back after crashes plays unseen):
    /// each of its pictures and held sounds as long after its dated sample as the earliest was
    /// held. `false` while one still opens.
    pub(super) fn start_sequence_if_open(&mut self, group: u64, fx: &mut Effects) -> bool {
        let doc = self.doc.id;
        // A member still waiting for its file's probe has not even begun to open.
        if self.probing_in(group) {
            return false;
        }
        let opens = self.eng.opens_pictures();
        let mut members: Vec<(u64, Wait, CueId, RunId)> = Vec::new();
        for (id, l) in &self.eng.pictures.live {
            let Some(w) = (l.wait.as_ref())
                .filter(|w| l.doc == doc && w.group == Some(group) && !w.paused)
                .cloned()
            else {
                continue;
            };
            if !(l.opened || l.held_back || !opens) {
                return false;
            }
            members.push((*id, w, l.cue, l.run));
        }
        // One opened of two files is opened again, and its sequence waits for it as for any
        // member still opening.
        let mut parted = false;
        for (id, ..) in &members {
            parted |= self.mixed(*id) && self.open_again(*id, fx);
        }
        if parted {
            return false;
        }
        members.sort_by_key(|(_, w, ..)| (w.at, w.place));
        let first = (members.iter().map(|(_, w, ..)| w.at))
            .chain(self.doc.voices.gated(group))
            .min();
        let Some(first) = first else {
            // Only paused starts are left: they start on their resume. Nothing is waited for,
            // so the stops go now.
            self.open_sounds(group, 0, fx);
            self.send_stops(group, 0, fx);
            return false;
        };
        let shift = self.now().saturating_sub(first);
        for (id, w, cue, run) in members {
            if let Some(l) = self.eng.pictures.live.get_mut(&id) {
                l.wait = None;
            }
            let on = w.at.saturating_add(shift);
            self.play_from(cue, run, w, on, fx);
            self.hold_to_one_file(id, fx);
        }
        self.open_sounds(group, shift, fx);
        self.send_stops(group, shift, fx);
        true
    }

    /// Whether a start of sequence `group` waits for its file's probe (`Held`).
    fn probing_in(&self, group: u64) -> bool {
        let doc = self.doc.id;
        (self.eng.pictures.held.iter())
            .any(|h| h.doc == doc && h.group == Some(group) && h.start.is_some() && !h.paused)
    }

    /// Holds `stop` with the sequence of the call being carried out, if there is one, else
    /// with a sequence of this doc still waiting for a picture on `stage`: `false` when there
    /// is neither, to send it now.
    pub(super) fn hold_stop(&mut self, stop: &ToStage, stage: Option<StageId>) -> bool {
        let (doc, since) = (self.doc.id, self.now());
        let (group, shifts) = match self.eng.pictures.sequence.batch {
            Some(group) => (group, true),
            None => match stage.and_then(|stage| self.waiting_on(stage)) {
                Some(group) => {
                    self.eng.pictures.sequence.later = Some(group);
                    (group, false)
                }
                None => return false,
            },
        };
        self.eng.pictures.sequence.stops.push(Held {
            doc,
            group,
            since,
            shifts,
            stop: HeldStop::Picture(stop.clone()),
        });
        true
    }

    /// The earliest sequence of this doc with a start still waiting (for its open or its
    /// file's probe, not paused) to show a picture on `stage`.
    fn waiting_on(&self, stage: StageId) -> Option<u64> {
        let doc = self.doc.id;
        let pictures = &self.eng.pictures;
        let opening = (pictures.live.values())
            .filter(|l| l.doc == doc && l.stage() == Some(stage))
            .filter_map(|l| l.wait.as_ref().filter(|w| !w.paused)?.group);
        let probing = (pictures.held.iter())
            .filter(|h| h.doc == doc && h.start.is_some() && !h.paused)
            .filter(|h| self.shown_on(h.cue) == Some(stage))
            .filter_map(|h| h.group);
        opening.chain(probing).min()
    }

    /// Sends the stops held with `group` after the sequence's plays, never before now: those
    /// its own call made each `shift` after its dated sample (a picture's cut, where its action
    /// ends anyway, stays), a later call's on its date.
    fn send_stops(&mut self, group: u64, shift: SampleTime, fx: &mut Effects) {
        let now = self.now();
        let held = std::mem::take(&mut self.eng.pictures.sequence.stops);
        let doc = self.doc.id;
        let (mine, rest): (Vec<_>, Vec<_>) =
            (held.into_iter()).partition(|h| h.doc == doc && h.group == group);
        self.eng.pictures.sequence.stops = rest;
        for h in mine {
            let shift = if h.shifts { shift } else { 0 };
            match h.stop {
                HeldStop::Picture(mut stop) => {
                    if let ToStage::Stop { at, .. } = &mut stop {
                        *at = at.saturating_add(shift).max(now);
                    }
                    self.eng.send_held_stop(stop);
                }
                HeldStop::Sound(at, command) => {
                    fx.commands
                        .push((at.saturating_add(shift).max(now), command));
                }
                HeldStop::Ringing(at, command) => {
                    fx.chains.push((at.saturating_add(shift).max(now), command));
                }
            }
        }
    }

    /// Each tick: a sequence whose pictures have all gone (stopped, failed, or paused) lets its
    /// held sounds and stops go.
    pub(super) fn start_lone_sounds(&mut self, fx: &mut Effects) {
        let doc = self.doc.id;
        let mut groups = self.doc.voices.gated_groups();
        // The auditions' sounds wait for pictures of several tables.
        groups.retain(|g| self.eng.pictures.numbers(*g));
        self.release_stale_stops(fx);
        let stops = &self.eng.pictures.sequence.stops;
        groups.extend((stops.iter()).filter(|h| h.doc == doc).map(|h| h.group));
        groups.sort_unstable();
        groups.dedup();
        for group in groups {
            let waits = (self.eng.pictures.live.values()).any(|l| {
                l.doc == doc
                    && l.wait
                        .as_ref()
                        .is_some_and(|w| w.group == Some(group) && !w.paused)
            }) || self.probing_in(group);
            if !waits {
                self.start_sequence_if_open(group, fx);
            }
        }
    }

    /// A stop or reset of everything (`panic_end`: a Panic's, ending its fade there): this
    /// doc's held stops go now, never before the sample they were dated. Under a Panic the
    /// held sounds are left to it (it fades every voice, an orphan's too) and the held
    /// pictures fade out with it, so nothing it would fade is cut.
    pub(in crate::control) fn release_held_stops(
        &mut self,
        panic_end: Option<SampleTime>,
        fx: &mut Effects,
    ) {
        let doc = self.doc.id;
        self.release_stops_where(|h| h.doc == doc, panic_end, fx);
    }

    /// Stops held `STOP_HOLD_LIMIT_S` go now, their sequence still waiting.
    fn release_stale_stops(&mut self, fx: &mut Effects) {
        let doc = self.doc.id;
        let limit = seconds_to_samples(STOP_HOLD_LIMIT_S, self.eng.rate);
        let stale = self.now().saturating_sub(limit);
        if (self.eng.pictures.sequence.stops.iter()).any(|h| h.doc == doc && h.since <= stale) {
            self.log(
                LogLevel::Warn,
                format!("a cue's picture was slow to open: its GO's stops went after {STOP_HOLD_LIMIT_S} s"),
            );
            self.release_stops_where(|h| h.doc == doc && h.since <= stale, None, fx);
        }
    }

    /// Sends the held stops `take` picks now, never before the sample they were dated; the sounds'
    /// go in `fx`, as they are carried out for the side turned to.
    fn release_stops_where(
        &mut self,
        take: impl Fn(&Held) -> bool,
        panic_end: Option<SampleTime>,
        fx: &mut Effects,
    ) {
        let now = self.now();
        let held = std::mem::take(&mut self.eng.pictures.sequence.stops);
        let (mine, rest): (Vec<_>, Vec<_>) = (held.into_iter()).partition(|h| take(h));
        self.eng.pictures.sequence.stops = rest;
        for h in mine {
            match h.stop {
                HeldStop::Picture(ToStage::Stop {
                    picture,
                    at,
                    fade,
                    cut,
                }) => {
                    let stop = match panic_end {
                        Some(end) => ToStage::Stop {
                            picture,
                            at: now,
                            fade: end.saturating_sub(now),
                            cut: None,
                        },
                        None => ToStage::Stop {
                            picture,
                            at: at.max(now),
                            fade,
                            cut: cut.map(|c| c.max(now)),
                        },
                    };
                    self.eng.send_held_stop(stop);
                }
                HeldStop::Picture(other) => self.eng.picture(other),
                HeldStop::Sound(..) | HeldStop::Ringing(..) if panic_end.is_some() => {}
                HeldStop::Sound(at, command) => fx.commands.push((at.max(now), command)),
                HeldStop::Ringing(at, command) => fx.chains.push((at.max(now), command)),
            }
        }
    }

    /// Lets the sounds held with `group` start, each `shift` after its dated sample.
    fn open_sounds(&mut self, group: u64, shift: SampleTime, fx: &mut Effects) {
        let now = self.now();
        let floor = self.stop_floor();
        let mut env = Env {
            doc: self.doc.id,
            ws: self.doc.model.ws(),
            engine: self.doc.model.engine(),
            media: &self.doc.media,
            streamer: &mut self.eng.streamer,
            patches: &self.eng.patches,
            inputs: &self.eng.inputs.table,
            ids: &mut self.eng.voice_ids,
            rate: self.eng.rate,
            rates: self.eng.outputs.rates(),
            cue_outputs: self.eng.cue_outputs,
            now,
            window: self.eng.block,
            floor,
        };
        self.doc.voices.open_gate(group, shift, &mut env, fx);
    }
}
