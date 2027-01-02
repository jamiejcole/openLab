// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

impl Voices {
    /// Runs whose voice is on a device: started in a mixer, or started and waiting for their
    /// file's probe, for which `on(voice, cue, in_mixer)` holds. Loaded runs are not (a load
    /// only prepares a stream).
    pub fn on_device_where(
        &self,
        on: impl Fn(VoiceId, CueId, bool) -> bool,
    ) -> Vec<(CueId, RunId)> {
        let mut v: Vec<(CueId, RunId)> = self
            .recs
            .iter()
            .filter(|(id, r)| match r.phase {
                // A voice a seek moved from stands for no run.
                Phase::Playing if r.retired => false,
                Phase::Playing => on(**id, r.cue, true),
                Phase::Waiting { start: Some(_), .. } => on(**id, r.cue, false),
                _ => false,
            })
            .map(|(_, r)| (r.cue, r.run))
            .collect();
        v.sort();
        v
    }

    /// The input a live voice (a Mic cue's) taps: its stream, first channel and channels.
    pub fn live_tap(&self, voice: VoiceId) -> Option<(&openlab_audio::InputTaps, u16, u16)> {
        let r = self.recs.get(&voice)?;
        match &r.source.as_ref()?.media {
            openlab_audio::Media::Live(spec) => Some((&spec.taps, spec.first, spec.channels)),
            _ => None,
        }
    }

    /// Show voices in a mixer that stand for their run (playing, paused or stopping; not one a
    /// seek or a move to another device is replacing), sorted: those whose cue's patch now
    /// plays on another device move there (`Input::DeviceMoved`).
    pub fn sounding(&self) -> Vec<(VoiceId, CueId, RunId)> {
        let mut v: Vec<(VoiceId, CueId, RunId)> = self
            .recs
            .iter()
            .filter(|(_, r)| r.is_sounding())
            .map(|(id, r)| (*id, r.cue, r.run))
            .collect();
        v.sort_by_key(|(id, ..)| id.0);
        v
    }

    /// Whether [`Self::sounding`] has any.
    pub fn any_sounding(&self) -> bool {
        self.recs.values().any(VoiceRec::is_sounding)
    }

    /// Whether a move to another device given up earlier is due to be tried again (clears each
    /// one due): the control loop then follows the patches' devices again.
    pub fn take_due_moves(&mut self, now: SampleTime) -> bool {
        let mut due = false;
        for r in self.recs.values_mut() {
            if r.retry_at.is_some_and(|t| now >= t) {
                r.retry_at = None;
                due = true;
            }
        }
        due
    }

    /// Mixer patch slots a voice in the mixer may still play through (started, paused or
    /// stopping; previews and orphans included): a slot is reused only once none does.
    pub fn slots_in_use(&self) -> BTreeSet<u16> {
        self.recs
            .values()
            .filter(|r| matches!(r.phase, Phase::Playing))
            .flat_map(|r| r.slot.iter().chain(&r.former).copied())
            .chain(self.rings.values().flat_map(|r| r.slots.iter().copied()))
            .collect()
    }

