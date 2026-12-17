// SPDX-License-Identifier: GPL-3.0-or-later

//! The rate a run plays at as a Fade cue moves it (AUD-13): from time to time of the run's own
//! clock, so every place its sound and picture are in their plan is worked out from one line.
//!
//! Times are seconds of the run's clock (0 at its start), and *plan* times seconds of its slice
//! plan as the file has them, loops unrolled: at rate 2 a run moves on 2 plan seconds a second.

use serde::{Deserialize, Serialize};

use crate::cue::MAX_TIME;
use crate::fade_curve::RampCurve;
use crate::playback_rate::{MAX_PLAYBACK_RATE, MIN_PLAYBACK_RATE, rate_ok};

/// Pieces a ramp is drawn in: the rate runs straight across each.
const RAMP_PIECES: u32 = 256;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Point {
    at: f64,
    rate: f64,
    /// The plan time reached by `at`.
    into: f64,
}

/// A rate over time: straight from point to point, the last one's from there on.
#[derive(Clone, Debug, PartialEq)]
pub struct RateLine {
    /// Never empty; the first is at 0.
    points: Vec<Point>,
}

impl RateLine {
    /// The line through `points` (in order, the first at 0).
    fn of(points: impl IntoIterator<Item = (f64, f64)>) -> Self {
        let mut out: Vec<Point> = Vec::new();
        for (at, rate) in points {
            let into = out.last().map_or(0.0, |p: &Point| {
                p.into + (at - p.at) * (p.rate + rate) / 2.0
            });
            out.push(Point { at, rate, into });
        }
        Self { points: out }
    }

    /// `rate` all along.
    pub fn steady(rate: f64) -> Self {
        Self::of([(0.0, hold(rate))])
    }

    /// For `lasts` seconds the rate `rate(share)` gives at each share (0 to 1) of them, then the
    /// one it ends on.
    pub fn ramp(lasts: f64, rate: impl Fn(f64) -> f64) -> Self {
        let end = hold(rate(1.0));
        if !(lasts > 0.0 && lasts <= MAX_TIME) {
            return Self::steady(end);
        }
        let n = f64::from(RAMP_PIECES);
        let piece = |i: u32| {
            let share = f64::from(i) / n;
            (lasts * share, hold(rate(share)))
        };
        Self::of((0..RAMP_PIECES).map(piece).chain([(lasts, end)]))
    }

    /// The line from `at` on, its clock 0 then.
    #[must_use]
    pub fn from(&self, at: f64) -> Self {
        let at = if at.is_finite() { at.max(0.0) } else { 0.0 };
        Self::of(
            [(0.0, self.rate_at(at))].into_iter().chain(
                self.points
                    .iter()
                    .filter(|p| p.at > at)
                    .map(|p| (p.at - at, p.rate)),
            ),
        )
    }

    /// The point `t` is at or after, and the one after that.
    fn around(&self, after: impl Fn(&Point) -> bool) -> (Point, Option<Point>) {
        let next = self.points.partition_point(after);
        let here = (self.points.get(next.saturating_sub(1))).copied();
        let none = Point {
            at: 0.0,
            rate: 1.0,
            into: 0.0,
        };
        (here.unwrap_or(none), self.points.get(next).copied())
    }

    /// The rate `t` seconds in.
    pub fn rate_at(&self, t: f64) -> f64 {
        match self.around(|p| p.at <= t) {
            (a, Some(b)) if b.at > a.at => {
                a.rate + (b.rate - a.rate) * ((t - a.at) / (b.at - a.at)).clamp(0.0, 1.0)
            }
            (a, _) => a.rate,
        }
    }

    /// The plan time reached `t` seconds in (none before the start).
    pub fn plan_at(&self, t: f64) -> f64 {
        let t = t.max(0.0);
        let (a, _) = self.around(|p| p.at <= t);
        a.into + (t - a.at).max(0.0) * (a.rate + self.rate_at(t)) / 2.0
    }

