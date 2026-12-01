// SPDX-License-Identifier: GPL-3.0-or-later

//! A Video cue's time and loops (VID-07; QLab 5 manual p. 214: as an Audio cue's, plus hold at
//! end): start and end trims, slice markers with play counts (a number of times, until devamped, or skipped), the
//! integrated fade in and out, and whether the last frame stays up when the picture ends.
//!
//! Stored in the Video cue's kind (file format §5, the same field names as an Audio cue's).
//! The engine plans a run from them as it plans an Audio cue's and sends the stage host the
//! plan as [`PlanPass`]es (docs/protocol.md, "Stage host link"); [`plan_point`] and
//! [`fade_factor`] are how the stage host and the engine's progress both read a plan, so the
//! two always agree on where a picture is and how opaque.

use serde::{Deserialize, Serialize};

use crate::cue::{FadeCurve, FadeSpec, MAX_TIME, PlayCount, SliceMarker};
use crate::cue_engine::curve_shape;

/// A Video cue's time and loops, stored as fields of its kind; a field missing from a file is
/// its default (the whole file, played once, no fades, not held).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoTiming {
    /// Trim in point, seconds from the start of the file.
    pub start_time: f64,
    /// Trim out point; `None` = end of file.
    pub end_time: Option<f64>,
    /// Opacity rises over this from the start of the cue's action.
    pub fade_in: FadeSpec,
    /// Opacity falls over this to the end of the cue's action (none while it loops for ever).
    pub fade_out: FadeSpec,
    /// Slice markers, as an Audio cue's.
    pub slices: Vec<SliceMarker>,
    /// How the slice after the last marker plays.
    pub last_slice_play_count: PlayCount,
    /// At its last frame the picture stays up and the cue stays active until stopped; off, the
    /// cue ends there and its picture leaves the stage.
    pub hold_at_end: bool,
}

impl Default for VideoTiming {
    fn default() -> Self {
        let none = FadeSpec {
            duration: 0.0,
            curve: FadeCurve::Linear,
        };
        Self {
            start_time: 0.0,
            end_time: None,
            fade_in: none,
            fade_out: none,
            slices: Vec::new(),
            last_slice_play_count: PlayCount::ONCE,
            hold_at_end: false,
        }
    }
}

/// Most passes one picture plan carries: as many as an audio slice table.
pub const MAX_PLAN_PASSES: usize = 256;

/// One entry of a picture's plan: file seconds `from..from + length` played `plays` times in a
/// row (0: until devamped).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanPass {
    pub from: f64,
    pub length: f64,
    pub plays: u32,
}

impl PlanPass {
    fn ok(&self) -> bool {
        time_ok(self.from) && time_ok(self.length) && self.length > 0.0
    }

    fn end(&self) -> f64 {
        self.from + self.length
    }
}

/// A position or length in seconds: finite, 0 to 24 h.
fn time_ok(t: f64) -> bool {
    t.is_finite() && (0.0..=MAX_TIME).contains(&t)
}

/// How far before the end of the last pass a plan that has ended stands: the frame shown is the
/// last whose time is before the out point, never the one at it.
pub const HOLD_BEFORE_END: f64 = 1e-6;

/// Where a plan is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlanPoint {
    /// Seconds into the file.
    pub position: f64,
    /// Seconds until the pass under way ends (0 once the plan has ended).
    pub left: f64,
    /// Where the picture goes when this pass ends, when that is not straight on (the start of
    /// the loop again, or the slice after a loop): the jump a decoder can get ready for.
    pub next: Option<f64>,
    /// Past the plan's last pass: held just before its end.
    pub ended: bool,
    /// No pass follows the one under way: the plan ends when it does.
    pub last: bool,
    /// How many passes of the plan came before this one (every play of every entry): a new
    /// number is a new pass, so a seam is known as one however near the frames on each side.
    pub pass: u64,
}

