// SPDX-License-Identifier: GPL-3.0-or-later

//! Live fade preview: while it is on for a workspace, an edit of a Fade cue's levels or picture
//! values is at once seen and heard on its target when the target is playing. The target goes
//! to the Fade's values over the 10 ms edit ramp, as a level edit does, and keeps them as
//! levels no Fade owns: a later Fade of the target starts from them and an edit of the
//! target's own levels takes them over.
//!
//! Only an edit does anything: switching the preview on, a new Fade cue, or a Fade that is
//! running (it keeps what it started with) change nothing. A target that is not playing is
//! left alone, the edit only stored.

use std::collections::BTreeMap;

use crate::cue::{Cue, CueKind, FadeLevels, FadeMode};
use crate::fade_curve::RampCurve;
use crate::fade_path::FadePath;
use crate::model::{CueId, Workspace};
use crate::video_geometry::FadeGeometry;

use super::level::{self, Level, LevelParam};
use super::run::{Slot, Voice};
use super::types::Action;
use super::{Ctx, CueEngine};

/// What of a Fade cue the preview follows: a change in it is an edit to preview.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Seen {
    target: Option<CueId>,
    mode: FadeMode,
    levels: FadeLevels,
    picture: FadeGeometry,
}

/// A Fade cue as the preview follows it.
fn seen_of(cue: &Cue) -> Option<(CueId, Seen)> {
    let CueKind::Fade {
        levels,
        mode,
        geometry,
        ..
    } = &cue.kind
    else {
        return None;
    };
    Some((
        cue.id,
        Seen {
            // A Fade aimed at a patch keeps its cue for switching back, but acts on no cue.
            target: cue.kind.target(),
            mode: *mode,
            levels: levels.clone(),
            picture: **geometry,
        },
    ))
}

impl CueEngine {
    /// Turns the workspace's live fade preview on or off. Turning it on takes note of the Fade
    /// cues of `ws` as they are now, so only edits after this are previewed, whenever the next
    /// call to `handle` comes.
    pub fn set_live_fade_preview(&mut self, ws: &Workspace, on: bool) {
        if on == self.preview_seen.is_some() {
            return;
        }
        self.preview_seen = on.then(|| ws.cues().filter_map(seen_of).collect());
        self.preview_limits = on.then(|| ws.settings.limits());
    }

    /// Whether the live fade preview is on.
    pub fn live_fade_preview(&self) -> bool {
        self.preview_seen.is_some()
    }

    /// Previews the Fade cues edited since the last call (after the call's edits are followed).
    /// One comparison per Fade cue in the workspace, only when the preview is on and the model
    /// changed.
    pub(super) fn follow_fade_preview(&mut self, cx: &mut Ctx) {
        let Some(mut seen) = self.preview_seen.take() else {
            return;
        };
        // A change of the workspace's level limits clamps the levels of Fade cues (and its undo
        // puts them back): not an edit of the Fade, so the baseline moves silently.
        let limits = cx.ws.settings.limits();
        let limits_moved = self.preview_limits.is_some_and(|was| was != limits);
        self.preview_limits = Some(limits);
        let mut now_seen = BTreeMap::new();
        for cue in cx.ws.cues() {
            let Some((_, key)) = seen_of(cue) else {
                continue;
            };
            let previous = seen.remove(&cue.id);
            // A Fade that is running keeps what it started with.
            let running = matches!(self.slots.get(&cue.id), Some(Slot::Active(_)));
            if !limits_moved && previous.as_ref().is_some_and(|p| *p != key) && !running {
                self.preview_edit(&key, cx);
            }
            now_seen.insert(cue.id, key);
        }
        self.preview_seen = Some(now_seen);
    }

    /// Moves the playing target of an edited Fade to the Fade's values.
    fn preview_edit(&mut self, fade: &Seen, cx: &mut Ctx) {
        // A relative Fade moves by its amounts, which a preview would stack at every edit.
        if fade.mode == FadeMode::Relative {
            return;
        }
        let Some(target) = fade.target else { return };
        let ws = cx.ws;
        let Some(cue) = ws.find_cue(target) else {
            return;
        };
        if !matches!(
            cue.kind,
            CueKind::Audio { .. } | CueKind::Video { .. } | CueKind::Text { .. }
        ) {
            return;
        }
        let limits = ws.settings.limits();
        let rate = self.config.sample_rate().get();
        let frames = level::edit_frames(rate);
        let before = self.own_state(target);
        let Some(Slot::Active(run)) = self.slots.get_mut(&target) else {
            return;
        };
        let Voice::Started {
            at: started, first, ..
        } = run.voice
        else {
            return;
        };
        if run.broken.is_some() {
            return;
        }
        let at = run.commit(cx.now.max(started));
        let base = cue.kind.levels();
        let outputs = level::cue_outputs(ws, &cue.kind);
        for (param, gain) in
            level::fade_targets(&fade.levels, &cue.kind, outputs, Some(limits), true)
        {
            let from = run
                .levels
                .get(&param)
                .map(|l| l.value(at))
                .or_else(|| base.and_then(|b| level::model_gain(b, param, outputs)))
                .unwrap_or(0.0);
            let ramp = if at <= first { 0 } else { frames };
            let (heard_frames, heard_curve) =
                level::heard(at, ramp, &RampCurve::LINEAR, first, rate);
            cx.out.push(Action::Ramp {
                cue: target,
                run: run.run,
                at,
                param,
                gain,
                frames: ramp,
                curve: RampCurve::LINEAR,
            });
            run.levels.insert(
                param,
                Level {
                    owner: None,
                    cause: None,
                    from,
                    to: gain,
                    start: at,
                    frames: heard_frames,
                    curve: heard_curve,
                    turn: None,
                    path: None,
                },
            );
        }
        if let CueKind::Video { geometry, .. } | CueKind::Text { geometry, .. } = &cue.kind {
            let moves = super::fade::picture_moves(
                run,
                geometry,
                &fade.picture,
                &FadePath::default(),
                false,
                (at, 0),
            );
            // Nothing has been seen yet on the voice's own first sample: at once, as a level's.
            let ramp = if at <= first { 0 } else { frames };
            for m in moves {
                let param = LevelParam::Picture(m.param);
                let (from, to) = (m.from as f32, m.to as f32);
                let level = Level {
                    owner: None,
                    cause: None,
                    from,
                    to,
                    start: at,
                    frames: ramp,
                    curve: RampCurve::LINEAR,
                    turn: m.turn,
                    path: None,
                };
                let ramp = Action::Ramp {
                    cue: target,
                    run: run.run,
                    at,
                    param,
                    gain: to,
                    frames: ramp,
                    curve: RampCurve::LINEAR,
                };
                cx.out.push(level::with_shape(ramp, &level, from));
                run.levels.insert(param, level);
                if run.geometry.is_none() {
                    run.geometry = Some(*geometry);
                }
            }
        }
        self.report(target, before, at, cx);
    }
}
