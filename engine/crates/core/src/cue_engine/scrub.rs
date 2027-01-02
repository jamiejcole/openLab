// SPDX-License-Identifier: GPL-3.0-or-later

//! Scrub: a cue that runs is moved to another time of what its row counts, by the operator
//! dragging the line in the list of active cues. Only what runs is moved: nothing is started,
//! loaded or sent for it, and every end, follow and continue still comes by itself.

use crate::cue::{Cue, CueKind, GroupMode};
use crate::model::CueId;

use super::group::Step;
use super::run::{Exit, Phase, PlaylistRun, Run, Slot, Voice};
use super::scrub_fade::Stops;
use super::seek::MoveTo;
use super::time::SampleTime;
use super::types::{Action, ScrubOf, SeekOf};
use super::{Ctx, CueEngine};

/// Whether a cue of this kind has a sound or picture that can be moved. A live input and a
/// timecode output play no file.
fn plays_a_file(kind: &CueKind) -> bool {
    matches!(
        kind,
        CueKind::Audio { .. } | CueKind::Video { .. } | CueKind::Text { .. }
    )
}

impl Run {
    /// The sample its timers stand on: the pause's, or now (its start, if that is still ahead).
    pub(super) fn stands_on(&self, now: SampleTime) -> SampleTime {
        let start = match self.phase {
            Phase::Action { start, .. } => start,
            Phase::PreWait { .. } | Phase::Done => 0,
        };
        self.paused_at.unwrap_or(now.max(start))
    }
}

impl CueEngine {
    /// Moves `cue` to `seconds` of what `of` counts ([`super::Input::Scrub`]).
    pub(super) fn scrub(&mut self, cue: CueId, seconds: f64, of: ScrubOf, cx: &mut Ctx) {
        let to = cx.secs(seconds, &self.config);
        match self.slots.run(&cue) {
            // What its row shows is the run's, so a preview of the cue beside it stays.
            Some(run) if of == ScrubOf::PostWait || !matches!(run.phase, Phase::Done) => {
                let fades_out = run.stop_end.is_some() || run.is_group_stopping();
                if run.is_broken() || run.panicked || fades_out {
                    return;
                }
                match of {
                    ScrubOf::PostWait => self.scrub_post_wait(cue, to, cx),
                    ScrubOf::Action => self.scrub_action(cue, to, cx),
                    ScrubOf::Pass => self.scrub_voice(cue, to, SeekOf::Pass, cx),
                }
            }
            _ => match of {
                ScrubOf::Action => self.scrub_preview(cue, to, SeekOf::Action, cx),
                ScrubOf::Pass => self.scrub_preview(cue, to, SeekOf::Pass, cx),
                ScrubOf::PostWait => {}
            },
        }
    }

    /// The pending continue of a cue whose action is over fires when the rest of its post-wait
    /// after `to` has passed: at the end at once, or on the resume of a paused one.
    fn scrub_post_wait(&mut self, cue: CueId, to: SampleTime, cx: &mut Ctx) {
        let now = cx.now;
        if let Some(run) = self.slots.run_mut(&cue)
            && run.phase == Phase::Done
            && run.post_wait.is_some()
        {
            let at = run.stands_on(now);
            run.post_wait = Some(at.saturating_add(run.post_wait_total.saturating_sub(to)));
        }
    }

    /// Moves the action of `cue` to `to` samples in.
    fn scrub_action(&mut self, cue: CueId, to: SampleTime, cx: &mut Ctx) {
        match self.slots.run(&cue) {
            Some(run) if run.group.is_some() => {
                let stops = self.stops_ahead(cue, cx);
                self.scrub_group(cue, to, 0, &stops, cx);
            }
            Some(run) if run.voice == Voice::None => self.scrub_silent(cue, to, cx),
            Some(_) => self.scrub_voice(cue, to, SeekOf::Action, cx),
            None => {}
        }
    }