    /// Moves every show voice whose cue now names another patch onto that patch's mixer slot,
    /// crossfading (`MoveVoice`; #293). Outputs the voice was
    /// started without (beyond the outputs of the patch it started on) that the new patch has
    /// get their levels first, with their crosspoints: the model's, except a level a Fade cue
    /// has set, which the voice already has (the fade's ramps reached it). A voice whose new
    /// patch has no slot (none free) stays where it is; a later sync moves it once it has one.
    /// Previews keep the patch they started on, as they keep their levels.
    pub fn follow_patches(
        &mut self,
        doc: super::super::DocId,
        ws: &Workspace,
        patches: &Patches,
        engine: &CueEngine,
        now: SampleTime,
    ) -> Vec<(SampleTime, CommandKind)> {
        let mut commands = Vec::new();
        for (&id, r) in &mut self.recs {
            if r.preview || r.retired || !matches!(r.phase, Phase::Playing) {
                continue;
            }
            let Some((patch, levels)) = ws
                .find_cue(r.cue)
                .and_then(|c| Some((outlet_patch(&c.kind, r.outlet)?, c.kind.levels()?)))
            else {
                continue;
            };
            if r.patch == Some(patch) {
                continue;
            }
            let Some(slot) = patches.mixer_patch(doc, patch) else {
                continue;
            };
            // A voice stays in its device's mixer: one whose new patch plays on another device
            // is replaced by a voice there (`DocCx::follow_devices`), not moved.
            if r.slot.and_then(|s| patches.slot_output(s)) != patches.slot_output(slot) {
                continue;
            }
            // Not before the voice's own (re)start, which may still be queued in the mixer.
            let at = now.max(r.began());
            let outputs = patches.outputs(doc, patch);
            if outputs > r.levelled {
                let ramps = if self.auditions {
                    engine.audition_fade_ramps(r.cue, at)
                } else {
                    engine.fade_ramps(r.cue, at)
                };
                let faded: BTreeSet<LevelParam> = ramps.iter().map(|l| l.param).collect();
                let new = r.levelled..outputs;
                let mut give = |param: LevelParam, gain: f32| {
                    if gain != 0.0
                        && !faded.contains(&param)
                        && let Some(target) = target(param)
                    {
                        let fade = Fade::NONE;
                        commands.push((
                            at,
                            CommandKind::Ramp {
                                voice: id,
                                target,
                                gain,
                                fade,
                            },
                        ));
                    }
                };
                for (o, out) in levels.outputs.iter().enumerate() {
                    if new.contains(&o) && !out.mute {
                        let o = u32::try_from(o).unwrap_or(u32::MAX);
                        give(LevelParam::Output(o), db_to_gain(out.db));
                    }
                }
                for xp in &levels.crosspoints {
                    let output = usize::try_from(xp.output).unwrap_or(usize::MAX);
                    if new.contains(&output) && !xp.mute {
                        let param = LevelParam::Crosspoint {
                            input: xp.input,
                            output: xp.output,
                        };
                        give(param, db_to_gain(xp.db));
                    }
                }
                r.levelled = outputs;
            }
            if let Some(old) = r.slot.filter(|&s| s != slot)
                && !r.former.contains(&old)
            {
                r.former.push(old);
            }
            r.slot = Some(slot);
            r.patch = Some(patch);
            r.moves = r.moves.wrapping_add(1);
            commands.push((
                at,
                CommandKind::MoveVoice {
                    voice: id,
                    patch: slot,
                },
            ));
        }
        commands
    }

    /// The patch voice `voice` plays through and the outputs it was given, for an audition's
    /// voice: `None` for one that goes nowhere.
    pub fn plays_through(&self, voice: VoiceId, ws: &Workspace) -> Option<PatchId> {
        let r = self.recs.get(&voice)?;
        outlet_patch(&ws.find_cue(r.cue)?.kind, r.outlet)
    }

    /// Outputs the patch of voice `voice` has (its meter's width).
    pub fn width_of(&self, voice: VoiceId) -> usize {
        let ring = self.rings.get(&voice).map(|r| r.levelled);
        (self.recs.get(&voice).map(|r| r.levelled).or(ring)).unwrap_or(0)
    }

    /// Whether mixer slot `slot` is where the sound of voice `voice` goes, asked of the slot's
    /// owner rather than of the lookup that put it there: checked before an audition's voice
    /// reaches the mixer.
    pub fn belongs_on(
        &self,
        voice: VoiceId,
        slot: u16,
        doc: super::super::DocId,
        ws: &Workspace,
        patches: &Patches,
    ) -> bool {
        let Some(r) = self.recs.get(&voice) else {
            return false;
        };
        match r.outlet {
            AuditionOutput::None => patches.silent() == slot,
            AuditionOutput::Patch(patch) => patches.owner(slot) == Some((doc, patch)),
            AuditionOutput::Unchanged => {
                let own = ws.find_cue(r.cue).and_then(|c| c.kind.sound_patch());
                own.is_some() && patches.owner(slot) == own.map(|patch| (doc, patch))
            }
        }
    }

    /// Lets go of voice `voice`, which must not play: its run, to fail.
    pub fn refuse(&mut self, voice: VoiceId) -> Option<(CueId, RunId)> {
        self.remove(voice).map(|r| (r.cue, r.run))
    }

    /// Whether run `run` has a record: a load it is started from, a voice.
    pub fn holds(&self, run: RunId) -> bool {
        self.by_run.contains_key(&run)
    }

