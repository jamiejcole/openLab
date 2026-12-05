// SPDX-License-Identifier: GPL-3.0-or-later

//! One GO's sequence (QLab 5 manual p. 680: a sequence starts only once every cue in it is
//! ready): the cues one cue-engine call starts (a GO with the cues it auto-continues into at
//! once, a fire-all group's children) wait together while a Video cue among them has its picture
//! still opening, so pictures and sounds started together stay in step whichever were opened
//! ahead. Once every picture among them is open they all start, each as far after the sample
//! it was dated as the first was held, so their spacing is kept and each one's end moves by
//! the hold (`ActionLength` counts it, for a sound as for a picture).
//!
//! A sound held so is a start the mixer's voices keep waiting (`Voices::apply_gated`): a stop,
//! panic, pause, resume or level change on it is carried out on that waiting start as on any
//! (a stop ends it with nothing heard, a pause keeps it from starting until its resume, a level
//! change is queued for its start), and the sequence lets it go (`Voices::open_gate`).
//!
//! The stops the same call makes of pictures already drawn and of sounds already playing (a
//! Stop cue in the group) are held with it too, and sent after its plays, as late as they
//! were, so nothing goes before what replaces it starts: the stage host draws after every line
//! it reads, and a stop it reads first leaves a frame with neither picture (black, or the
//! stage's background) until the play's line comes, or until the new picture's file is open;
//! a sound stopped on the GO's sample would leave silence for as long as the open. Read after
//! the play, the old picture is under the new one (later started, on top) for that frame.

use openlab_audio::CommandKind;
use openlab_core::{Action, CueId, RunId, SampleTime};

use super::super::voices::{Effects, Env};
use super::{DocCx, DocId, ToStage, Wait};

#[derive(Default)]
pub(in crate::control) struct Sequences {
    /// The sequence of the call being carried out, while it starts a picture.
    batch: Option<u64>,
    next: u64,
    /// Stops held with a sequence: its doc, the sequence and the stop as dated.
    stops: Vec<(DocId, u64, HeldStop)>,
}

/// A stop held with a sequence.
enum HeldStop {
    /// A picture's `stop` line.
    Picture(ToStage),
    /// A sound's mixer stop, and its date.
    Sound(SampleTime, CommandKind),
}

impl Sequences {
    pub(super) fn batch(&self) -> Option<u64> {
        self.batch
    }

    /// Carries out what follows as part of sequence `batch` (a start its probe held, released
    /// later): returns the batch before, to put back.
    pub(super) fn set_batch(&mut self, batch: Option<u64>) -> Option<u64> {
        std::mem::replace(&mut self.batch, batch)
    }