    /// When plan time `plan` is reached: the inverse of [`Self::plan_at`].
    pub fn clock_at(&self, plan: f64) -> f64 {
        let plan = plan.max(0.0);
        let (a, b) = self.around(|p| p.into <= plan);
        let left = (plan - a.into).max(0.0);
        let slope = match b {
            Some(b) if b.at > a.at => (b.rate - a.rate) / (b.at - a.at),
            _ => 0.0,
        };
        // The root of `rate t + slope t² / 2 = left` that starts at 0, in the form that keeps
        // its digits whatever the slope.
        let root = (a.rate * a.rate + 2.0 * slope * left).max(0.0).sqrt();
        a.at + 2.0 * left / (a.rate + root)
    }

    /// The fastest it gets from its start on.
    pub fn fastest(&self) -> f64 {
        self.points
            .iter()
            .fold(MIN_PLAYBACK_RATE, |m, p| m.max(p.rate))
    }

    /// The rate it ends on.
    pub fn ends_at(&self) -> f64 {
        self.points.last().map_or(1.0, |p| p.rate)
    }
}

/// Steps a glide's curve is read in: finer than the line's pieces, so the curve is met at each.
const GLIDE_STEPS: u64 = 1 << 16;

/// A Fade cue's glide of a Video cue's rate, which the engine and the stage host read alike so
/// that its picture and its sound go along one line: from `own` seconds of the run's own time
/// (its time playing, pauses left out), where its plan stood at `plan` seconds, the rate goes
/// from `from` to `to` over `lasts` seconds along `curve`, then holds `to`. Before `own` the
/// run is taken to have played at `from`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Glide {
    pub own: f64,
    pub plan: f64,
    pub from: f64,
    pub to: f64,
    pub lasts: f64,
    pub curve: RampCurve,
}

impl Glide {
    /// Every time within 0 to [`MAX_TIME`], both rates in range.
    pub fn ok(&self) -> bool {
        let time = |t: f64| t.is_finite() && (0.0..=MAX_TIME).contains(&t);
        time(self.own)
            && time(self.plan)
            && time(self.lasts)
            && rate_ok(self.from)
            && rate_ok(self.to)
    }

    /// Its line made, to read.
    pub fn warp(&self) -> RateWarp {
        let (from, to, curve) = (self.from, self.to, &self.curve);
        let line = RateLine::ramp(self.lasts, |share| {
            let pos = (share.clamp(0.0, 1.0) * GLIDE_STEPS as f64).round() as u64;
            curve.value(from, to, pos, GLIDE_STEPS)
        });
        RateWarp {
            glide: self.clone(),
            line,
        }
    }
}

/// A [`Glide`] with its line: a run's own time to its plan's, and back.
#[derive(Clone, Debug, PartialEq)]
pub struct RateWarp {
    glide: Glide,
    line: RateLine,
}

impl RateWarp {
    pub fn glide(&self) -> &Glide {
        &self.glide
    }

    /// The plan's time (seconds) at `own` seconds of the run's own time.
    pub fn plan_at(&self, own: f64) -> f64 {
        let g = &self.glide;
        if own >= g.own {
            g.plan + self.line.plan_at(own - g.own)
        } else {
            (g.plan - (g.own - own) * g.from).max(0.0)
        }
    }

    /// The run's own time when its plan reaches `plan` seconds: the inverse of [`Self::plan_at`].
    pub fn own_at(&self, plan: f64) -> f64 {
        let g = &self.glide;
        if plan >= g.plan {
            g.own + self.line.clock_at(plan - g.plan)
        } else {
            (g.own - (g.plan - plan) / g.from).max(0.0)
        }
    }

    /// The rate at `own` seconds of the run's own time.
    pub fn rate_at(&self, own: f64) -> f64 {
        let g = &self.glide;
        if own >= g.own {
            self.line.rate_at(own - g.own)
        } else {
            g.from
        }
    }

    /// The rate it ends on.
    pub fn ends_at(&self) -> f64 {
        self.line.ends_at()
    }

    /// The line from `own` seconds of the run's own time on, its clock 0 there: what a voice
    /// starting there goes along.
    pub fn line_from(&self, own: f64) -> RateLine {
        let g = &self.glide;
        if own >= g.own {
            return self.line.from(own - g.own);
        }
        let ahead = g.own - own;
        RateLine::of(
            [(0.0, g.from)]
                .into_iter()
                .chain(self.line.points.iter().map(|p| (p.at + ahead, p.rate))),
        )
    }
}