    /// The auditions' records that can no longer go where they are bound: a voice in the mixer
    /// on a slot `handed` to another patch since, or no patch's any more, one that only rings
    /// there too, and any whose patch has no slot.
    pub fn displaced(
        &self,
        handed: &[u16],
        doc: super::super::DocId,
        ws: &Workspace,
        patches: &Patches,
    ) -> Vec<VoiceId> {
        let gone = |slot: &u16| {
            *slot != patches.silent() && (handed.contains(slot) || patches.owner(*slot).is_none())
        };
        let mut v: Vec<VoiceId> = (self.recs.iter())
            .filter(|(_, r)| {
                let playing = matches!(r.phase, Phase::Playing);
                (playing && r.slot.iter().chain(&r.former).any(gone))
                    || (ws.find_cue(r.cue))
                        .is_some_and(|c| place(patches, doc, &c.kind, r.outlet).is_none())
            })
            .map(|(id, _)| *id)
            .collect();
        let ringing = self.rings.iter().filter(|(_, r)| r.slots.iter().any(gone));
        v.extend(ringing.map(|(id, _)| *id));
        v.sort_by_key(|id| id.0);
        v
    }

    /// The hard stop of voice `id` on `now`, however it stands: not before its start or latest
    /// resume, and under the id it had before that resume too, which the mixer may still know it
    /// by. Nothing for one not in the mixer.
    pub fn cut(
        &self,
        id: VoiceId,
        now: SampleTime,
        floor: Option<SampleTime>,
    ) -> Vec<(SampleTime, CommandKind)> {
        if self.rings.contains_key(&id) {
            let (at, fade) = (self.stop_date(id, now, floor), Fade::NONE);
            return vec![(at, CommandKind::StopVoice { voice: id, fade })];
        }
        let Some(r) = (self.recs.get(&id)).filter(|r| matches!(r.phase, Phase::Playing)) else {
            return Vec::new();
        };
        let at = self.stop_date(id, now, floor);
        let fade = Fade::NONE;
        (std::iter::once(id).chain(r.prev_id))
            .map(|voice| (at, CommandKind::StopVoice { voice, fade }))
            .collect()
    }

    /// Every record's id, and those of the voices that only ring.
    pub fn ids(&self) -> Vec<VoiceId> {
        self.recs.keys().chain(self.rings.keys()).copied().collect()
    }

    /// Every voice started in the mixer (previews included), and every one that only rings.
    pub fn playing_ids(&self) -> Vec<VoiceId> {
        let mut v: Vec<VoiceId> = self
            .recs
            .iter()
            .filter(|(_, r)| matches!(r.phase, Phase::Playing))
            .map(|(id, _)| *id)
            .chain(self.rings.keys().copied())
            .collect();
        v.sort_by_key(|id| id.0);
        v
    }

    /// Show voices in the mixer (not stopped by a command already), those that only ring too, for
    /// which `orphan(cue, run)` holds, `run` being the run each sounds for; and whether its own
    /// sound still plays.
    pub fn orphans(&self, orphan: impl Fn(CueId, RunId) -> bool) -> Vec<(VoiceId, RunId, bool)> {
        let playing = self
            .recs
            .iter()
            .filter(|(_, r)| matches!(r.phase, Phase::Playing) && !r.preview)
            .map(|(id, r)| {
                (
                    *id,
                    r.cue,
                    self.trails.get(id).copied().unwrap_or(r.run),
                    true,
                )
            });
        let ringing = self.rings.iter().filter(|(_, r)| !r.preview);
        playing
            .chain(ringing.map(|(id, r)| (*id, r.cue, r.run, false)))
            .filter(|&(_, cue, run, _)| orphan(cue, run))
            .map(|(id, _, run, plays)| (id, run, plays))
            .collect()
    }

