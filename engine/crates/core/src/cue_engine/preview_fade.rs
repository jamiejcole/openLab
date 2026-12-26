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
//!
//! An edit of a Network cue's 2D path sends its message with the point that moved or was added
//! (QLab 5 manual p. 369), so the place is seen on what the cue controls as it is dragged. A drag
//! edits faster than the fade itself would send, so the points go out at the cue's own rate: one
//! that comes too soon waits for its turn, and only the newest waits.

use std::collections::BTreeMap;

use crate::cue::{Cue, CueKind, FadeLevels, FadeMode};
use crate::fade_curve::RampCurve;
use crate::fade_path::FadePath;
use crate::model::{CueId, Workspace};
use crate::network_send::NetworkFadeType;
use crate::network_text::NetworkMessage;
use crate::video_geometry::{FadeGeometry, Pair};

use super::level::{self, Level, LevelParam};
use super::run::{Slot, Voice};
use super::time::SampleTime;
use super::types::Action;
use super::{Ctx, CueEngine};

/// What of a cue the preview follows: a change in it is an edit to preview.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Seen {
    Fade(Box<SeenFade>),
    /// The points of a Network cue's 2D fade.
    Path(Vec<Pair>),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct SeenFade {
    target: Option<CueId>,
    mode: FadeMode,
    levels: FadeLevels,
    picture: FadeGeometry,
}

/// A Fade cue, or a Network cue's 2D fade, as the preview follows it.
fn seen_of(cue: &Cue) -> Option<(CueId, Seen)> {
    let seen = match &cue.kind {
        CueKind::Fade {
            levels,
            mode,
            geometry,
            ..
        } => Seen::Fade(Box::new(SeenFade {
            // A Fade aimed at a patch keeps its cue for switching back, but acts on no cue.
            target: cue.kind.target(),
            mode: *mode,
            levels: levels.clone(),
            picture: **geometry,
        })),
        CueKind::Network { send, .. } if send.fade_type == NetworkFadeType::Fade2d => {
            Seen::Path(send.path.points.clone())
        }
        _ => return None,
    };
    Some((cue.id, seen))
}

/// The previewing of one Network cue's path.
#[derive(Clone, Debug)]
pub(super) struct PointPreview {
    /// The earliest sample its next message may go out on.
    pub next: SampleTime,
    /// The newest edited point not sent yet.
    waiting: Option<Pair>,
}

/// The point an edit of a path from `was` to `now` moved or added (the first of several);
/// `None` when it only took points away.
fn edited_point(was: &[Pair], now: &[Pair]) -> Option<Pair> {
    if now.len() < was.len() {
        return None;
    }
    let kept = now.iter().zip(was).take_while(|(n, w)| n == w).count();
    now.get(kept).copied()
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
        self.preview_points.clear();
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
            match (&previous, &key) {
                _ if limits_moved || running => {}
                (Some(was), Seen::Fade(fade)) if *was != key => self.preview_edit(fade, cx),
                (Some(Seen::Path(was)), Seen::Path(points)) => {
                    if let Some(point) = edited_point(was, points) {
                        self.preview_points
                            .entry(cue.id)
                            .or_insert(PointPreview {
                                next: cx.now,
                                waiting: None,
                            })
                            .waiting = Some(point);
                    }
                }
                _ => {}
            }
            now_seen.insert(cue.id, key);
        }
        self.preview_seen = Some(now_seen);
    }

    /// The sample the next waiting point goes out on.
    pub(super) fn next_preview_point(&self) -> Option<SampleTime> {
        self.preview_points
            .values()
            .filter(|p| p.waiting.is_some())
            .map(|p| p.next)
            .min()
    }

    /// Sends the edited points of 2D fades whose turn has come, each in its cue's message.
    pub(super) fn send_preview_points(&mut self, cx: &mut Ctx) {
        if self.preview_points.is_empty() {
            return;
        }
        let mut points = std::mem::take(&mut self.preview_points);
        for (id, preview) in &mut points {
            let at = preview.next.max(cx.now);
            if at > cx.horizon {
                continue;
            }
            let Some(point) = preview.waiting.take() else {
                continue;
            };
            if let Some(step) = self.preview_point(*id, point, at, cx) {
                preview.next = at.saturating_add(step);
            }
        }
        // Forgotten once a new edit could go out at once anyway.
        points.retain(|_, p| p.waiting.is_some() || p.next > cx.now);
        self.preview_points = points;
    }

    /// Sends the message of the Network cue `id` with `point` in it, and gives the samples until
    /// it may send another. A cue that is running (its own messages say where it is), disarmed,
    /// gone or has a problem sends nothing, nor does a point no longer on the path.
    fn preview_point(
        &self,
        id: CueId,
        point: Pair,
        at: SampleTime,
        cx: &mut Ctx,
    ) -> Option<SampleTime> {
        let cue = cx.ws.find_cue(id)?;
        let CueKind::Network {
            destination,
            address,
            args,
            send,
        } = &cue.kind
        else {
            return None;
        };
        if send.fade_type != NetworkFadeType::Fade2d
            || !cx.ws.network_message_type(*destination).is_osc()
            || !send.path.points.contains(&point)
            || matches!(self.slots.get(&id), Some(Slot::Active(_)))
            || !self.is_armed(cue)
            || self.has_problems(id)
        {
            return None;
        }
        let (address, args) = send.fill(address, args, [point.x, point.y]);
        cx.out.push(Action::SendNetwork {
            cue: id,
            at,
            destination: *destination,
            message: NetworkMessage::Osc { address, args },
        });
        let rate = u64::from(self.config.sample_rate().get());
        Some(rate.div_ceil(u64::from(send.fps.max(1))).max(1))
    }

    /// Moves the playing target of an edited Fade to the Fade's values.
    fn preview_edit(&mut self, fade: &SeenFade, cx: &mut Ctx) {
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
        let before = self.state(target);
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
