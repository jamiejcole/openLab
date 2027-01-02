// SPDX-License-Identifier: GPL-3.0-or-later

//! A playlist that crossfades (QLab 5 manual p. 143; timing measured in 5.6.5): each child with a
//! level or a picture rises from its start and falls before its end, and the next one starts as it
//! begins to fall (the *join*). What the two gains are is [`Action::CrossVoice`]; here is when they
//! move, and which child leaves for which.

use crate::cue::{Cue, CueKind, PlaylistCrossfade};
use crate::fade_curve::{AudioDomain, CurveShape, FadeCueCurve, RampCurve};
use crate::model::{CueId, Workspace};

use super::group::{Came, Step};
use super::operations::StopHow;
use super::run::{Phase, Run, Slot, Voice};
use super::time::SampleTime;
use super::types::{Action, CrossSide, CrossTo};
use super::{Ctx, CueEngine};

/// At most so many children of a playlist fade out at once: past it the one that has for longest is
/// cut, so a trigger that is hammered cannot fill the voices.
const MAX_LEAVING: usize = 8;

/// A playlist's crossfade that is on and takes time.
#[derive(Clone, Copy)]
pub(super) struct Settings<'a> {
    pub frames: SampleTime,
    crossfade: &'a PlaylistCrossfade,
}

/// What its playlist's crossfade does with a run, from the start of its action.
#[derive(Clone, Debug)]
pub(super) struct Blend {
    /// How long before its end the next child starts.
    frames: SampleTime,
    /// It has a level or a picture, which rise and fall; a group has not.
    fades: bool,
    /// A group: the sample it ends on if all goes as planned. A voice's end is its phase's.
    ends: Option<SampleTime>,
    /// No join before it: when its end was last told or moved.
    not_before: SampleTime,
    /// The part of the rise still to be sent.
    rise: Option<Move>,
    /// The sample the rise is over on.
    risen: SampleTime,
    /// The part of the fall still to be sent.
    fall: Option<Move>,
    /// Past its join: the end it fell for, or would have.
    joined: Option<SampleTime>,
    /// Its end has moved since its join: look at that again then.
    look_again: Option<SampleTime>,
    /// The playlist has gone on without it: it ends where it falls silent.
    pub left: bool,
    /// Its voice may have more to play there.
    pub cut: bool,
    /// Left, and its turn has come again with nothing else playing: it starts again once it is over.
    again: bool,
}

/// What the end of a run is to the playlist it started in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Turn {
    /// The playlist has gone on without it.
    Nothing,
    /// The next child's turn.
    Next,
    /// Its own turn once more.
    Again,
}

#[derive(Clone, Debug)]
struct Move {
    at: SampleTime,
    frames: SampleTime,
    curve: RampCurve,
}

impl Blend {
    fn new(frames: SampleTime, fades: bool, now: SampleTime) -> Self {
        Self {
            frames,
            fades,
            ends: None,
            not_before: now,
            rise: None,
            risen: now,
            fall: None,
            joined: None,
            look_again: None,
            left: false,
            cut: false,
            again: false,
        }
    }

    pub fn shift(&mut self, by: SampleTime, at: SampleTime) {
        let later = |t: &mut SampleTime| *t = t.saturating_add(by);
        self.not_before = at;
        later(&mut self.risen);
        for step in [&mut self.rise, &mut self.fall].into_iter().flatten() {
            later(&mut step.at);
        }
        let ends = [&mut self.ends, &mut self.joined, &mut self.look_again];
        ends.into_iter().flatten().for_each(later);
    }

    pub fn clock_went_back(&mut self, now: SampleTime) {
        self.not_before = self.not_before.min(now);
    }

    /// The sample the next child starts on, once the run's end is known: `frames` before it, or as
    /// soon as that can still be. None once it is past.
    fn join(&self, start: SampleTime, end: Option<SampleTime>) -> Option<SampleTime> {
        if self.joined.is_some() {
            return None;
        }
        let due = end.or(self.ends)?.saturating_sub(self.frames);
        Some(due.max(start).max(self.not_before))
    }