    /// An action with no voice and a known end (a wait, a fade, messages sent over a time): it
    /// is `to` samples in on the sample it stands on, and ends when the rest has passed. An
    /// auto-continue keeps its time, but for a Wait's, whose post-wait is its action.
    pub(super) fn scrub_silent(&mut self, cue: CueId, to: SampleTime, cx: &mut Ctx) {
        let now = cx.now;
        let waits =
            (self.cue_in(cx.ws, cue)).is_some_and(|c| matches!(c.kind, CueKind::Wait { .. }));
        let Some(run) = self.slots.run_mut(&cue) else {
            return;
        };
        let Phase::Action {
            start,
            end: Some(end),
        } = run.phase
        else {
            return;
        };
        let at = run.stands_on(now);
        let length = end.saturating_sub(start).saturating_add(run.action_offset);
        let to = to.min(length);
        let end = at.saturating_add(length - to);
        run.phase = Phase::Action {
            start: at,
            end: Some(end),
        };
        run.action_offset = to;
        if waits {
            run.post_wait = run.post_wait.map(|_| end);
        }
        if let Some(net) = run.net.as_mut() {
            net.go_to(to);
        }
        if run.fade.is_some() {
            self.move_fade(cue, to, true, cx);
        }
    }

    fn scrub_voice(&mut self, cue: CueId, to: SampleTime, of: SeekOf, cx: &mut Ctx) {
        if (self.cue_in(cx.ws, cue)).is_some_and(|c| plays_a_file(&c.kind)) {
            self.move_voice(cue, MoveTo::Point(to, of), cx);
        }
    }

    /// The running timeline or playlist `group` is `to` samples into its action: each of its
    /// children goes where it is then. What lies between, a command as well, is passed over. Any
    /// other group has no time that says what plays; it is left alone, as is one that is ending.
    fn scrub_group(
        &mut self,
        group: CueId,
        to: SampleTime,
        depth: usize,
        stops: &Stops,
        cx: &mut Ctx,
    ) {
        let now = cx.now;
        let Some(model) = self.cue_in(cx.ws, group) else {
            return;
        };
        let CueKind::Group { mode, children, .. } = &model.kind else {
            return;
        };
        if depth > crate::validate::MAX_GROUP_DEPTH
            || !matches!(mode, GroupMode::Timeline | GroupMode::Playlist { .. })
        {
            return;
        }
        let Some(run) = self.slots.run_mut(&group) else {
            return;
        };
        let at = run.stands_on(now);
        let paused = run.paused_at.is_some();
        let Some(g) = run.group.as_mut() else {
            return;
        };
        if g.stopping || g.halt.is_some() || g.devamp.is_some() || g.cut_short {
            return;
        }
        let Phase::Action { start, .. } = run.phase else {
            return;
        };
        let was = at.saturating_sub(start).saturating_add(run.action_offset);
        // What ended while it was paused is judged again below.
        (g.pending, g.advance) = (None, false);
        run.phase = Phase::Action {
            start: at,
            end: None,
        };
        run.action_offset = to;
        self.move_group_blend(model, cx);
        match mode {
            GroupMode::Playlist { .. } => {
                self.scrub_playlist(group, children, (was, to), depth, stops, cx);
            }
            _ => {
                for child in children {
                    self.scrub_child(group, child, to, (paused, depth), stops, cx);
                }
            }
        }
        // Nothing plays there: a paused one ends on its resume, also when nothing did before.
        if paused
            && !self.any_busy_child(group)
            && let Some(Run { group: Some(g), .. }) = self.slots.run_mut(&group)
        {
            g.pending = Some(Exit::Completed);
        }
    }

