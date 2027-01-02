// SPDX-License-Identifier: GPL-3.0-or-later

//! Seek: an Audio cue's playback moved to a point of its media file (a click in its waveform,
//! CUE-05 load to time). The core does not know the file's slices; it says where in the file
//! (`position`, a frame at the device rate) and the binary plans the slices from there, so a
//! point past a slice that loops until devamped is reachable too.

use crate::cue::CueKind;
use crate::fade_curve::RampCurve;
use crate::model::CueId;

use super::audition::Route;
use super::level::{self, Level, LevelParam};
use super::run::{DuckLevel, Loaded, Phase, Run, Slot, Voice};
use super::time::SampleTime;
use super::types::{Action, EngineWarning, RunId, SeekOf};
use super::{Ctx, CueEngine, release};

/// Where a voice is moved to.
#[derive(Clone, Copy, Debug)]
pub(super) enum MoveTo {
    /// A frame of its media file: its run counts from 0 there.
    Frame(SampleTime),
    /// So many samples of what the [`SeekOf`] counts, which its run counts from there.
    Point(SampleTime, SeekOf),
}

impl MoveTo {
    /// The position, what it counts, and what the run counts there.
    fn parts(self) -> (SampleTime, SeekOf, SampleTime) {
        match self {
            Self::Frame(position) => (position, SeekOf::File, 0),
            Self::Point(position, of) => (position, of, position),
        }
    }
}

impl CueEngine {
    /// Moves `cue` to `seconds` into its media file. A preview of it jumps there; the show side
    /// does what its state allows (see [`Input::Seek`](super::Input::Seek)).
    pub(super) fn seek(&mut self, cue: CueId, seconds: f64, cx: &mut Ctx) {
        let Some(model) = self.cue_in(cx.ws, cue) else {
            return cx.warn(EngineWarning::UnknownCue { cue });
        };
        // A Video cue's `seconds` count into its action (the binary maps the file's time through
        // the cue's plan), because its picture and sound follow the plan from an offset into it,
        // as a load to time does.
        let video = match model.kind {
            CueKind::Audio { .. } => false,
            CueKind::Video { .. } => true,
            _ => return cx.warn(EngineWarning::LoadIgnored { cue }),
        };
        let pre_wait = model.pre_wait;
        let position = cx.secs(seconds, &self.config);
        if !video {
            self.move_preview(cue, MoveTo::Frame(position), cx);
        }
        // An audition is moved, never loaded: a cue at rest is loaded for the show.
        if self.side.is_some() && !self.busy(cue) {
            return;
        }
        match self.slots.get(&cue) {
            // Loaded to the point past its pre-wait: GO starts the action there.
            None | Some(Slot::Loaded(_) | Slot::Lost(_)) if video => {
                self.load(cue, pre_wait + seconds, Route::Show, cx);
            }
            None | Some(Slot::Loaded(_) | Slot::Lost(_)) => self.seek_load(cue, position, cx),
            Some(Slot::Broken(_)) => cx.warn(EngineWarning::CueBroken { cue }),
            Some(Slot::Active(run)) if run.is_broken() => {
                cx.warn(EngineWarning::CueBroken { cue });
            }
            Some(Slot::Active(_)) => self.seek_run(cue, position, video, cx),
        }
    }

    /// An idle or loaded cue is loaded at `position`: GO starts its action there, past its
    /// pre-wait (the point clicked is where the sound starts). Refused as a load is: a broken
    /// cue or one whose lost device is still away loads nothing.
    fn seek_load(&mut self, cue: CueId, position: SampleTime, cx: &mut Ctx) {
        let Some(model) = self.cue_in(cx.ws, cue) else {
            return;
        };
        if self.is_skipped(model) {
            return;
        }
        if !self.clear_lost_to_start(cue, cx.now, cx) {
            return cx.warn(EngineWarning::CueBroken { cue });
        }
        if self.refuses(cue, Route::Show, cx) {
            return cx.warn(EngineWarning::CueBroken { cue });
        }
        let before = self.state(cue);
        let mut aim = None;
        if let Some(old) = self.slots.remove(&cue) {
            release(cue, &old, false, cx);
            // Loaded again, to another time as well, it keeps its live values.
            if let Slot::Loaded(old) = old
                && !old.live().is_empty()
            {
                aim = old.aim;
            }
        }
        let run = self.new_run();
        let voice = self.is_armed(model);
        if voice {
            cx.out.push(Action::LoadVoiceAt { cue, run, position });
        }
        let pre_wait = cx.secs(model.pre_wait, &self.config);
        self.slots.insert(
            cue,
            Slot::Loaded(Loaded {
                run,
                pre_wait_left: 0,
                action_offset: 0,
                pre_wait_total: pre_wait,
                voice,
                seek: Some(position),
                aim,
            }),
        );
        self.report(cue, before, cx.now, cx);
    }