/// Where `plan` is `elapsed` seconds after it starts playing. An empty plan has no position.
pub fn plan_point(plan: &[PlanPass], elapsed: f64) -> Option<PlanPoint> {
    let last = plan.last()?;
    let mut left = if elapsed.is_finite() {
        elapsed.max(0.0)
    } else {
        0.0
    };
    let mut before = 0.0f64;
    for (i, pass) in plan.iter().enumerate() {
        let after = plan.get(i + 1).map(|p| p.from);
        let whole = match pass.plays {
            0 => f64::INFINITY,
            n => pass.length * f64::from(n),
        };
        if left < whole {
            let pass_no = (left / pass.length).floor();
            let within = (left - pass_no * pass.length).clamp(0.0, pass.length);
            let more = pass.plays == 0 || pass_no + 1.0 < f64::from(pass.plays);
            let next = if more {
                Some(pass.from)
            } else {
                after.filter(|&a| (a - pass.end()).abs() > HOLD_BEFORE_END)
            };
            return Some(PlanPoint {
                position: pass.from + within,
                left: pass.length - within,
                next,
                ended: false,
                last: !more && after.is_none(),
                // A float-to-int cast saturates.
                pass: (before + pass_no) as u64,
            });
        }
        left -= whole;
        before += f64::from(pass.plays);
    }
    Some(PlanPoint {
        position: (last.end() - HOLD_BEFORE_END).max(last.from),
        left: 0.0,
        next: None,
        ended: true,
        last: true,
        pass: before as u64,
    })
}

/// Seconds `plan` plays; `None` if it loops for ever.
pub fn plan_length(plan: &[PlanPass]) -> Option<f64> {
    plan.iter().try_fold(0.0, |acc, p| match p.plays {
        0 => None,
        n => Some(acc + p.length * f64::from(n)),
    })
}

/// A picture's integrated fades, in seconds of its cue's action.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PictureFades {
    pub fade_in: FadeSpec,
    pub fade_out: FadeSpec,
    /// Where the action ends (the fade out ends there); `None` while it loops for ever.
    pub end: Option<f64>,
    /// The fade out restarted part way, as its sound's is; `None`: the plain fade out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart: Option<FadeRestart>,
}

/// A picture's fade out changed part way, as the sound's built-in fade out restarts when its
/// end changes under it (a devamp's jump, a moved end, a hand-over to an edited plan), so
/// picture and sound fall together: `before` up to `since` seconds into the action, `after`
/// from there.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FadeRestart {
    pub since: f64,
    pub before: FadeFall,
    pub after: FadeFall,
}

impl FadeRestart {
    fn ok(&self) -> bool {
        time_ok(self.since) && self.before.ok() && self.after.ok()
    }
}

/// A fade out as one stretch: `from` until the last `len` seconds before `end`, then falling
/// on the fade out's curve to 0 at `end`; `from` throughout while there is no end (a loop
/// played until devamped). The plain fade out is `from` 1 over its length.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FadeFall {
    pub from: f64,
    pub len: f64,
    pub end: Option<f64>,
}

impl FadeFall {
    fn ok(&self) -> bool {
        self.from.is_finite()
            && (0.0..=1.0).contains(&self.from)
            && time_ok(self.len)
            && self.end.is_none_or(time_ok)
    }

    /// Its level `action` seconds into the action, on `curve`.
    pub fn at(&self, curve: FadeCurve, action: f64) -> f64 {
        match self.end {
            None => self.from,
            Some(end) if self.len > 0.0 => {
                self.from * curve_shape(curve, (end - action) / self.len)
            }
            Some(end) if action < end => self.from,
            Some(_) => 0.0,
        }
    }
}

impl PictureFades {
    /// No fades.
    pub const NONE: Self = Self {
        fade_in: FadeSpec {
            duration: 0.0,
            curve: FadeCurve::Linear,
        },
        fade_out: FadeSpec {
            duration: 0.0,
            curve: FadeCurve::Linear,
        },
        end: None,
        restart: None,
    };