fn hold(rate: f64) -> f64 {
    if rate.is_finite() {
        rate.clamp(MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE)
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_straight_ramp_moves_on_by_the_area_under_it_and_the_inverse_finds_the_way_back() {
        let line = RateLine::ramp(3.0, |s| 1.0 + s);
        assert!((line.plan_at(3.0) - 4.5).abs() < 1e-9);
        assert!(
            (line.plan_at(4.0) - 6.5).abs() < 1e-9,
            "2 a second after it"
        );
        assert!((line.rate_at(1.5) - 1.5).abs() < 1e-9);
        assert_eq!(line.ends_at(), 2.0);
        for i in 0..100 {
            let t = f64::from(i) * 0.05;
            assert!((line.clock_at(line.plan_at(t)) - t).abs() < 1e-9, "{t}");
        }
    }

    #[test]
    fn a_line_can_be_taken_up_part_way() {
        let line = RateLine::ramp(2.0, |s| 1.0 + s);
        let rest = line.from(1.5);
        assert!((rest.rate_at(0.0) - 1.75).abs() < 1e-9);
        assert!((rest.plan_at(2.0) - (line.plan_at(3.5) - line.plan_at(1.5))).abs() < 1e-6);
        // At once: a step.
        let step = RateLine::ramp(0.0, |_| 33.0);
        assert!((step.plan_at(1.0) - 33.0).abs() < 1e-9);
        assert!((step.clock_at(33.0) - 1.0).abs() < 1e-9);
    }

    fn glide(own: f64, plan: f64, lasts: f64) -> Glide {
        Glide {
            own,
            plan,
            from: 1.0,
            to: 2.0,
            lasts,
            curve: RampCurve::LINEAR,
        }
    }

    #[test]
    fn a_glide_maps_own_time_to_plan_time_and_back_steady_before_it_and_held_after() {
        let w = glide(4.0, 6.0, 2.0).warp();
        assert!((w.plan_at(2.0) - 4.0).abs() < 1e-9, "at 1 before it");
        // 2 s from 1 to 2 move on 3 s, then 2 a second.
        assert!((w.plan_at(6.0) - 9.0).abs() < 1e-6);
        assert!((w.plan_at(7.0) - 11.0).abs() < 1e-6);
        assert!((w.rate_at(5.0) - 1.5).abs() < 1e-3);
        assert_eq!((w.rate_at(3.0), w.ends_at()), (1.0, 2.0));
        for i in 0..90 {
            let own = f64::from(i) * 0.1;
            assert!((w.own_at(w.plan_at(own)) - own).abs() < 1e-6, "{own}");
        }
        // A voice from 3 s goes 1 s at 1 first; one from 5 s along the rest.
        let early = w.line_from(3.0);
        assert!((early.plan_at(3.0) - (w.plan_at(6.0) - w.plan_at(3.0))).abs() < 1e-6);
        let late = w.line_from(5.0);
        assert!((late.plan_at(2.0) - (w.plan_at(7.0) - w.plan_at(5.0))).abs() < 1e-6);
    }

    #[test]
    fn a_glide_out_of_range_is_not_ok() {
        assert!(glide(0.0, 0.0, 0.0).ok());
        assert!(!glide(-1.0, 0.0, 1.0).ok());
        assert!(!glide(0.0, f64::NAN, 1.0).ok());
        assert!(!glide(0.0, 0.0, f64::INFINITY).ok());
        assert!(
            !Glide {
                to: 40.0,
                ..glide(0.0, 0.0, 1.0)
            }
            .ok()
        );
        assert!(
            !Glide {
                from: 0.0,
                ..glide(0.0, 0.0, 1.0)
            }
            .ok()
        );
        // At once: a step to the rate.
        let step = glide(1.0, 1.0, 0.0).warp();
        assert!((step.plan_at(2.0) - 3.0).abs() < 1e-9);
    }

    #[test]
    fn a_rate_out_of_range_is_held_in_it() {
        assert_eq!(RateLine::ramp(f64::NAN, |_| f64::NAN).rate_at(0.0), 1.0);
        assert_eq!(RateLine::ramp(1.0, |_| 50.0).fastest(), MAX_PLAYBACK_RATE);
    }
}