    /// An active run: in its pre-wait the action starts at the point now (or on its resume when
    /// paused); in its action the voice moves there and plays on (or stays paused). Its timers,
    /// post-wait and continues are untouched; its end is the moved voice's, once the binary
    /// tells its length again.
    fn seek_run(&mut self, cue: CueId, position: SampleTime, video: bool, cx: &mut Ctx) {
        let now = cx.now;
        let Some(Slot::Active(run)) = self.slots.get_mut(&cue) else {
            return;
        };
        // A stop with a fade ends where it is: a click while it fades changes nothing and is
        // not a fault of the cue, so it says nothing.
        if run.stop_end.is_some() {
            return;
        }
        match (run.phase, run.voice) {
            (Phase::PreWait { .. }, voice) => {
                // A stream loaded for a load to time is at the wrong point now.
                if voice == Voice::Loaded {
                    cx.out.push(Action::UnloadVoice { cue, run: run.run });
                    run.voice = Voice::None;
                }
                // A Video cue's point is an offset into its action, an Audio cue's a file frame.
                (run.seek, run.action_offset) = if video {
                    (None, position)
                } else {
                    (Some(position), 0)
                };
                // Ends at once; the deadline loop starts the action in this call (on the
                // resume when it is paused).
                let until = run.paused_at.unwrap_or(now.max(run.committed));
                run.phase = Phase::PreWait { until };
            }
            (Phase::Action { .. }, Voice::Started { .. }) => {
                let to = match video {
                    true => MoveTo::Point(position, SeekOf::Action),
                    false => MoveTo::Frame(position),
                };
                return self.move_voice(cue, to, cx);
            }
            // A disarmed or skipped run plays no voice; a post-waiting one has finished its
            // sound.
            _ => return cx.warn(EngineWarning::LoadIgnored { cue }),
        }
        self.end_moved(cue, now);
    }

    /// The voice of `cue`'s run, in its action and not stopping, moves to `to` and plays on, or
    /// stays paused there; nothing for a run with no voice. Its post-wait and continues stay.
    pub(super) fn move_voice(&mut self, cue: CueId, to: MoveTo, cx: &mut Ctx) {
        let now = cx.now;
        let (position, of, counts) = to.parts();
        let fresh = self.new_run();
        let Some(Slot::Active(run)) = self.slots.get_mut(&cue) else {
            return;
        };
        let (Phase::Action { start, .. }, Voice::Started { .. }) = (run.phase, run.voice) else {
            return;
        };
        let at = run.commit(now);
        cx.out.push(Action::SeekVoice {
            cue,
            run: fresh,
            from: run.run,
            at,
            position,
            of,
        });
        run.run = fresh;
        // Positions count from the moved voice (the binary's lengths are from it too).
        run.voice = Voice::Started {
            at: run.paused_at.map_or(at, |p| p.min(at)),
            from: counts,
            first: at,
        };
        run.action_offset = counts;
        run.length = None;
        let end = run.end_after_a_move();
        run.phase = Phase::Action { start, end };
        regive_levels(cue, run, at, None, cx);
        // A pending devamp goes to the moved voice (a paused one gets it on its resume, as any
        // paused voice does).
        if run.paused_at.is_none()
            && let Some(d) = run.devamp.as_mut()
        {
            (d.at, d.sent) = (None, at);
            cx.out.push(Action::DevampVoice {
                cue,
                run: fresh,
                at,
                stop: d.stop,
            });
        }
        self.end_moved(cue, now);
    }

