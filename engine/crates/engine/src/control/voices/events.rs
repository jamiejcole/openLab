// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

impl Voices {
    /// Turns one mixer event into feedback. `held`: as [`Self::finished`].
    pub fn event(&mut self, e: Event, held: Held<'_>, fx: &mut Effects) {
        match e {
            Event::VoiceFinished { voice, at, reason } => {
                self.finished(voice, at, reason, held, fx);
            }
            Event::VoiceRejected { voice, at, .. } => {
                let Some((id, _)) = self.resolve(voice) else {
                    return;
                };
                let Some(r) = self.remove(id) else { return };
                // A refused start: the voice never played. Decided by the id the mixer
                // refused, not by whether a resume was sent since (a start refused while a
                // pause and resume were on their way is still a start that never played).
                fx.feedback.push(failure(
                    r.cue,
                    r.run,
                    BrokenReason::VoiceRejected,
                    r.start_id == Some(voice),
                ));
                // A refused resume leaves the voice paused under its old id: let it go.
                if voice == id
                    && let Some(old) = r.prev_id
                {
                    fx.commands.push((
                        at,
                        CommandKind::StopVoice {
                            voice: old,
                            fade: Fade::NONE,
                        },
                    ));
                }
            }
            Event::DevampScheduled { voice, at } => {
                if self.moved_devamp_answer(voice, Some(at), fx) {
                    return;
                }
                if let Some((cue, run)) = self.name(voice) {
                    fx.feedback.push(Input::DevampScheduled { cue, run, at });
                    // The voice's end is known again: where it leaves the loop plus what
                    // follows (nothing for a devamp stop).
                    if let Some(r) = self.recs.get_mut(&voice) {
                        r.note_devamp_cut(at);
                    }
                    if let Some(r) = self.recs.get(&voice)
                        && !r.preview
                        && let Some(frames) = r.length_after_devamp(at)
                    {
                        fx.feedback.push(Input::ActionLength { cue, run, frames });
                    }
                }
            }
            Event::DevampIgnored { voice, .. } => {
                // It leaves nothing: what it left before, it left to go on.
                if let Some((id, _)) = self.resolve(voice)
                    && let Some(r) = self.recs.get_mut(&id)
                {
                    r.devamp_stop = false;
                }
                if self.moved_devamp_answer(voice, None, fx) {
                    return;
                }
                if let Some((cue, run)) = self.name(voice) {
                    fx.feedback.push(Input::DevampIgnored { cue, run });
                }
            }
            Event::Underrun { voice, .. } => {
                // A starved voice does not skip what it missed: it ends
                // later than planned by the underrun, while the cue engine keeps the planned end.
                // A live input's voice runs dry when its input's clock runs slower than the
                // output's: a gap of a block, which the input's own counts log; the disk had no
                // part in it.
                let live = self
                    .resolve(voice)
                    .and_then(|(id, _)| self.recs.get(&id))
                    .is_some_and(|r| r.source.as_ref().is_some_and(|s| s.is_live()));
                if let Some(cue) = self.cue_of(voice)
                    && !live
                {
                    fx.notices
                        .push((UNDERRUN, UNDERRUN_TEXT.to_owned(), Some(cue)));
                }
            }
            Event::UnderrunEnded { voice, at, frames } => {
                // It plays on that much later: a move to another device goes on from there.
                if let Some((id, _)) = self.resolve(voice)
                    && let Some(r) = self.recs.get_mut(&id)
                {
                    r.late = r.late.saturating_add(frames);
                }
                if let Some((_, run)) = self.name(voice) {
                    fx.late
                        .push((run, at, i64::try_from(frames).unwrap_or(i64::MAX)));
                }
            }
            Event::MoveEnded { voice, moves, .. } => {
                // Settled after the last move sent: no crossfade plays out of a former slot,
                // so they can be reused. A move sent since is still on its way (the counts
                // differ) and its crossfade will be reported in turn; a lost report keeps
                // them until the voice ends.
                if let Some((id, _)) = self.resolve(voice)
                    && let Some(r) = self.recs.get_mut(&id)
                    && r.moves == moves
                {
                    r.former.clear();
                }
            }
            Event::PendingFull { .. }
            | Event::LoopReached { .. }
            | Event::SliceEnded { .. }
            | Event::StageFaulted { .. } => {}
        }
    }

