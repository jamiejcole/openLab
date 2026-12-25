// SPDX-License-Identifier: GPL-3.0-or-later

//! A stop is heard before its turn: what it is for and sounds is hushed in the mixers
//! ([`CommandKind::HushVoice`]), and nothing else changes. After its turn what is left of that is heard
//! again.

use openlab_core::protocol::RequestId;

use super::*;

/// How a stop sounds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hush {
    /// At once, effects ringing on.
    Ring,
    /// Over its own fade, or a panic's.
    Fade(Fade),
    Cut,
}

/// Whose hush it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HushId {
    /// Of the stops of the whole show that wait, together.
    Show,
    /// Of the stops of cues in one message in line.
    Message(u64),
    /// Of one that waits at the OSC listener.
    Osc(RequestId),
}

/// The runs that are hushed.
#[derive(Default)]
pub(super) struct HushedRuns {
    by: BTreeMap<HushId, BTreeSet<RunId>>,
    /// How many hushes each is in.
    runs: BTreeMap<RunId, usize>,
}

impl HushedRuns {
    fn add(&mut self, id: HushId, run: RunId) {
        if self.by.entry(id).or_default().insert(run) {
            *self.runs.entry(run).or_default() += 1;
        }
    }

    pub(super) fn contains(&self, run: RunId) -> bool {
        self.runs.contains_key(&run)
    }

    /// Ends hush `id`, and returns the runs no other has.
    fn end(&mut self, id: HushId) -> BTreeSet<RunId> {
        let mut runs = self.by.remove(&id).unwrap_or_default();
        runs.retain(|run| {
            let Some(count) = self.runs.get_mut(run) else {
                return false;
            };
            *count = count.saturating_sub(1);
            let over = *count == 0;
            if over {
                self.runs.remove(run);
            }
            over
        });
        runs
    }
}

/// What was hushed of a voice in its mixer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Hushed {
    #[default]
    No,
    /// All but its effects.
    Rings,
    /// It is fading out.
    Falls,
    Gone,
}

impl Voices {
    /// Hushes every voice of the cues `of` in a mixer as `how` says. A run that has started, one of
    /// `pictures` (runs whose picture has) among them, is not heard through a voice it gets later
    /// either (its start was held, or it is moved): until [`Self::hush_over`].
    pub fn hush(
        &mut self,
        id: HushId,
        of: impl Fn(CueId) -> bool,
        how: Hush,
        pictures: &[RunId],
        (now, floor): (SampleTime, Option<SampleTime>),
        is_timecode: impl Fn(CueId) -> bool,
    ) -> Vec<(SampleTime, CommandKind)> {
        let started = (self.recs.values()).filter(|r| match r.phase {
            Phase::Waiting { start, .. } => start.is_some(),
            Phase::Playing | Phase::Ended => true,
        });
        let started = started.filter(|r| of(r.cue)).map(|r| r.run);
        for run in pictures.iter().copied().chain(started) {
            self.hushed.add(id, run);
        }
        // What only rings is of a run that is over: noted for [`Self::hush_over`].
        for ring in self.rings.values().filter(|r| of(r.cue)) {
            self.hushed.add(id, ring.run);
        }
        let playing = (self.recs.iter_mut())
            .filter(|(_, r)| matches!(r.phase, Phase::Playing))
            .map(|(id, r)| (*id, r.cue, false, &mut r.hushed));
        let ringing = (self.rings.iter_mut()).map(|(id, r)| (*id, r.cue, true, &mut r.hushed));
        let mut sent = Vec::new();
        let sounding = playing.chain(ringing).filter(|(_, cue, ..)| of(*cue));
        for (voice, cue, rings, hushed) in sounding {
            let to = match (how, *hushed) {
                (Hush::Ring, Hushed::No) if rings => continue,
                (Hush::Ring, Hushed::No) => Hushed::Rings,
                // What a panic is fading out does not ring.
                (Hush::Ring, Hushed::Falls) => Hushed::Gone,
                (Hush::Fade(_), Hushed::No | Hushed::Rings) => Hushed::Falls,
                (Hush::Cut, Hushed::No | Hushed::Rings | Hushed::Falls) => Hushed::Gone,
                _ => continue,
            };
            *hushed = to;
            let fade = match how {
                // A fade would send damaged timecode.
                Hush::Fade(fade) if !is_timecode(cue) => fade,
                _ => Fade::NONE,
            };
            let ring = to == Hushed::Rings;
            sent.push((voice, CommandKind::HushVoice { voice, fade, ring }));
        }
        sent.sort_by_key(|(voice, _)| voice.0);
        (sent.into_iter())
            .map(|(voice, command)| (self.stop_date(voice, now, floor), command))
            .collect()
    }

    /// The stop has had its turn: what starts from now on is heard. Returns the runs that no other stop
    /// keeps hushed.
    pub fn hush_over(&mut self, id: HushId) -> BTreeSet<RunId> {
        self.hushed.end(id)
    }

    /// What brings back the voices of `runs`, whose hush is over. One the stop has ended, or is fading
    /// out, stays silent in the mixer.
    pub fn unhush(
        &mut self,
        runs: &BTreeSet<RunId>,
        (now, floor): (SampleTime, Option<SampleTime>),
    ) -> Vec<(SampleTime, CommandKind)> {
        let voices = (self.recs.iter_mut()).map(|(id, r)| (*id, r.run, &mut r.hushed));
        let rings = (self.rings.iter_mut()).map(|(id, r)| (*id, r.run, &mut r.hushed));
        let mut back = Vec::new();
        for (voice, run, hushed) in voices.chain(rings) {
            if runs.contains(&run) && std::mem::take(hushed) != Hushed::No {
                back.push(voice);
            }
        }
        back.sort_by_key(|voice| voice.0);
        (back.into_iter())
            .map(|voice| {
                let at = self.stop_date(voice, now, floor);
                (at, CommandKind::UnhushVoice { voice })
            })
            .collect()
    }

    pub fn is_hushed(&self, run: RunId) -> bool {
        self.hushed.contains(run)
    }

    /// A run that goes on under another id is as hushed as it was.
    pub fn follow_hush(&mut self, action: &Action) {
        if let Action::SeekVoice { run, from, .. }
        | Action::RelocateVoice { run, from, .. }
        | Action::ResumeVoice {
            run, paused: from, ..
        } = action
            && self.hushed.contains(*from)
        {
            let of: Vec<_> = (self.hushed.by.iter())
                .filter(|(_, runs)| runs.contains(from))
                .map(|(id, _)| *id)
                .collect();
            for id in of {
                self.hushed.add(id, *run);
            }
        }
    }
}