    /// A doc closed: its held stops go with its pictures. Returns the pictures they stopped.
    pub(super) fn drop_doc(&mut self, doc: DocId) -> Vec<u64> {
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.stops)
            .into_iter()
            .partition(|(d, ..)| *d == doc);
        self.stops = rest;
        (mine.into_iter())
            .filter_map(|(.., stop)| match stop {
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
        seq.batch = starts.then(|| {
            seq.next += 1;
            seq.next
        });
        let hold = (actions.iter().zip(pictures))
            .map(|(a, p)| starts && !p && matches!(a, Action::StartVoice { .. }))
            .collect();
        (seq.batch, hold)
    }

    /// After one call's picture actions: its sequence starts now if every picture in it is
    /// open.
    pub(in crate::control) fn end_sequence(&mut self, fx: &mut Effects) {
        if let Some(group) = self.eng.pictures.sequence.batch.take() {
            // The call's sound stops are held with it, as its picture stops are (`hold_stop`).
            let doc = self.doc.id;
            let (stops, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut fx.commands)
                .into_iter()
                .partition(|(_, c)| matches!(c, CommandKind::StopVoice { .. }));
            fx.commands = rest;
            let held = (stops.into_iter()).map(|(at, c)| (doc, group, HeldStop::Sound(at, c)));
            self.eng.pictures.sequence.stops.extend(held);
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
            let Some(w) = l
                .wait
                .filter(|w| l.doc == doc && w.group == Some(group) && !w.paused)
            else {
                continue;
            };
            if !(l.opened || l.held_back || !opens) {
                return false;
            }
            members.push((*id, w, l.cue, l.run));
        }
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
            self.play_from(cue, run, (w.at, w.offset), w.from, on, w.devamp, fx);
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

    /// Holds `stop` with the sequence of the call being carried out, if there is one: `false`
    /// when there is none, to send it now.
    pub(super) fn hold_stop(&mut self, stop: &ToStage) -> bool {
        let doc = self.doc.id;
        let seq = &mut self.eng.pictures.sequence;
        let Some(group) = seq.batch else {
            return false;
        };
        seq.stops
            .push((doc, group, HeldStop::Picture(stop.clone())));
        true
    }

    /// Sends the stops held with `group`, each `shift` after its dated sample, after the
    /// sequence's plays: a picture's (a cut, where its action ends anyway, stays) and a sound's
    /// (never before now).
    fn send_stops(&mut self, group: u64, shift: SampleTime, fx: &mut Effects) {
        let now = self.now();
        let held = std::mem::take(&mut self.eng.pictures.sequence.stops);
        let (mine, rest): (Vec<_>, Vec<_>) = (held.into_iter()).partition(|(_, g, _)| *g == group);
        self.eng.pictures.sequence.stops = rest;
        for (_, _, stop) in mine {
            match stop {
                HeldStop::Picture(mut stop) => {
                    if let ToStage::Stop { picture, at, .. } = &mut stop {
                        *at = at.saturating_add(shift);
                        // A new stage host is sent it as it went.
                        if let Some(l) = self.eng.pictures.live.get_mut(picture) {
                            l.stop = Some(stop.clone());
                        }
                    }
                    self.eng.picture(stop);
                }
                HeldStop::Sound(at, command) => {
                    fx.commands
                        .push((at.saturating_add(shift).max(now), command));
                }
            }
        }
    }

    /// Each tick: a sequence whose pictures have all gone (stopped, failed, or paused) lets its
    /// held sounds and stops go.
    pub(super) fn start_lone_sounds(&mut self, fx: &mut Effects) {
        let doc = self.doc.id;
        let mut groups = self.doc.voices.gated_groups();
        let stops = &self.eng.pictures.sequence.stops;
        groups.extend(
            (stops.iter())
                .filter(|(d, ..)| *d == doc)
                .map(|(_, g, _)| *g),
        );
        groups.sort_unstable();
        groups.dedup();
        for group in groups {
            let waits = (self.eng.pictures.live.values()).any(|l| {
                l.doc == doc && l.wait.is_some_and(|w| w.group == Some(group) && !w.paused)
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
    pub(in crate::control) fn release_held_stops(&mut self, panic_end: Option<SampleTime>) {
        let doc = self.doc.id;
        let now = self.now();
        let held = std::mem::take(&mut self.eng.pictures.sequence.stops);
        let (mine, rest): (Vec<_>, Vec<_>) = (held.into_iter()).partition(|(d, ..)| *d == doc);
        self.eng.pictures.sequence.stops = rest;
        let mut commands = Vec::new();
        for (.., stop) in mine {
            match stop {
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
                    if let Some(l) = self.eng.pictures.live.get_mut(&picture) {
                        l.stop = Some(stop.clone());
                    }
                    self.eng.picture(stop);
                }
                HeldStop::Picture(other) => self.eng.picture(other),
                HeldStop::Sound(..) if panic_end.is_some() => {}
                HeldStop::Sound(at, command) => commands.push((at.max(now), command)),
            }
        }
        if !commands.is_empty() {
            self.send_commands(commands);
        }
    }

    /// Lets the sounds held with `group` start, each `shift` after its dated sample.
    fn open_sounds(&mut self, group: u64, shift: SampleTime, fx: &mut Effects) {
        let now = self.now();
        let floor = self.stop_floor();
        let mut env = Env {
            doc: self.doc.id,
            ws: self.doc.model.ws(),
            media: &self.doc.media,
            streamer: &mut self.eng.streamer,
            patches: &self.eng.patches,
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