    pub fn next_deadline(&self, start: SampleTime, end: Option<SampleTime>) -> Option<SampleTime> {
        let steps = [&self.rise, &self.fall].into_iter().flatten().map(|m| m.at);
        let again = self.look_again.filter(|_| !self.left);
        steps.chain(again).chain(self.join(start, end)).min()
    }
}

impl Run {
    /// Its playlist has gone on without it.
    pub fn has_left(&self) -> bool {
        self.blend.as_ref().is_some_and(|b| b.left)
    }

    pub fn turn(&self) -> Turn {
        match self.blend.as_deref() {
            Some(Blend { again: true, .. }) => Turn::Again,
            Some(Blend { left: true, .. }) => Turn::Nothing,
            _ => Turn::Next,
        }
    }

    /// The sample the next child of its playlist, whose crossfade is `overlap` long, starts on when
    /// its own action (of a cue of `kind`) is over on `over`.
    pub fn joins_on(&self, over: SampleTime, kind: &CueKind, overlap: SampleTime) -> SampleTime {
        let join = match (self.phase, &self.blend) {
            (Phase::PreWait { until }, _) if overlaps(kind) && !self.is_broken() => {
                Some(over.saturating_sub(overlap).max(until))
            }
            // A group is looked at when its join is due as last worked out, not before.
            (Phase::Action { start, .. }, Some(b)) if b.fades || b.ends.is_some() => {
                b.join(start, Some(b.ends.map_or(over, |ends| ends.max(over))))
            }
            _ => None,
        };
        join.map_or(over, |join| join.min(over))
    }

    /// It falls, or has fallen, before its end.
    pub fn is_falling(&self) -> bool {
        (self.blend.as_ref()).is_some_and(|b| b.fades && b.joined.is_some())
            && matches!(self.phase, Phase::Action { .. })
    }

    /// The sample it is silent on, if it falls.
    pub fn falls_until(&self) -> Option<SampleTime> {
        let blend = self.blend.as_ref().filter(|_| self.is_falling())?;
        blend.joined
    }

    /// It has fallen silent by `at`.
    pub fn has_fallen(&self, at: SampleTime) -> bool {
        let end = self.blend.as_ref().filter(|b| b.fades && b.fall.is_none());
        end.and_then(|b| b.joined).is_some_and(|end| end <= at)
    }

    /// Its voice now ends elsewhere: whether that is nothing to the run, as it has left and ends where
    /// it falls silent (its voice, which may have more to play, is cut there).
    pub fn ends_by_its_fall(&mut self) -> bool {
        let left = self.blend.as_mut().filter(|b| b.left);
        left.map(|b| b.cut = true).is_some()
    }

    /// Its action's end once its voice has been moved: not known until that voice tells it, but for a
    /// run that has left.
    pub fn end_after_a_move(&mut self) -> Option<SampleTime> {
        match self.phase {
            Phase::Action { end, .. } => end.filter(|_| self.ends_by_its_fall()),
            Phase::PreWait { .. } | Phase::Done => None,
        }
    }

    /// Its action's end was told, or is no longer known, on `now`: the join is `frames` before the
    /// new one, but never in the past; one that falls already looks again, at the latest after
    /// `patience` frames of not knowing.
    pub fn end_moved(&mut self, now: SampleTime, patience: SampleTime) {
        let known = matches!(self.phase, Phase::Action { end: Some(_), .. });
        if let Some(blend) = self.blend.as_mut().filter(|b| !b.left) {
            blend.not_before = now;
            blend.look_again = blend.joined.map(|end| match known {
                true => now,
                false => end.min(now.saturating_add(patience)),
            });
        }
    }

    /// Lets go of a crossfade it has not left by: it broke, or its end is held.
    pub fn drop_blend(&mut self) {
        if !self.has_left() {
            self.blend = None;
        }
    }
}

/// Whether a crossfade overlaps the end of a cue of this kind with the start of the next (a group of
/// no known length has no such end), and whether the cue rises and falls. Any other runs its full
/// time.
fn takes_part(kind: &CueKind) -> Option<bool> {
    match kind {
        CueKind::Audio { .. }
        | CueKind::Mic { .. }
        | CueKind::Video { .. }
        | CueKind::Text { .. } => Some(true),
        CueKind::Group { .. } => Some(false),
        _ => None,
    }
}