    fn ok(&self) -> bool {
        time_ok(self.fade_in.duration)
            && time_ok(self.fade_out.duration)
            && self.end.is_none_or(time_ok)
            && self.restart.as_ref().is_none_or(FadeRestart::ok)
    }
}

/// How much of its opacity a picture has `action` seconds into its cue's action: rising on the
/// fade-in's curve from the action's start, falling on the fade-out's to its end (the time
/// reverse of the rise, or its restart), the two multiplied where they overlap. 0 to 1.
pub fn fade_factor(fades: &PictureFades, action: f64) -> f64 {
    let action = if action.is_finite() { action } else { 0.0 };
    let rise = match fades.fade_in.duration {
        d if d > 0.0 => curve_shape(fades.fade_in.curve, action / d),
        _ => 1.0,
    };
    (rise * fade_out_factor(fades, action)).clamp(0.0, 1.0)
}

/// The fade out's part of [`fade_factor`] `action` seconds into the action.
fn fade_out_factor(fades: &PictureFades, action: f64) -> f64 {
    let action = if action.is_finite() { action } else { 0.0 };
    fade_out_in_force(fades, action)
        .at(fades.fade_out.curve, action)
        .clamp(0.0, 1.0)
}

/// The stretch of the fade out in force `action` seconds into the action: the plain one (full
/// level throughout with no fade out), or as its restart says.
fn fade_out_in_force(fades: &PictureFades, action: f64) -> FadeFall {
    match fades.restart {
        Some(r) if action >= r.since => r.after,
        Some(r) => r.before,
        None if fades.fade_out.duration > 0.0 => FadeFall {
            from: 1.0,
            len: fades.fade_out.duration,
            end: fades.end,
        },
        None => FadeFall {
            from: 1.0,
            len: 0.0,
            end: None,
        },
    }
}

/// `fades` with the action's end becoming `end` (`None`: it loops for ever) `since` seconds
/// into the action, the fade out from there `after` (`None`: the rule its sound's fade out
/// follows when its end changes, [`fade_out_restart`]). Up to `since` the fade out stays as it
/// was, so a change dated ahead (a devamp leaving its loop at the end of the pass) leaves the
/// frames before it alone.
pub fn fades_ending(
    fades: &PictureFades,
    since: f64,
    end: Option<f64>,
    after: Option<FadeFall>,
) -> PictureFades {
    let since = if since.is_finite() {
        since.clamp(0.0, MAX_TIME)
    } else {
        0.0
    };
    let end = end.map(|e| e.min(MAX_TIME));
    let mut out = PictureFades {
        end,
        restart: None,
        ..*fades
    };
    if fades.fade_out.duration <= 0.0 {
        return out;
    }
    let before = fade_out_in_force(fades, since);
    let after = after.unwrap_or_else(|| fade_out_restart(fades, since, end));
    out.restart = Some(FadeRestart {
        since,
        before,
        after,
    });
    out
}

/// The fade out from `since` seconds into the action when the action's end becomes `end`
/// there, by the rule the sound's built-in fade out follows, so the two never step apart: from
/// the level it has then it falls to 0 on the new end (holding while there is none); at full
/// level it is the plain fade out to the new end unless that would already be under way.
fn fade_out_restart(fades: &PictureFades, since: f64, end: Option<f64>) -> FadeFall {
    restart_after(fades, since, end, 0.0)
}

/// The fade out from `since` seconds into the action of a picture that takes on a new plan
/// there (its cue's slices edited while it is paused, or with no sound to hand the plan to),
/// ending `end`, by the rule a sound taking over from another follows: as
/// [`fade_out_restart`], a restart below full level holding (before its last stretch) as long
/// again as it would have held.
pub fn taken_over_fall(fades: &PictureFades, since: f64, end: Option<f64>) -> FadeFall {
    let before = fade_out_in_force(fades, since);
    let from = fade_out_factor(fades, since);
    let hold = match before.end {
        Some(e) if from < 1.0 => (e - since - before.len).max(0.0),
        _ => 0.0,
    };
    restart_after(fades, since, end, hold)
}

