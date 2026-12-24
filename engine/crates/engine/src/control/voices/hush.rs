// SPDX-License-Identifier: GPL-3.0-or-later

//! A stop of the whole show is heard before its turn: what sounds is hushed in the mixers
//! ([`CommandKind::HushVoice`]), and nothing else changes.

use super::*;

/// How a stop of the whole show sounds.
#[derive(Clone, Copy, Debug)]
pub enum Hush {
    /// At once, effects ringing on (Stop All).
    Ring,
    /// Over a panic's fade.
    Fade(Fade),
    Cut,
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
    /// Hushes every voice in a mixer as `how` says. A run that has started, one of `pictures` (runs
    /// whose picture has) among them, is not heard through a voice it gets later either (its start
    /// was held, or it is moved): until [`Self::hush_over`].
    pub fn hush(
        &mut self,
        how: Hush,
        pictures: &[RunId],
        (now, floor): (SampleTime, Option<SampleTime>),
        is_timecode: impl Fn(CueId) -> bool,
    ) -> Vec<(SampleTime, CommandKind)> {
        self.hushed.extend(pictures);
        let started = (self.recs.values()).filter(|r| match r.phase {
            Phase::Waiting { start, .. } => start.is_some(),
            Phase::Playing | Phase::Ended => true,
        });
        self.hushed.extend(started.map(|r| r.run));
        let playing = (self.recs.iter_mut())
            .filter(|(_, r)| matches!(r.phase, Phase::Playing))
            .map(|(id, r)| (*id, r.cue, false, &mut r.hushed));
        let ringing = (self.rings.iter_mut()).map(|(id, r)| (*id, r.cue, true, &mut r.hushed));
        let mut sent = Vec::new();
        for (voice, cue, rings, hushed) in playing.chain(ringing) {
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

    /// The stop has had its turn: what starts from now on is heard.
    pub fn hush_over(&mut self) {
        self.hushed.clear();
    }

    pub fn is_hushed(&self, run: RunId) -> bool {
        self.hushed.contains(&run)
    }

    /// A run that goes on under another id is as hushed as it was.
    pub fn follow_hush(&mut self, action: &Action) {
        if self.hushed.is_empty() {
            return;
        }
        if let Action::SeekVoice { run, from, .. }
        | Action::RelocateVoice { run, from, .. }
        | Action::ResumeVoice {
            run, paused: from, ..
        } = action
            && self.hushed.contains(from)
        {
            self.hushed.insert(*run);
        }
    }
}