    /// The child `child` of a timeline goes where it is `time` samples after its start.
    fn scrub_child(
        &mut self,
        group: CueId,
        child: &Cue,
        time: SampleTime,
        (paused, depth): (bool, usize),
        stops: &Stops,
        cx: &mut Ctx,
    ) {
        if self.scrub_in_place(group, child, time, depth, stops, cx) {
            return;
        }
        let over = (self.nominal_span(child, 1, cx)).is_some_and(|span| time >= span);
        match self.slots.get(&child.id) {
            // Started apart from the group, it is not the group's to move.
            Some(Slot::Active(run)) if run.started_in != Some(group) => return,
            // In its action it would have stayed, but for a time before its start.
            Some(Slot::Active(_)) => self.pass_over(group, child.id, false, stops, cx),
            Some(Slot::Broken(_) | Slot::Lost(_)) => return,
            Some(Slot::Loaded(_)) | None => {}
        }
        if over || !self.is_armed(child) || self.has_problems(child.id) {
            return;
        }
        let route = self.route_of(group);
        self.load_aimed(child.id, self.seconds(time), route, cx);
        self.start(child.id, cx.now, route, cx);
        if paused {
            self.pause_tree(child.id, cx);
        }
    }

    /// Moves the run `group` has of `child` to `time` samples after its start, if it can go on as
    /// the same run there: it is in its action and stays there (or comes to its end), or its
    /// pre-wait is the less or is over. False if it cannot, or there is none.
    fn scrub_in_place(
        &mut self,
        group: CueId,
        child: &Cue,
        time: SampleTime,
        depth: usize,
        stops: &Stops,
        cx: &mut Ctx,
    ) -> bool {
        let now = cx.now;
        let pre_wait = cx.secs(child.pre_wait, &self.config);
        let acts = (self.slots.run(&child.id))
            .is_some_and(|run| matches!(run.phase, Phase::Action { .. }));
        // One that is in its action lasts as long as that does, disarmed meanwhile or not.
        let span = if acts {
            (self.action_length_of(child, cx)).map(|action| action.saturating_add(pre_wait))
        } else {
            self.nominal_span(child, 1, cx)
        };
        let Some(run) = self.slots.run_mut(&child.id) else {
            return false;
        };
        if run.started_in != Some(group) {
            return false;
        }
        // It broke, or fades out: it is over as it would have been.
        if run.is_broken() || run.stop_end.is_some() || run.is_group_stopping() {
            return true;
        }
        let at = run.stands_on(now);
        match run.phase {
            // A group is loaded to its time, and with it what it starts there.
            Phase::PreWait { .. }
                if run.group.is_some() || span.is_some_and(|span| time >= span) =>
            {
                false
            }
            Phase::PreWait { .. } => {
                // Where it starts is another point than the one it was loaded at.
                let from = time.saturating_sub(pre_wait);
                if run.voice == Voice::Loaded && (run.seek.is_some() || run.action_offset != from) {
                    cx.out.push(Action::UnloadVoice {
                        cue: child.id,
                        run: run.run,
                    });
                    run.voice = Voice::None;
                }
                (run.seek, run.action_offset) = (None, from);
                run.phase = Phase::PreWait {
                    until: at.saturating_add(pre_wait.saturating_sub(time)),
                };
                true
            }
            Phase::Action { .. } if time >= pre_wait => {
                // No further than its end: paused, that is where it shows until the resume.
                let to = span
                    .map_or(time, |span| time.min(span))
                    .saturating_sub(pre_wait);
                run.passed = false;
                if let Some(fade) = run.fade.as_mut() {
                    if span.is_some_and(|span| time >= span) {
                        self.fade_to_its_end(child.id, stops, cx);
                        return true;
                    }
                    fade.passed = None;
                }
                if run.group.is_some() {
                    self.scrub_group(child.id, to, depth.saturating_add(1), stops, cx);
                } else {
                    self.scrub_action(child.id, to, cx);
                }
                true
            }
            Phase::Action { .. } | Phase::Done => false,
        }
    }