    /// The answer (`at`: where it leaves its loop; `None`: ignored) to a devamp sent to `voice`
    /// while a move to another device waits to take over its run (`Self::command`): it is the
    /// moved run's. The move is planned again from where `voice` is on its swap with the cut
    /// (nothing left by then: given up, so `voice` keeps the run); a move paused since plays on
    /// from the pause with it. Whether the answer was one; one whose move has gone (stopped,
    /// given up) is `voice`'s own.
    fn moved_devamp_answer(
        &mut self,
        voice: VoiceId,
        at: Option<SampleTime>,
        fx: &mut Effects,
    ) -> bool {
        let Some(o) = self.recs.get_mut(&voice).filter(|o| o.devamps_out > 0) else {
            return false;
        };
        o.devamps_out -= 1;
        if let Some(at) = at {
            o.note_devamp_cut(at);
        }
        let Some(id) = (self.recs.iter())
            .find(|(_, w)| w.moved_from == Some(voice))
            .map(|(&id, _)| id)
        else {
            return false;
        };
        let (Some(o), Some(w)) = (self.recs.get(&voice), self.recs.get(&id)) else {
            return false;
        };
        let (cue, run) = (w.cue, w.run);
        let Some(at) = at else {
            fx.feedback.push(Input::DevampIgnored { cue, run });
            return true;
        };
        fx.feedback.push(Input::DevampScheduled { cue, run, at });
        // The move planned again from where `voice` is on its swap with the cut: the edited
        // plan it follows, if it follows one (its plan is not `voice`'s), else `voice`'s own.
        let swap = match w.phase {
            Phase::Waiting {
                start: Some(swap), ..
            } => Some(swap),
            _ => None,
        };
        let edited = (w.planned.as_deref())
            .filter(|p| o.planned.as_deref() != Some(*p))
            .zip(NonZeroU32::new(o.scale.master_rate()));
        let plan = swap.map(|swap| {
            edited
                .and_then(|(p, master)| replan::replan_to(o, p.clone(), master, swap))
                .or_else(|| move_plan(o, swap))
                .map(|p| p.at_its_rate(o, swap, o.scale))
        });
        // The run's length as `voice` now plays it, in the core's count (the moved run goes on
        // with it), so the end and an auto-follow keep their sample; none while what follows
        // loops for ever. A move to an edited plan tells its own as it starts.
        let replanning = matches!(plan, Some(Some(MovePlan { edited: true, .. })));
        if !replanning && let Some(frames) = o.length_after_devamp(at) {
            fx.feedback.push(Input::ActionLength { cue, run, frames });
        }
        let Some(plan) = plan else {
            return true;
        };
        let counted = w.offset.saturating_add_signed(w.delay);
        let Some(w) = self.recs.get_mut(&id) else {
            return true;
        };
        match plan {
            Some(plan) => {
                // Its stream was made from the plan without the cut: made again.
                if let Phase::Waiting { prepared, .. } = &mut w.phase {
                    *prepared = None;
                }
                w.take_move_plan(plan, counted, fx);
            }
            None => w.nothing_left = true,
        }
        true
    }

    /// The live record an id (current or alias) belongs to, and whether it is the current id.
    fn resolve(&self, voice: VoiceId) -> Option<(VoiceId, bool)> {
        if self.recs.contains_key(&voice) {
            return Some((voice, true));
        }
        self.aliases.get(&voice).map(|&(cur, _)| (cur, false))
    }

    /// The cue and run an id stood for (an alias keeps its old run, so its feedback is stale).
    fn name(&self, voice: VoiceId) -> Option<(CueId, RunId)> {
        if let Some(r) = self.recs.get(&voice) {
            return Some((r.cue, r.run));
        }
        let &(cur, run) = self.aliases.get(&voice)?;
        self.recs.get(&cur).map(|r| (r.cue, run))
    }