    /// The patch of `cue`'s run `run_id` now plays on another device (`Input::DeviceMoved`):
    /// its voice moves there at once and plays on in step, from where the run is now (a paused
    /// one from where it froze, staying paused). Timers, post-wait, continues and the end are
    /// the run's own and stay; the moved voice tells its length again. A run stopping with a
    /// fade ends where it is; a stale, broken or not yet started run has nothing to move. A run
    /// whose devamp is not answered yet moves once it is (scheduled or ignored).
    ///
    /// `replan`: the move is for a plan edited while it plays (`Input::PlanEdited`), on the
    /// same device: the run's length is forgotten paused or not, as the plan the moved voice
    /// plays may be longer, shorter or loop until devamped; that voice tells it again.
    pub(super) fn device_moved(&mut self, cue: CueId, run_id: RunId, replan: bool, cx: &mut Ctx) {
        if replan && self.preview_run(cue) == Some(run_id) {
            return self.replace_preview(cue, cx);
        }
        let Some(Slot::Active(run)) = self.slots.get_mut(&cue) else {
            return;
        };
        if run.run != run_id || run.is_broken() || run.stop_end.is_some() {
            return;
        }
        // A devamp sent and not answered yet (about one block): until the audio side says
        // where the voice leaves its loop, a voice moved now could play that loop again. It
        // moves once the answer comes. Answered, it moves at once and the binary gives the
        // moved voice the same leave; the deadline here stays where it is. A paused voice plays
        // nothing again and answers only on the resume, which sends the devamp to the voice
        // the run has then: it moves at once, or the resume would come before the move.
        if run.paused_at.is_none() && run.devamp.is_some_and(|d| d.at.is_none()) {
            run.move_pending = true;
            run.replan_pending |= replan;
            return;
        }
        self.move_device(cue, replan, cx);
    }

    /// A move held for a devamp (`Run::move_pending`) is made now that the devamp is answered:
    /// scheduled (where the voice leaves its loop is known), or ignored.
    pub(super) fn move_held(&mut self, cue: CueId, cx: &mut Ctx) {
        if let Some(Slot::Active(run)) = self.slots.get_mut(&cue)
            && std::mem::take(&mut run.move_pending)
            && run.devamp.is_none_or(|d| d.at.is_some())
        {
            let replan = std::mem::take(&mut run.replan_pending);
            self.move_device(cue, replan, cx);
        }
    }

    /// Moves the run of `cue` to its patch's device now (see [`Self::device_moved`]).
    fn move_device(&mut self, cue: CueId, replan: bool, cx: &mut Ctx) {
        let now = cx.now;
        let fresh = self.new_run();
        let Some(Slot::Active(run)) = self.slots.get_mut(&cue) else {
            return;
        };
        if run.is_broken() || run.stop_end.is_some() {
            return;
        }
        let (
            Phase::Action { start, .. },
            Voice::Started {
                at: started,
                from,
                first,
            },
        ) = (run.phase, run.voice)
        else {
            return;
        };
        let at = run.commit(now);
        let from_run = run.run;
        run.run = fresh;
        let position = match run.paused_at {
            // Paused: the position stands where it froze; the resume plays on from there.
            Some(paused) => {
                run.voice = Voice::Started {
                    at: started,
                    from,
                    first,
                };
                if replan {
                    run.length = None;
                    let end = run.end_after_a_move();
                    run.phase = Phase::Action { start, end };
                }
                run.position(paused)
            }
            None => {
                let position = run.position(at);
                run.voice = Voice::Started {
                    at,
                    from: position,
                    first: at,
                };
                run.length = None;
                let end = run.end_after_a_move();
                run.phase = Phase::Action { start, end };
                position
            }
        };
        cx.out.push(Action::RelocateVoice {
            cue,
            run: fresh,
            from: from_run,
            at,
            position,
        });
        // A devamp is answered or none was sent (`device_moved` holds the move until then): an
        // answered one keeps its leave deadline, and the binary gives the moved voice that
        // leave from the old voice's, so nothing is sent again.
        regive_levels(cue, run, at, None, cx);
        if matches!(run.phase, Phase::Action { end: None, .. }) {
            self.end_moved(cue, now);
        }
    }

    /// The voice of `cue`'s preview is replaced in step, from where it is (a paused one stays
    /// paused): by one at the rate its cue has now.
    fn replace_preview(&mut self, cue: CueId, cx: &mut Ctx) {
        let fresh = self.new_preview_run();
        let Some(preview) = self.previews.get_mut(&cue) else {
            return;
        };
        let at = cx.now.max(preview.started);
        let here = preview.paused_at.unwrap_or(at);
        let position = (preview.offset).saturating_add(here.saturating_sub(preview.started));
        cx.out.push(Action::RelocateVoice {
            cue,
            run: fresh,
            from: preview.run,
            at,
            position,
        });
        preview.run = fresh;
        if preview.paused_at.is_none() {
            preview.started = at;
            preview.offset = position;
        }
    }