pub(super) fn overlaps(kind: &CueKind) -> bool {
    takes_part(kind).is_some()
}

/// `share` (0 to 1) of `frames`.
fn part(frames: SampleTime, share: f64) -> SampleTime {
    let frames = frames as f64 * share.clamp(0.0, 1.0);
    frames.round() as SampleTime
}

/// Moves the gain of `side` of the run's voice, from `at` at the soonest, so that it is there when a
/// move from the step's own sample would be.
fn send(cue: CueId, run: &mut Run, side: CrossSide, to: CrossTo, step: Move, cx: &mut Ctx) {
    let Voice::Started { at: started, .. } = run.voice else {
        return;
    };
    let at = run.commit(step.at.max(cx.now).max(started));
    let end = step.at.saturating_add(step.frames);
    cx.out.push(Action::CrossVoice {
        cue,
        run: run.run,
        at,
        side,
        to,
        frames: end.saturating_sub(at),
        curve: step.curve,
    });
}

fn at_once(at: SampleTime) -> Move {
    Move {
        at,
        frames: 0,
        curve: RampCurve::LINEAR,
    }
}

impl CueEngine {
    /// The crossfade of the playlist `group`, if it is on and takes any time.
    pub(super) fn crossfade_of<'w>(&self, ws: &'w Workspace, group: CueId) -> Option<Settings<'w>> {
        self.crossfade_in(self.cue_in(ws, group)?)
    }

    pub(super) fn crossfade_in<'w>(&self, group: &'w Cue) -> Option<Settings<'w>> {
        let CueKind::Group {
            mode: crate::cue::GroupMode::Playlist { .. },
            crossfade,
            ..
        } = &group.kind
        else {
            return None;
        };
        let frames = super::time::seconds_to_samples(crossfade.duration, self.config.sample_rate());
        (crossfade.on && frames > 0).then_some(Settings { frames, crossfade })
    }

    /// The move of one side over `frames` from `at`: its curve and where in the crossfade it lies.
    fn side(
        &self,
        settings: Settings<'_>,
        side: CrossSide,
        (at, frames): (SampleTime, SampleTime),
        cx: &Ctx,
    ) -> Move {
        let side = match side {
            CrossSide::Rise => &settings.crossfade.fade_in,
            CrossSide::Fall => &settings.crossfade.fade_out,
        };
        let shape = |s: &CurveShape| FadeCueCurve {
            audio_domain: AudioDomain::Linear,
            rising: s.clone(),
            falling: s.clone(),
        };
        let from = part(frames, side.start);
        Move {
            at: at.saturating_add(from),
            frames: part(frames, side.end).saturating_sub(from),
            curve: RampCurve::of_fade(
                &shape(&side.shape),
                AudioDomain::Linear,
                cx.ws.settings.output_min_db,
            ),
        }
    }

    /// The action of `cue` has begun: a child of a playlist that crossfades comes up from silence.
    pub(super) fn begin_blend(&mut self, model: &Cue, cx: &mut Ctx) {
        let cue = model.id;
        let Some(fades) = takes_part(&model.kind) else {
            return;
        };
        let group = self.slots.run(&cue).and_then(|run| run.started_in);
        let Some(settings) = group.and_then(|g| self.crossfade_of(cx.ws, g)) else {
            return;
        };
        let ends = self.group_ends(model, cx);
        let start = match self.slots.run(&cue).map(|run| (run.voice, run.phase)) {
            Some((Voice::Started { at, .. }, _)) => at,
            Some((_, Phase::Action { start, .. })) if !fades => start,
            _ => return,
        };
        let rise = self.side(settings, CrossSide::Rise, (start, settings.frames), cx);
        let Some(run) = self.slots.run_mut(&cue) else {
            return;
        };
        let mut blend = Blend::new(settings.frames, fades, start.min(cx.now));
        blend.ends = ends;
        if fades {
            blend.risen = rise.at.saturating_add(rise.frames);
            let silent = at_once(start);
            send(cue, run, CrossSide::Rise, CrossTo::Silence, silent, cx);
            if rise.at <= start {
                send(cue, run, CrossSide::Rise, CrossTo::Full, rise, cx);
            } else {
                blend.rise = Some(rise);
            }
        }
        run.blend = Some(Box::new(blend));
    }

    /// The sample the running group `model` ends on, as long as all it plays is known to last.
    fn group_ends(&self, model: &Cue, cx: &Ctx) -> Option<SampleTime> {
        if !matches!(model.kind, CueKind::Group { .. }) {
            return None;
        }
        let run = self.slots.run(&model.id)?;
        let Phase::Action { start, .. } = run.phase else {
            return None;
        };
        let length = self.action_length_of(model, cx)?;
        Some(start.saturating_add(length.saturating_sub(run.action_offset)))
    }

    /// The running group `model` was moved in its action: the end its playlist's crossfade goes by
    /// is another.
    pub(super) fn move_group_blend(&mut self, model: &Cue, cx: &Ctx) {
        let ends = self.group_ends(model, cx);
        if let Some(blend) = self.slots.run_mut(&model.id).and_then(|r| r.blend.as_mut()) {
            blend.ends = ends;
        }
        self.end_moved(model.id, cx.now);
    }

    /// Carries out what the crossfade of `cue` has due on `at`. False if that is nothing.
    pub(super) fn blend_step(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) -> bool {
        let patience = self.patience();
        let Some(run) = self.slots.run_mut(&cue) else {
            return false;
        };
        let Phase::Action { start, end } = run.phase else {
            return false;
        };
        // Its end comes first: nothing is left to blend.
        if end.is_some_and(|e| e <= at) {
            return false;
        }
        let Some(blend) = run.blend.as_mut() else {
            return false;
        };
        if let Some(step) = blend.rise.take_if(|m| m.at <= at) {
            send(cue, run, CrossSide::Rise, CrossTo::Full, step, cx);
            return true;
        }
        if let Some(step) = blend.fall.take_if(|m| m.at <= at) {
            send(cue, run, CrossSide::Fall, CrossTo::Silence, step, cx);
            return true;
        }
        if !blend.left && blend.look_again.take_if(|t| *t <= at).is_some() {
            self.look_again(cue, at, patience, cx);
            return true;
        }
        if blend.join(start, end).is_some_and(|t| t <= at) {
            self.join(cue, at, cx);
            return true;
        }
        false
    }

    /// How long a run that falls may go without a known end before it comes back.
    fn patience(&self) -> SampleTime {
        SampleTime::from(self.config.sample_rate().get() / 4)
    }

    /// The end `cue` falls for has moved, though nothing has come in its place: it falls for the new
    /// one, or comes back until that is near.
    fn look_again(&mut self, cue: CueId, at: SampleTime, patience: SampleTime, cx: &mut Ctx) {
        let group = self.slots.run(&cue).and_then(|run| run.started_in);
        let settings = group.and_then(|g| self.crossfade_of(cx.ws, g));
        let Some(run) = self.slots.run_mut(&cue) else {
            return;
        };
        let Phase::Action { end, .. } = run.phase else {
            return;
        };
        let Some(blend) = run.blend.as_mut() else {
            return;
        };
        let near = |end: &SampleTime| end.saturating_sub(blend.frames) <= at;
        // As good as the one it had: a resume or a move of its voice counts it anew.
        let same = |end: &SampleTime| {
            (blend.joined).is_some_and(|old| old.abs_diff(*end) <= patience / 25)
        };
        if end.as_ref().is_some_and(same) {
            return;
        }
        match end.filter(near).zip(settings) {
            Some((end, settings)) => {
                blend.joined = Some(end);
                self.fall(cue, (at, end.saturating_sub(at)), settings, cx);
            }
            None => {
                blend.joined = None;
                blend.fall = None;
                blend.not_before = at;
                let fades = blend.fades;
                if fades {
                    send(cue, run, CrossSide::Fall, CrossTo::Full, at_once(at), cx);
                    cx.out.push(Action::CrossfadeChanged {
                        cue,
                        out: false,
                        at,
                    });
                }
            }
        }
    }

    /// `cue` goes down to silence over `frames` from `at`.
    fn fall(
        &mut self,
        cue: CueId,
        (at, frames): (SampleTime, SampleTime),
        settings: Settings<'_>,
        cx: &mut Ctx,
    ) {
        let step = self.side(settings, CrossSide::Fall, (at, frames), cx);
        let Some(run) = self.slots.run_mut(&cue) else {
            return;
        };
        if step.at <= at {
            send(cue, run, CrossSide::Fall, CrossTo::Silence, step, cx);
        } else if let Some(blend) = run.blend.as_mut() {
            blend.fall = Some(step);
        }
    }

    /// The end of `cue` is as near as its crossfade is long: it falls, and the next child starts. With
    /// none to start now it stays the one the playlist waits for, and its end is tried as without a
    /// crossfade. If the next one still falls itself, `cue` stays as it is until that is over.
    ///
    /// A group is looked at here for when it is over, as what it plays may have been moved, paused or
    /// stopped since: later than its join takes it to be, it has a later join; not known, none.
    fn join(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        let blend = self.slots.run(&cue).and_then(|run| run.blend.as_ref());
        let over = match blend.is_some_and(|b| b.fades) {
            true => None,
            false => (self.cue_in(cx.ws, cue)).and_then(|model| self.action_over(model, 0, cx)),
        };
        let Some(run) = self.slots.run_mut(&cue) else {
            return;
        };
        let (seq, started_in, phase) = (run.seq, run.started_in, run.phase);
        let (Phase::Action { start, end }, Some(blend)) = (phase, run.blend.as_mut()) else {
            return;
        };
        let fades = blend.fades;
        if !fades {
            blend.ends = over;
        }
        let Some(ends) = end.or(blend.ends) else {
            return;
        };
        if !fades && ends.saturating_sub(blend.frames) > at {
            return;
        }
        blend.joined = Some(ends);
        let Some(group) = started_in else {
            return;
        };
        let said = cx.out.len();
        let came = self.moves_on(group, cue, seq, at, cx);
        if let Came::Falls(until) = came {
            if let Some(blend) = self.slots.run_mut(&cue).and_then(|r| r.blend.as_mut()) {
                blend.joined = None;
                blend.not_before = until;
            }
            return;
        }
        let plays_on = |run: &Run| run.seq == seq && run.has_voice();
        if fades
            && self.slots.run(&cue).is_some_and(plays_on)
            && let Some(settings) = self.crossfade_of(cx.ws, group)
        {
            // Told before what starts.
            let started = cx.out.split_off(said);
            self.fall(cue, (at, ends.saturating_sub(at)), settings, cx);
            cx.out.push(Action::CrossfadeChanged { cue, out: true, at });
            cx.out.extend(started);
        }
        if came != Came::Child {
            return;
        }
        if let Some(run) = self.slots.run_mut(&cue)
            && run.seq == seq
            && let Some(blend) = run.blend.as_mut()
        {
            blend.left = true;
            if fades {
                run.length = None;
                run.phase = Phase::Action {
                    start,
                    end: Some(ends),
                };
            }
        }
        self.cut_oldest(group, at, cx);
    }

    /// The playlist `group` goes on from `cue` (run `seq`), which leaves if another child plays.
    fn moves_on(
        &mut self,
        group: CueId,
        cue: CueId,
        seq: u64,
        at: SampleTime,
        cx: &mut Ctx,
    ) -> Came {
        let step = Step::Join(cue);
        if self.busy(group) && self.is_current(group, cue, seq) {
            self.playlist_next(group, at, step, cx)
        } else if !self.busy(group) && !self.plays_in_show(group) {
            self.follow_through(group, cue, at, step, cx)
        } else {
            Came::Nothing
        }
    }

    /// The operator moves the playlist on from `cue`: it goes down over the crossfade from where it
    /// is, or over what it has left, and ends there. One that has nothing to go down stops at once.
    pub(super) fn leave(
        &mut self,
        group: CueId,
        cue: CueId,
        settings: Settings<'_>,
        at: SampleTime,
        cx: &mut Ctx,
    ) {
        // One fading out to a stop goes on with that, as does one that has left already (past the last
        // child the playlist still names it).
        if matches!(self.slots.run(&cue), Some(run) if run.stop_end.is_some() || run.has_left()) {
            return;
        }
        if !self.can_fall(cue) {
            return self.stop_tree(cue, StopHow::Ring, cx);
        }
        let Some(run) = self.slots.run_mut(&cue) else {
            return;
        };
        let Phase::Action { start, end } = run.phase else {
            return;
        };
        let Some(blend) = run.blend.as_mut() else {
            return;
        };
        let falls = blend.joined;
        blend.left = true;
        blend.look_again = None;
        let whole = at.saturating_add(settings.frames);
        let ends = falls.unwrap_or_else(|| end.map_or(whole, |e| e.min(whole)));
        blend.joined = Some(ends);
        blend.cut = end != Some(ends);
        let rising = blend.rise.take().is_some() || at < blend.risen;
        run.length = None;
        run.phase = Phase::Action {
            start,
            end: Some(ends),
        };
        if falls.is_none() {
            if rising {
                send(cue, run, CrossSide::Rise, CrossTo::Here, at_once(at), cx);
            }
            self.fall(cue, (at, ends.saturating_sub(at)), settings, cx);
            cx.out.push(Action::CrossfadeChanged { cue, out: true, at });
        }
        self.cut_oldest(group, at, cx);
    }

    /// Whether `cue` sounds or shows something that can go down as its playlist goes on by hand.
    pub(super) fn can_fall(&self, cue: CueId) -> bool {
        self.slots.run(&cue).is_some_and(|run| {
            matches!(run.phase, Phase::Action { .. })
                && run.has_voice()
                && run.paused_at.is_none()
                && !run.is_broken()
                && run.blend.as_ref().is_some_and(|b| b.fades)
        })
    }

    fn cut_oldest(&mut self, group: CueId, at: SampleTime, cx: &mut Ctx) {
        let mut leaving: Vec<(u64, CueId)> = (self.slots.children(group).into_iter())
            .filter_map(|id| {
                let run = self.slots.run(&id).filter(|run| run.has_left())?;
                Some((run.seq, id))
            })
            .collect();
        leaving.sort_unstable();
        let over = leaving.len().saturating_sub(MAX_LEAVING);
        for (_, cue) in leaving.into_iter().take(over) {
            self.as_of(at, cx, |e, cx| e.stop_tree(cue, StopHow::Cut, cx));
        }
    }

    pub(super) fn is_leaving(&self, cue: CueId) -> bool {
        self.slots.run(&cue).is_some_and(Run::has_left)
    }

    /// Whether the playlist `group` still has a child that has left and is not over.
    pub(super) fn has_leaving_child(&mut self, group: CueId) -> bool {
        let children = self.slots.children(group);
        children.into_iter().any(|id| self.is_leaving(id))
    }

    /// The child `next` of a playlist, whose turn comes on `at` in the playlist's own course, still
    /// falls: the sample that is over on, and it can start again. None once it is, by hand, or if its
    /// fall has no end by itself (it is paused): then it is cut ([`Self::cut_leaving`]).
    pub(super) fn still_falls(
        &mut self,
        next: &Cue,
        step: Step,
        at: SampleTime,
        cx: &Ctx,
    ) -> Option<SampleTime> {
        let run = self.slots.run(&next.id);
        let run =
            run.filter(|run| run.has_left() && !matches!(step, Step::ByHand | Step::Told(_)))?;
        let until = match run.stop_end.filter(|_| run.paused_at.is_none()) {
            Some(end) => end,
            None => self.action_over(next, 0, cx)?,
        };
        if until <= at {
            return None;
        }
        if step == Step::Over
            && let Some(blend) = self.slots.run_mut(&next.id).and_then(|r| r.blend.as_mut())
        {
            blend.again = true;
        }
        Some(until)
    }

    /// `cue`, about to start, is cut if it still falls.
    pub(super) fn cut_leaving(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        if self.is_leaving(cue) {
            self.as_of(at, cx, |e, cx| e.stop_tree(cue, StopHow::Cut, cx));
        }
    }

    /// Whether the child `next` of a playlist can start where the one before it, `ahead`, begins to
    /// fall, and not only at that one's end: not that one itself, nor a group whose length nobody
    /// knows.
    pub(super) fn joins(&self, next: &Cue, ahead: CueId, cx: &Ctx) -> bool {
        next.id != ahead
            && (!matches!(next.kind, CueKind::Group { .. })
                || self.action_length_of(next, cx).is_some())
    }

    /// Follows edits of the crossfades around the children that run: a new time moves a join still
    /// ahead (one that would be past comes now, so nothing is cut short), one switched on or off is
    /// there from the next join. What falls already goes on as it is.
    pub(super) fn follow_crossfades(&mut self, cx: &mut Ctx) {
        let ws = cx.ws;
        let runs: Vec<(CueId, CueId)> = (self.slots.iter())
            .filter_map(|(id, slot)| match slot {
                Slot::Active(run) => Some((*id, run.started_in?)),
                _ => None,
            })
            .collect();
        for (cue, group) in runs {
            let settings = self.crossfade_of(ws, group);
            let Some(run) = self.slots.run(&cue) else {
                continue;
            };
            let acts = matches!(run.phase, Phase::Action { .. })
                && run.stop_end.is_none()
                && !run.is_broken()
                && (run.has_voice() || run.group.is_some());
            let joined = run.blend.as_ref().is_some_and(|b| b.joined.is_some());
            if !acts || joined || (run.blend.is_none() && settings.is_none()) {
                continue;
            }
            let Some(settings) = settings else {
                self.switch_off(cue, cx);
                continue;
            };
            let Some(model) = self.cue_in(ws, cue) else {
                continue;
            };
            let Some(fades) = takes_part(&model.kind) else {
                continue;
            };
            let ends = self.group_ends(model, cx);
            let had = run.blend.as_ref().map(|b| (b.frames, b.ends));
            if had == Some((settings.frames, ends)) {
                continue;
            }
            if let Some(run) = self.slots.run_mut(&cue) {
                let blend = run
                    .blend
                    .get_or_insert_with(|| Box::new(Blend::new(settings.frames, fades, cx.now)));
                blend.frames = settings.frames;
                blend.ends = ends;
                blend.not_before = cx.now;
            }
        }
    }

    /// The crossfade around `cue` is off: the cue plays on at full, and to its own end.
    fn switch_off(&mut self, cue: CueId, cx: &mut Ctx) {
        let now = cx.now;
        if let Some(run) = self.slots.run_mut(&cue)
            && let Some(blend) = run.blend.take()
            && blend.rise.is_some()
        {
            send(cue, run, CrossSide::Rise, CrossTo::Full, at_once(now), cx);
        }
    }

    /// The lengths of `cues` were told: the groups around them that run may end elsewhere.
    pub(super) fn follow_group_ends(&mut self, cues: &[CueId], cx: &mut Ctx) {
        let ws = cx.ws;
        let tree = self.problems.tree();
        let around: std::collections::BTreeSet<CueId> =
            (cues.iter()).flat_map(|cue| tree.ancestors(*cue)).collect();
        for group in around {
            let waits = |run: &Run| run.blend.as_ref().is_some_and(|b| b.joined.is_none());
            if !self.slots.run(&group).is_some_and(waits) {
                continue;
            }
            let ends = (self.cue_in(ws, group)).and_then(|model| self.group_ends(model, cx));
            let now = cx.now;
            if let Some(blend) = self.slots.run_mut(&group).and_then(|r| r.blend.as_mut())
                && blend.ends != ends
            {
                blend.ends = ends;
                blend.not_before = now;
            }
        }
    }

    /// How long a run may be without a known end while it falls.
    pub(super) fn end_moved(&mut self, cue: CueId, now: SampleTime) {
        let patience = self.patience();
        if let Some(run) = self.slots.run_mut(&cue) {
            run.end_moved(now, patience);
        }
    }

    /// Whether the cue is falling in its playlist's crossfade, before its end or as it is left for
    /// another: in what is shown of it, its audition or the show.
    pub fn is_crossfading_out(&self, cue: CueId) -> bool {
        let of = |engine: &Self| engine.slots.run(&cue).is_some_and(Run::is_falling);
        match self.awake().filter(|_| self.shows_audition(cue)) {
            Some(auditions) => of(auditions),
            None => of(self),
        }
    }
}