    /// A voice the mixer no longer has. `held`: whether the cue engine still holds that run of
    /// that cue; only then can the resume follow that an ended paused voice's record waits for.
    pub(super) fn finished(
        &mut self,
        voice: VoiceId,
        at: SampleTime,
        reason: FinishReason,
        held: Held<'_>,
        fx: &mut Effects,
    ) {
        let Some((id, current)) = self.resolve(voice) else {
            return;
        };
        let Some(r) = self.recs.get_mut(&id) else {
            return;
        };
        let (cue, run) = (r.cue, r.run);
        // What its effects still hold rings on, whoever's its run is now.
        if reason != FinishReason::Faulted {
            self.begin_ring(voice, id);
        }
        let Some(r) = self.recs.get_mut(&id) else {
            return;
        };
        // A voice a seek moved from: its run is the moved voice's now, so how it ended is no
        // one's concern.
        if r.retired {
            self.remove(id);
            return;
        }
        Self::ended_waiting(r, reason, fx);
        // The mixer dropped the voice because its render kept panicking: the cue breaks, also
        // when a resume that re-keyed it is still on its way.
        let faulted = reason == FinishReason::Faulted;
        // A playing voice whose stream failed ends here, having played out what its stream
        // read before failing: its run fails now. The file is probed again once per failure
        // (`poll_streams` asks when it sees one first, before the end or not).
        let errored = r.stream.as_ref().is_some_and(|h| h.error().is_some());
        let asked = r.stream_failed || r.stream_probed;
        if first_seen_at_end(reason, asked, errored)
            && let Some(m) = r.media.clone()
        {
            fx.reprobe.push(m);
        }
        // A live input's stream ends only when its input went: its run fails as on a lost
        // device, never ending as if played out.
        let input_gone =
            reason == FinishReason::EndOfStream && r.source.as_ref().is_some_and(|s| s.is_live());
        let ran_out = reason == FinishReason::EndOfStream && (errored || input_gone);
        let broke = if input_gone {
            BrokenReason::DeviceLost
        } else {
            BrokenReason::StreamFailed
        };
        // Stopped (or ended at its out point) before the damage its stream met played: its cue
        // ends as asked, so the operator is told here, once for the run (unless the cue broke
        // meanwhile, its picture having failed: the tick drops the notice then).
        if errored && !faulted && !ran_out && !r.stream_failed {
            let file = r.media.as_deref().unwrap_or("its file");
            fx.notices.push((
                STREAM_FAILED_AHEAD,
                format!(
                    "the cue's audio file {file} could not be read past a point (it changed or \
                     is damaged); the cue ended before it got there"
                ),
                Some(cue),
            ));
        }
        // Its movie broke it: told here, as nothing else says why (unless its picture failed
        // first: the tick drops the notice then).
        if errored && ran_out && !faulted && !r.stream_failed {
            fx.notices.extend(r.movie_lost());
        }
        if !current && !faulted {
            // The voice ended before the resume that re-keyed it applied, so the mixer ignored
            // the resume: report the end with the fresh run (M2-E (a)), after the resume.
            if let Some(r) = self.remove(id) {
                let at = at.max(r.resumed_at.unwrap_or(at));
                let input = if ran_out {
                    Input::ActionFailed {
                        cue,
                        run,
                        reason: broke,
                    }
                } else {
                    Input::ActionEnded { cue, run, at }
                };
                fx.deferred.push((at, input));
            }
            return;
        }
        let failed = faulted || r.stream_failed || ran_out;
        // Ended after a pending pause: the engine ignores the report (a paused voice cannot
        // end), so keep the record for the resume to report the end afresh. An end on the pause
        // sample left nothing to pause: the engine takes it as the end and resumes
        // nothing, so a record kept for it would stay for the session (and, for a show cue,
        // keep the cue from being primed again). So would one kept for a run the engine has
        // dropped since the pause (its device was lost, and the voice is settled without the
        // mixer's own report of its stop): no resume will name that run again.
        if !failed
            && let Some(p) = r.paused_at
            && at > p
            && reason != FinishReason::Stopped
            && held(cue, run)
        {
            r.phase = Phase::Ended;
            r.stream = None;
            fx.feedback.push(Input::ActionEnded { cue, run, at });
            return;
        }
        let gone = self.remove(id);
        if failed {
            let input = gone.map_or(
                Input::ActionFailed {
                    cue,
                    run,
                    reason: broke,
                },
                |r| r.failure(broke),
            );
            fx.feedback.push(input);
            if faulted {
                fx.notices.push((
                    "audio_fault",
                    "a cue's audio kept failing while it played and was stopped".to_owned(),
                    Some(cue),
                ));
            }
        } else {
            fx.feedback.push(Input::ActionEnded { cue, run, at });
        }
    }