/// [`fade_out_restart`] with the level held `hold` seconds from `since` before it falls.
fn restart_after(fades: &PictureFades, since: f64, end: Option<f64>, hold: f64) -> FadeFall {
    let d = fades.fade_out.duration;
    let from = fade_out_factor(fades, since);
    match end.map(|e| (e - since - hold).max(0.0)) {
        Some(left) if from < 1.0 || left < d => FadeFall {
            from,
            len: left.min(MAX_TIME),
            end,
        },
        None if from < 1.0 => FadeFall {
            from,
            len: 0.0,
            end: None,
        },
        _ => FadeFall {
            from: 1.0,
            len: d,
            end,
        },
    }
}

/// Whether a plan and its fades are within the link's limits: at most [`MAX_PLAN_PASSES`]
/// passes, each in the file's 24 h and of some length, the fades and action time likewise.
pub fn picture_run_ok(plan: &[PlanPass], action: f64, fades: &PictureFades) -> bool {
    plan.len() <= MAX_PLAN_PASSES && plan.iter().all(PlanPass::ok) && time_ok(action) && fades.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pass(from: f64, length: f64, plays: u32) -> PlanPass {
        PlanPass {
            from,
            length,
            plays,
        }
    }

    fn at(plan: &[PlanPass], t: f64) -> PlanPoint {
        plan_point(plan, t).unwrap()
    }

    #[test]
    fn a_trimmed_range_played_once_maps_straight_and_holds_before_its_end() {
        let plan = [pass(1.0, 2.0, 1)];
        let p = at(&plan, 0.5);
        assert_eq!(
            (p.position, p.left, p.next, p.ended),
            (1.5, 1.5, None, false)
        );
        let end = at(&plan, 2.0);
        assert!(end.ended);
        assert!(end.position < 3.0 && end.position > 2.999);
        assert!(at(&plan, 1e9).ended);
        assert_eq!(plan_length(&plan), Some(2.0));
        assert!(plan_point(&[], 1.0).is_none());
    }

    #[test]
    fn a_play_count_repeats_the_range_and_says_where_each_pass_goes_next() {
        let plan = [pass(1.0, 2.0, 3)];
        // In the first pass the next pass starts at the in point again.
        let p = at(&plan, 1.9);
        assert!((p.position - 2.9).abs() < 1e-12);
        assert_eq!(p.next, Some(1.0));
        // On the seam: the next pass's first frame.
        assert_eq!(at(&plan, 2.0).position, 1.0);
        assert_eq!(at(&plan, 4.5).position, 1.5);
        let passes: Vec<u64> = [0.5, 1.99, 2.0, 4.1, 9.0]
            .map(|t| at(&plan, t).pass)
            .to_vec();
        assert_eq!(
            passes,
            vec![0, 0, 1, 2, 3],
            "each pass numbered, the end after them"
        );
        // The last pass goes nowhere: the plan ends.
        assert_eq!(at(&plan, 5.0).next, None);
        let last = [0.5, 3.9, 4.0, 6.0].map(|t| at(&plan, t).last);
        assert_eq!(last, [false, false, true, true], "only the last pass is");
        assert!(at(&plan, 6.0).ended);
        assert_eq!(plan_length(&plan), Some(6.0));
    }

    #[test]
    fn an_infinite_loop_never_ends_and_a_slice_after_a_loop_is_a_jump() {
        let plan = [pass(0.0, 1.0, 1), pass(1.0, 0.5, 0)];
        // Straight on from the first slice into the loop: no jump, and not the plan's end.
        assert_eq!(at(&plan, 0.9).next, None);
        assert!(!at(&plan, 0.9).last && !at(&plan, 1000.25).last);
        let p = at(&plan, 1000.25);
        assert!((p.position - 1.25).abs() < 1e-9);
        assert_eq!(p.next, Some(1.0));
        assert!(!p.ended);
        assert_eq!(plan_length(&plan), None);
        // A slice that continues elsewhere after a loop (a devamp's continuation) is a jump.
        let after = [pass(1.0, 0.5, 2), pass(1.5, 1.0, 1)];
        assert_eq!(
            at(&after, 0.6).next,
            None,
            "straight on after its last pass"
        );
        let gap = [pass(2.0, 0.5, 1), pass(0.0, 1.0, 1)];
        assert_eq!(at(&gap, 0.1).next, Some(0.0));
    }

    #[test]
    fn fades_rise_from_the_start_and_fall_to_the_end_on_their_curves() {
        let spec = |d| FadeSpec {
            duration: d,
            curve: FadeCurve::Linear,
        };
        let fades = PictureFades {
            fade_in: spec(1.0),
            fade_out: spec(2.0),
            end: Some(10.0),
            restart: None,
        };
        assert_eq!(fade_factor(&fades, 0.0), 0.0);
        assert_eq!(fade_factor(&fades, 0.5), 0.5);
        assert_eq!(fade_factor(&fades, 5.0), 1.0);
        assert_eq!(fade_factor(&fades, 9.0), 0.5);
        assert_eq!(fade_factor(&fades, 10.0), 0.0);
        assert_eq!(fade_factor(&fades, 12.0), 0.0, "held at the end, faded out");
        // Looping for ever: no fade out.
        let looping = PictureFades { end: None, ..fades };
        assert_eq!(fade_factor(&looping, 1e6), 1.0);
        assert_eq!(fade_factor(&PictureFades::NONE, 0.0), 1.0);
        assert_eq!(fade_factor(&fades, f64::NAN), 0.0);
    }

    fn linear(duration: f64) -> FadeSpec {
        FadeSpec {
            duration,
            curve: FadeCurve::Linear,
        }
    }

    fn fading_out(d: f64, end: Option<f64>) -> PictureFades {
        PictureFades {
            fade_out: linear(d),
            end,
            ..PictureFades::NONE
        }
    }

    fn near(got: f64, want: f64) -> bool {
        (got - want).abs() < 1e-12
    }

    /// A loop left with less than the fade out after it (a devamp's jump): full level to the
    /// jump, then from there to 0 on the new end, never a step down at the jump.
    #[test]
    fn a_loop_left_with_less_than_the_fade_out_restarts_from_full_level_there() {
        let looping = fading_out(2.0, None);
        let left = fades_ending(&looping, 5.0, Some(6.0), None);
        for (t, want) in [(4.0, 1.0), (4.999, 1.0), (5.0, 1.0), (5.5, 0.5), (6.0, 0.0)] {
            assert!(
                near(fade_factor(&left, t), want),
                "{t}: {}",
                fade_factor(&left, t)
            );
        }
        // With more than the fade out left, the plain fade out to the new end.
        let plain = fades_ending(&looping, 5.0, Some(9.0), None);
        for (t, want) in [(5.0, 1.0), (7.0, 1.0), (8.0, 0.5), (9.0, 0.0)] {
            assert!(near(fade_factor(&plain, t), want), "{t}");
        }
    }

    /// An end moved later while the fade out is under way: the frames before the change keep
    /// the old fade, and from it the picture falls on from its level to the new end.
    #[test]
    fn an_end_moved_during_the_fade_out_falls_on_from_its_level() {
        let fades = fading_out(2.0, Some(10.0));
        let moved = fades_ending(&fades, 9.0, Some(12.0), None);
        for (t, want) in [(8.5, 0.75), (9.0, 0.5), (10.5, 0.25), (12.0, 0.0)] {
            assert!(
                near(fade_factor(&moved, t), want),
                "{t}: {}",
                fade_factor(&moved, t)
            );
        }
    }

    /// A loop set during the fade out holds the level it reached while the loop plays; the
    /// devamp that ends it falls on from there, the hold kept up to its jump.
    #[test]
    fn a_loop_set_during_the_fade_out_holds_its_level_until_a_devamp_ends_it() {
        let fades = fading_out(2.0, Some(10.0));
        let looping = fades_ending(&fades, 9.0, None, None);
        for (t, want) in [(8.0, 1.0), (9.0, 0.5), (100.0, 0.5)] {
            assert!(near(fade_factor(&looping, t), want), "{t}");
        }
        let left = fades_ending(&looping, 20.0, Some(21.0), None);
        for (t, want) in [(15.0, 0.5), (20.0, 0.5), (20.5, 0.25), (21.0, 0.0)] {
            assert!(
                near(fade_factor(&left, t), want),
                "{t}: {}",
                fade_factor(&left, t)
            );
        }
    }

    /// The fade out a hand-over gives (its sound's) is taken as it is from its sample; with no
    /// fade out there is nothing to restart.
    #[test]
    fn a_given_fade_out_is_followed_from_its_sample_and_none_without_a_fade_out() {
        let fades = fading_out(2.0, Some(10.0));
        let after = FadeFall {
            from: 0.5,
            len: 4.0,
            end: Some(13.0),
        };
        let handed = fades_ending(&fades, 9.0, Some(13.0), Some(after));
        for (t, want) in [
            (8.5, 0.75),
            (9.0, 0.5),
            (11.0, 0.25),
            (12.0, 0.125),
            (13.0, 0.0),
        ] {
            assert!(near(fade_factor(&handed, t), want), "{t}");
        }
        let none = fades_ending(&PictureFades::NONE, 1.0, Some(2.0), None);
        assert_eq!(none.restart, None);
        assert_eq!(fade_factor(&none, 2.0), 1.0);
    }

    /// A picture taking on a new plan goes on from its level, a restart that still holds
    /// holding as long again first, as a sound taking over does; at full level with more than
    /// the fade out left, the plain fade out.
    #[test]
    fn a_new_plan_taken_on_goes_on_from_the_level_and_keeps_a_restarts_hold() {
        let fades = fading_out(2.0, Some(10.0));
        let plain = taken_over_fall(&fades, 9.0, Some(12.0));
        assert_eq!(
            (plain.from, plain.len, plain.end),
            (0.5, 3.0, Some(12.0)),
            "from its level"
        );
        // A restart of 0.5 over its last 2 s of 6 left: it holds 4 s, then falls.
        let held = fades_ending(
            &fades,
            9.0,
            Some(15.0),
            Some(FadeFall {
                from: 0.5,
                len: 2.0,
                end: Some(15.0),
            }),
        );
        let fall = taken_over_fall(&held, 10.0, Some(20.0));
        assert_eq!(
            (fall.from, fall.len),
            (0.5, 7.0),
            "held to 13 s, then 7 s to 20 s"
        );
        let full = taken_over_fall(&fading_out(2.0, Some(10.0)), 1.0, Some(30.0));
        assert_eq!((full.from, full.len), (1.0, 2.0), "the plain fade out");
    }

    #[test]
    fn runs_outside_the_limits_are_refused() {
        let ok = [pass(0.0, 1.0, 0)];
        assert!(picture_run_ok(&ok, 0.0, &PictureFades::NONE));
        for bad in [
            pass(f64::NAN, 1.0, 1),
            pass(0.0, 0.0, 1),
            pass(-1.0, 1.0, 1),
            pass(0.0, MAX_TIME * 2.0, 1),
        ] {
            assert!(!picture_run_ok(&[bad], 0.0, &PictureFades::NONE), "{bad:?}");
        }
        assert!(!picture_run_ok(&ok, f64::INFINITY, &PictureFades::NONE));
        let many = vec![pass(0.0, 1.0, 1); MAX_PLAN_PASSES + 1];
        assert!(!picture_run_ok(&many, 0.0, &PictureFades::NONE));
        let fades = PictureFades {
            end: Some(-1.0),
            ..PictureFades::NONE
        };
        assert!(!picture_run_ok(&ok, 0.0, &fades));
    }
}