    /// Fails starts that have waited for their file's probe since before `now - limit`: the
    /// cue goes broken instead of showing as running without a sound.
    pub fn expire_held(&mut self, now: SampleTime, limit: SampleTime, fx: &mut Effects) {
        let expired: Vec<VoiceId> = self
            .recs
            .iter()
            .filter(|(_, r)| r.held.is_some_and(|t| now >= t.saturating_add(limit)))
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            self.fade_replaced(id, now, true, None, fx);
            if let Some(r) = self.remove(id) {
                // A held start never reached the mixer: nothing played.
                fx.feedback.push(Input::StartFailed {
                    cue: r.cue,
                    run: r.run,
                    reason: BrokenReason::StreamFailed,
                });
                fx.notices.push((
                    "probe_timeout",
                    "a cue's audio file could not be read in time; the cue did not play".to_owned(),
                    Some(r.cue),
                ));
            }
        }
    }

    /// Show cues playing on rendered sample `t`: position in the action, frames left, and the
    /// frame of the media file the voice is at (its slices, loops and devamps applied; `None`
    /// without a slice table). A seek waiting for its stream (or for the resume) already stands
    /// at its point: the play line moves when the operator clicks, not when the sound does.
    pub fn progress(&self, t: SampleTime) -> Vec<(CueId, u64, Option<u64>, Option<u64>)> {
        self.progress_of(t, false)
    }

    /// The same for each preview playing or paused: a previewed cue counts as a play does (a
    /// preview starts the cue through its normal outputs) and draws its play line.
    pub fn preview_progress(&self, t: SampleTime) -> Vec<(CueId, u64, Option<u64>, Option<u64>)> {
        self.progress_of(t, true)
    }

    fn progress_of(
        &self,
        t: SampleTime,
        preview: bool,
    ) -> Vec<(CueId, u64, Option<u64>, Option<u64>)> {
        let mut v: Vec<(CueId, u64, Option<u64>, Option<u64>)> = self
            .recs
            .values()
            .filter(|r| r.preview == preview && !r.retired)
            .filter_map(|r| {
                // A move to another device waiting for its swap: the sound is still the old
                // voice's, and its time runs on.
                if r.relocated
                    && let Some(old) = r.replaces.and_then(|o| self.recs.get(&o))
                    && let Some(pos) = old.position(t)
                {
                    let left = old
                        .total
                        .map(|total| old.offset.saturating_add(total).saturating_sub(pos));
                    let elapsed = old.shown.saturating_add(pos.saturating_sub(old.offset));
                    return Some((r.cue, elapsed, left, old.file_frame(pos)));
                }
                if let Phase::Waiting {
                    prepared: Some(p),
                    start: Some(_),
                    ..
                } = &r.phase
                    && r.moved
                {
                    let scale = p.scale;
                    let at =
                        (p.table.first()).map(|s| in_file(scale.master(s.start), Some(p.speed)));
                    return Some((r.cue, r.shown, p.total, at));
                }
                // Moved to a time (`rest` is then in master frames), its stream not made yet, or
                // with nothing left to play there.
                if let Phase::Waiting {
                    prepared: None,
                    start: Some(_),
                    ..
                } = &r.phase
                    && r.moved
                    && !r.relocated
                    && let Some((table, _)) = &r.rest
                {
                    let at = (table.first()).map(|s| in_file(s.start, r.speed));
                    return Some((r.cue, r.shown, total_frames(table), at));
                }
                let pos = r.position(t)?;
                let left = r
                    .total
                    .map(|total| r.offset.saturating_add(total).saturating_sub(pos));
                // Elapsed counts from where its start stands in the action (a seek's point).
                let elapsed = r.shown.saturating_add(pos.saturating_sub(r.offset));
                Some((r.cue, elapsed, left, r.file_frame(pos)))
            })
            .collect();
        v.sort_by_key(|(c, _, _, _)| *c);
        v
    }

    /// The show voices loaded and not started, each with the frame of its media file (master rate)
    /// it will start at: a loaded cue's position line (a Load cue's time, or a click in the
    /// timeline). A voice whose stream is not ready yet has none.
    pub fn loaded_at(&self) -> Vec<(CueId, u64)> {
        let mut v: Vec<(CueId, u64)> = self
            .recs
            .values()
            .filter(|r| !r.preview && !r.retired)
            .filter_map(|r| match &r.phase {
                Phase::Waiting {
                    prepared: Some(p),
                    start: None,
                    ..
                } => p
                    .table
                    .first()
                    .map(|s| (r.cue, in_file(p.scale.master(s.start), Some(p.speed)))),
                _ => None,
            })
            .collect();
        v.sort_by_key(|(c, _)| *c);
        v
    }

    /// Every voice is gone and nothing is held for one: a stopped show leaks nothing.
    pub fn is_idle(&self) -> bool {
        self.recs.is_empty()
            && self.by_run.is_empty()
            && self.aliases.is_empty()
            && self.unmetered.is_empty()
            && self.rings.is_empty()
            && self.left.is_empty()
    }

    /// Forgets every voice, alias and prime (a new workspace replaces the engine they belong
    /// to). The mixer is stopped separately; its late events find no record and are ignored. Ids
    /// are never reused, so they cannot be taken for the new workspace's voices.
    pub fn forget_all(&mut self) {
        self.recs.clear();
        self.seek_gate.clear();
        self.by_run.clear();
        self.aliases.clear();
        self.primes.clear();
        self.gone.clear();
        self.unmetered.clear();
        self.trails.clear();
        self.outgoing.clear();
        self.rings.clear();
        self.left.clear();
    }

    /// `ids` were cut by the loss of their device: no meter read reports them again, under
    /// their own id or the one they had before a resume re-keyed them.
    pub fn unmeter(&mut self, ids: &[VoiceId]) {
        for id in ids {
            self.unmetered.insert(*id);
            if let Some(prev) = self.recs.get(id).and_then(|r| r.prev_id) {
                self.unmetered.insert(prev);
            }
        }
    }

    /// Whether a meter entry under `id` is one a lost device cut ([`Self::unmeter`]).
    pub fn is_unmetered(&self, id: VoiceId) -> bool {
        self.unmetered.contains(&id)
            || self
                .aliases
                .get(&id)
                .is_some_and(|(cur, _)| self.unmetered.contains(cur))
    }

    /// Ids that left since the last voice-meter read: the next read reports them once more.
    pub fn gone_ids(&self) -> Vec<VoiceId> {
        self.gone.iter().map(|(id, _)| *id).collect()
    }

    /// Right after a meter read took the `gone` entries: an id no record or alias names any
    /// more can never be reported again, so it is forgotten.
    pub fn forget_unmetered(&mut self) {
        let mut ids = std::mem::take(&mut self.unmetered);
        ids.retain(|id| self.knows(*id));
        self.unmetered = ids;
    }

    /// Lets go of every primed stream (a panic, shutdown).
    pub fn clear_primes(&mut self) {
        self.primes.clear();
    }

    pub fn has_playing(&self) -> bool {
        !self.rings.is_empty()
            || self
                .recs
                .values()
                .any(|r| matches!(r.phase, Phase::Playing))
    }

    /// Stream handles of playing voices, with the frames each voice will have read by the
    /// rendered sample `until` gives for it (offline settling), in its stream's frames (its
    /// device's rate), rounded up.
    /// A voice its lost device cut is left out: stopped on that device's first sample back, it
    /// reads nothing more, and its disk worker cannot write ahead while nothing reads.
    pub fn stream_needs(
        &self,
        until: impl Fn(VoiceId) -> SampleTime,
    ) -> impl Iterator<Item = (&StreamHandle, u64)> {
        self.recs.iter().filter_map(move |(&id, r)| {
            if self.is_unmetered(id) {
                return None;
            }
            let h = r.stream.as_ref()?;
            // What it missed in underruns it reads later, what it slipped on sooner.
            let played = r
                .position(until(id))?
                .saturating_sub(r.offset)
                .saturating_sub(r.late)
                .saturating_add_signed(r.slipped);
            let needed = if r.scale.is_same() {
                played
            } else {
                r.scale.local(played).saturating_add(1)
            };
            Some((h, needed))
        })
    }

    /// Streams prepared but not playing yet (loads and primes).
    pub fn waiting_streams(&self) -> impl Iterator<Item = &StreamHandle> {
        self.recs
            .values()
            .filter_map(|r| match &r.phase {
                Phase::Waiting {
                    prepared: Some(p), ..
                } => Some(&p.stream.handle),
                _ => None,
            })
            .chain(
                (self.recs.values()).filter_map(|r| Some(&r.again.as_ref()?.ready.stream.handle)),
            )
            .chain(self.primes.values().map(|p| &p.ready.stream.handle))
    }
}