    /// Ids that left since the last meter read, with their cues. Cleared by the caller's read.
    pub fn take_gone(&mut self) -> Vec<(VoiceId, CueId)> {
        std::mem::take(&mut self.gone)
    }

    /// Whether a mixer event of `voice` could still mean anything here (a live record or an
    /// alias of one): an id this returns false for is never looked up again.
    pub fn knows(&self, voice: VoiceId) -> bool {
        self.resolve(voice).is_some() || self.rings.contains_key(&voice)
    }

    /// The cue a mixer voice id belongs to (current or alias).
    pub fn cue_of(&self, voice: VoiceId) -> Option<CueId> {
        self.resolve(voice)
            .and_then(|(id, _)| self.recs.get(&id))
            .map(|r| r.cue)
            .or_else(|| self.rings.get(&voice).map(|r| r.cue))
    }

    /// Started voices the mixer should be playing, with their start sample.
    pub fn started(&self) -> impl Iterator<Item = (VoiceId, SampleTime)> + '_ {
        self.recs
            .iter()
            .filter(|(_, r)| matches!(r.phase, Phase::Playing))
            .map(|(id, r)| (*id, r.start_at))
    }

    /// A voice the mixer no longer has although no end was reported (its event was dropped):
    /// reported as ended on `at` (or failed, if its stream failed).
    /// A voice no meter read ever listed was never taken by the mixer: its lost report was a
    /// rejection, so it fails (`voice_rejected`) rather than ends. `held`: as [`Self::finished`].
    pub fn lost(&mut self, id: VoiceId, at: SampleTime, held: Held<'_>, fx: &mut Effects) {
        self.drop_ring(id);
        let Some(r) = self.recs.get(&id) else { return };
        if !matches!(r.phase, Phase::Playing) {
            return;
        }
        if r.listed {
            self.finished(id, at, FinishReason::EndOfStream, held, fx);
        } else if let Some(r) = self.remove(id) {
            // Never listed: the mixer never took its start, so it never played.
            fx.feedback.push(Input::StartFailed {
                cue: r.cue,
                run: r.run,
                reason: BrokenReason::VoiceRejected,
            });
        }
    }

    pub fn mark_absent(&mut self, id: VoiceId, absent: bool) -> u8 {
        match self.recs.get_mut(&id) {
            Some(r) if absent => {
                r.absent = r.absent.saturating_add(1);
                r.absent
            }
            Some(r) => {
                r.absent = 0;
                r.listed = true;
                0
            }
            None => 0,
        }
    }

    /// When a stop or pause dated `at` reaches voice `id`: never before the voice's own start,
    /// pause or resume ([`VoiceRec::began`]). The mixers' routing dates every command so
    /// ([`super::super::outputs::Outputs::route`]); what is counted here goes by the same date.
    ///
    /// While the primary device is down (`floor`: the first sample the mixer renders when it is
    /// back), `now` is a block past that sample, so a stop dated `at` would let the voice play
    /// one more block after the outage: it is dated on the floor instead. A voice on another
    /// device plays on meanwhile: its stop is dated `at`, as ever.
    pub fn stop_date(&self, id: VoiceId, at: SampleTime, floor: Option<SampleTime>) -> SampleTime {
        let rec = self.recs.get(&id);
        let on_primary = match rec {
            Some(r) => r.on_primary,
            // One that only rings started long before.
            None => self.rings.get(&id).is_some_and(|ring| ring.on_primary),
        };
        let at = floor.filter(|_| on_primary).map_or(at, |f| at.min(f));
        at.max(rec.map_or(0, VoiceRec::began))
    }

    /// Before the actions of one call are carried out: the cues it pauses are held on one sample,
    /// though one of them has a voice whose start is still ahead. Paused each on its own, that one
    /// would go on ahead of the others after the resume by as much.
    pub fn hold_together<'a>(&mut self, actions: impl Iterator<Item = &'a Action>) {
        let paused = actions.filter_map(|a| match a {
            Action::PauseVoice { run, at, .. } => self.by_run.get(run).map(|id| (*id, *at)),
            _ => None,
        });
        self.hold = paused
            .filter_map(|(id, at)| {
                let began = self.recs.get(&self.sounding_for(id))?.began();
                (began > at).then_some(began)
            })
            .max()
            .unwrap_or(0);
    }

    /// The sample the sound of paused run `run` is held on; none if it is not held by the mixer
    /// (no voice, or one still waiting to start).
    pub fn held_on(&self, run: RunId) -> Option<SampleTime> {
        let id = self.by_run.get(&run)?;
        self.recs.get(id)?.paused_at
    }

    /// See [`Self::hold_together`].
    pub fn hold(&self) -> SampleTime {
        self.hold
    }

    /// The voice that sounds for record `id`: the one it waits to take over from, or its own.
    pub(super) fn sounding_for(&self, id: VoiceId) -> VoiceId {
        (self.recs.get(&id))
            .and_then(|r| r.replaces)
            .filter(|o| self.recs.contains_key(o))
            .unwrap_or(id)
    }

    /// The mixer disabled patch slot `slot` after repeated faults: every voice playing through
    /// it is stopped (no fade; dated no earlier than its own start or resume, so it cannot start
    /// after the stop) and its cue breaks as a faulted voice does ([`Self::finished`]).
    pub fn fail_slot(&mut self, slot: u16, now: SampleTime, fx: &mut Effects) {
        let on: Vec<(VoiceId, Option<VoiceId>, SampleTime)> = self
            .recs
            .iter()
            .filter(|(_, r)| matches!(r.phase, Phase::Playing) && r.slot == Some(slot))
            .map(|(&id, r)| {
                let at = now.max(r.began());
                (id, r.prev_id, at)
            })
            .collect();
        for (id, prev, at) in on {
            // A resume still on its way: the mixer may know the voice by its old id.
            for voice in std::iter::once(id).chain(prev) {
                let fade = Fade::NONE;
                fx.commands
                    .push((at, CommandKind::StopVoice { voice, fade }));
            }
            // A fault fails the run whoever holds it: its record always goes.
            self.finished(id, at, FinishReason::Faulted, &|_, _| false, fx);
        }
        let ringing = self.rings.iter().filter(|(_, r)| r.slots.contains(&slot));
        fx.commands.extend(ringing.map(|(&voice, _)| {
            let fade = Fade::NONE;
            (now, CommandKind::StopVoice { voice, fade })
        }));
    }
}

/// Whether a stream failure is first seen as the voice ends (run dry, stopped or at its out
/// point): the file is then probed again here. A failure the tick's poll already saw asked
/// for its probe; a fault is not the file's.
fn first_seen_at_end(reason: FinishReason, already_flagged: bool, errored: bool) -> bool {
    reason != FinishReason::Faulted && !already_flagged && errored
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_failure_nobody_flagged_yet_asks_for_a_probe_at_the_end() {
        let end = FinishReason::EndOfStream;
        assert!(first_seen_at_end(end, false, true));
        assert!(
            !first_seen_at_end(end, true, true),
            "the poll asked already"
        );
        assert!(!first_seen_at_end(end, false, false), "a clean end");
        assert!(!first_seen_at_end(FinishReason::Faulted, false, true));
        assert!(
            first_seen_at_end(FinishReason::Stopped, false, true),
            "stopped before the poll saw the failure"
        );
        assert!(!first_seen_at_end(FinishReason::Stopped, true, true));
    }
}