    /// The playlist `group` (children `children`) is `to` samples into its pass: the child that
    /// time falls in goes there, and no other plays. Paused, one it does not stand in yet starts
    /// there on the resume.
    fn scrub_playlist(
        &mut self,
        group: CueId,
        children: &[Cue],
        (was, to): (SampleTime, SampleTime),
        depth: usize,
        stops: &Stops,
        cx: &mut Ctx,
    ) {
        let (order, current) = match self.slots.run(&group).and_then(|r| r.group.as_ref()) {
            Some(g) => match &g.playlist {
                Some(p) => (p.order.clone(), p.current),
                None => return,
            },
            None => return,
        };
        let aim = self.aim_in_pass(group, order, to, cx);
        let aimed =
            (aim.child).and_then(|a| Some((a, children.get(self.position_in(children, a.cue)?)?)));
        let mut stays = None;
        if let Some((a, child)) = aimed
            && let Some(run) = self.slots.run(&a.cue)
            && let (seq, passed) = (run.seq, run.passed)
            && (passed && self.has_times(child) || current == Some((a.cue, seq)) && !run.has_left())
            && self.scrub_in_place(group, child, a.from, depth, stops, cx)
        {
            stays = Some(a.cue);
            if passed {
                // Back from being passed over: it is the one that plays again, and the one loaded to
                // start in its place is not to start there when its turn comes.
                self.clear_for_aim(group, &aim, to, cx);
                self.set_place(group, Some((a.cue, seq)), a.place, &aim.order);
                self.begin_blend(child, cx);
            }
        }
        let running = self.slots.children(group);
        let place = |id: CueId| match aim.order.is_empty() {
            true => self.position_in(children, id),
            false => aim.order.iter().position(|c| *c == id),
        };
        // In a looping one a later time can fall in an earlier child.
        let rounds = matches!(
            self.cue_in(cx.ws, group).map(|g| &g.kind),
            Some(CueKind::Group {
                mode: GroupMode::Playlist { loop_: true, .. },
                ..
            })
        );
        let is_past = |id: CueId| match aim.child {
            Some(a) => (rounds && to > was) || place(id).is_none_or(|place| place < a.place),
            None => true,
        };
        let others: Vec<(CueId, bool)> = (running.into_iter())
            .filter(|id| Some(*id) != stays)
            .map(|id| (id, is_past(id)))
            .collect();
        for (id, past) in others {
            self.pass_over(group, id, past, stops, cx);
        }
        if stays.is_some() {
            return;
        }
        if let Some((child, time)) = self.clear_for_aim(group, &aim, to, cx) {
            self.load_aimed(child, time, self.route_of(group), cx);
        }
        let Some((a, _)) = aimed else {
            // At its end it has no child it waits for, also not one that is there for its Fade yet.
            if let Some(Run { group: Some(g), .. }) = self.slots.run_mut(&group)
                && let Some(playlist) = g.playlist.as_mut()
            {
                playlist.current = None;
            }
            return;
        };
        self.set_place(group, None, a.place, &aim.order);
        let Some(Run {
            group: Some(g),
            paused_at,
            ..
        }) = self.slots.run_mut(&group)
        else {
            return;
        };
        if paused_at.is_some() {
            g.advance = true;
        } else {
            self.playlist_next(group, cx.now, Step::ByHand, cx);
        }
    }

    /// The running playlist `group` stands at `place` of its pass, where `current` plays or nothing
    /// does yet.
    fn set_place(
        &mut self,
        group: CueId,
        current: Option<(CueId, u64)>,
        place: usize,
        order: &[CueId],
    ) {
        if let Some(Run { group: Some(g), .. }) = self.slots.run_mut(&group) {
            g.playlist = Some(PlaylistRun {
                current,
                index: place,
                order: order.to_vec(),
                pos: place,
            });
        }
    }

    /// A preview (or an audition's) of `cue`, playing or paused, jumps to `to` samples of what
    /// `of` counts.
    fn scrub_preview(&mut self, cue: CueId, to: SampleTime, of: SeekOf, cx: &mut Ctx) {
        if (self.cue_in(cx.ws, cue)).is_some_and(|c| plays_a_file(&c.kind)) {
            self.move_preview(cue, MoveTo::Point(to, of), cx);
        }
    }
}