    /// A preview of `cue` (the cue's own) jumps to `to`, playing or paused.
    pub(super) fn move_preview(&mut self, cue: CueId, to: MoveTo, cx: &mut Ctx) {
        if !self.previews.contains_key(&cue) {
            return;
        }
        let (position, of, counts) = to.parts();
        let fresh = self.new_preview_run();
        let Some(preview) = self.previews.get_mut(&cue) else {
            return;
        };
        let at = cx.now.max(preview.started);
        cx.out.push(Action::SeekVoice {
            cue,
            run: fresh,
            from: preview.run,
            at,
            position,
            of,
        });
        preview.run = fresh;
        preview.started = at;
        preview.offset = counts;
        // One that is timed is told its end anew.
        preview.ends = None;
    }
}

/// Gives the run's voice, on sample `at`, what Fade cues have set or are still moving by then,
/// and its duck. A voice moved there (`since` is `None`) starts with the model's levels and is
/// given all of it. One that resumes there is given what changed on or after sample `since`: the
/// mixer moves no gain of a paused voice, and the binary no value of its sound's effects, so they
/// are still where they stood on the pause, while the cues that move them went on. What is drawn is
/// not among those: the stage host moves it on the clock, paused or not. A ramp still moving goes on from its value then, with
/// its curve over the frames it has left.
pub(super) fn regive_levels(
    cue: CueId,
    run: &mut Run,
    at: SampleTime,
    since: Option<SampleTime>,
    cx: &mut Ctx,
) {
    let voice: RunId = run.run;
    // The voice goes on at the rate it plays at, and to where that was going: the binary sees to
    // it (`follow_rates`).
    let which = |param: LevelParam, level: &Level| {
        param != LevelParam::Rate && since.is_none_or(|s| !param.is_drawn() && level.end() >= s)
    };
    regive(cue, run, at, which, cx);
    let duck = run.duck;
    let value = duck.value(at);
    let left = duck.start.saturating_add(duck.frames).saturating_sub(at);
    let nothing = match since {
        None => value == 1.0 && !duck.moving(at),
        Some(s) => duck == DuckLevel::NONE || duck.start.saturating_add(duck.frames) < s,
    };
    if nothing {
        return;
    }
    cx.out.push(Action::DuckVoice {
        cue,
        run: voice,
        at,
        gain: value,
        frames: 0,
        cap: duck.cap,
    });
    if duck.moving(at) {
        cx.out.push(Action::DuckVoice {
            cue,
            run: voice,
            at,
            gain: duck.to,
            frames: left,
            cap: duck.cap,
        });
    }
    run.duck = DuckLevel {
        from: value,
        to: duck.to,
        start: at,
        frames: if duck.moving(at) { left } else { 0 },
        cap: duck.cap,
    };
}

/// Frames a Fade's ramp still moves after `at`, if it is moving.
fn moving(level: &Level, at: SampleTime) -> Option<SampleTime> {
    (at < level.end() && level.frames > 0).then(|| level.end() - at)
}

/// Sends the run's voice, on `at`, those values Fade cues have set or are moving that `which`
/// picks: where each is, then the rest of its way. That rest is a ramp of its own, on the whole
/// curve, so the level is that ramp from here on: what a hold or another Fade starts from is what
/// the voice has.
pub(super) fn regive(
    cue: CueId,
    run: &mut Run,
    at: SampleTime,
    which: impl Fn(LevelParam, &Level) -> bool,
    cx: &mut Ctx,
) {
    let voice = run.run;
    // Every value first, then what still moves: each lot is one command to the mixer.
    let mut rest = Vec::new();
    for (&param, level) in run.levels.iter_mut().filter(|(p, l)| which(**p, l)) {
        let now = level.value(at);
        let held = Action::Ramp {
            cue,
            run: voice,
            at,
            param,
            gain: now,
            frames: 0,
            curve: RampCurve::LINEAR,
        };
        cx.out.push(level::with_shape(held, level, now));
        if let Some(frames) = moving(level, at) {
            // A path goes on from the share of the way it has come.
            level.path = (level.path.as_ref())
                .map(|p| p.resumed(p.share_at(at.saturating_sub(level.start))));
            level.from = now;
            level.start = at;
            level.frames = frames;
            let ramp = Action::Ramp {
                cue,
                run: voice,
                at,
                param,
                gain: level.to,
                frames,
                curve: level.curve.clone(),
            };
            rest.push(level::with_shape(ramp, level, now));
        }
    }
    cx.out.extend(rest);
}
