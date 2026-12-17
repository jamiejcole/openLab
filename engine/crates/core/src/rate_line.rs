// SPDX-License-Identifier: GPL-3.0-or-later

//! The rate a run plays at as a Fade cue moves it (AUD-13): from time to time of the run's own
//! clock, so every place its sound and picture are in their plan is worked out from one line.
//!
//! Times are seconds of the run's clock (0 at its start), and *plan* times seconds of its slice
//! plan as the file has them, loops unrolled: at rate 2 a run moves on 2 plan seconds a second.

use serde::{Deserialize, Serialize};

use crate::cue::MAX_TIME;
use crate::playback_rate::{MAX_PLAYBACK_RATE, MIN_PLAYBACK_RATE, rate_ok};

/// Most points of a line.
pub const MAX_RATE_POINTS: usize = 512;
/// Pieces a ramp is drawn in: the rate runs straight across each.
const RAMP_PIECES: u32 = 256;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Point {
    at: f64,
    rate: f64,
    /// The plan time reached by `at`.
    into: f64,
}

/// A rate over time: straight from point to point, the last one's from there on. Serialised as
/// its `[seconds, rate]` points; one that cannot be such a line is refused.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Vec<[f64; 2]>", into = "Vec<[f64; 2]>")]
pub struct RateLine {
    /// Never empty; the first is at 0.
    points: Vec<Point>,
}

impl From<RateLine> for Vec<[f64; 2]> {
    fn from(l: RateLine) -> Self {
        l.points.iter().map(|p| [p.at, p.rate]).collect()
    }
}

impl TryFrom<Vec<[f64; 2]>> for RateLine {
    type Error = &'static str;

    fn try_from(given: Vec<[f64; 2]>) -> Result<Self, Self::Error> {
        if given.len() > MAX_RATE_POINTS {
            return Err("too many points of a rate");
        }
        let in_order = given
            .windows(2)
            .all(|w| matches!(w, [[a, _], [b, _]] if a <= b));
        let fine = |&[at, rate]: &[f64; 2]| (0.0..=MAX_TIME).contains(&at) && rate_ok(rate);
        if !in_order || !given.iter().all(fine) || given.first().is_none_or(|p| p[0] != 0.0) {
            return Err("not a rate over time");
        }
        Ok(Self::of(given.into_iter().map(|[at, rate]| (at, rate))))
    }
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

    /// This line as far as `at`, then `next` (from its start): the plan time reached by `at` is
    /// kept, how it was reached is not.
    #[must_use]
    pub fn then(&self, at: f64, next: &RateLine) -> Self {
        let at = if at.is_finite() { at.max(0.0) } else { 0.0 };
        if at == 0.0 {
            return next.clone();
        }
        // The rates of a line are in range, so their mean is.
        let mean = hold(self.plan_at(at) / at);
        Self::of(
            [(0.0, mean), (at, mean)]
                .into_iter()
                .chain(next.points.iter().map(|p| (at + p.at, p.rate))),
        )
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

    /// The rate from `t` on, if it does not change any more.
    pub fn steady_from(&self, t: f64) -> Option<f64> {
        let last = self.points.last()?;
        (last.at <= t).then_some(last.rate)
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
        assert_eq!(line.steady_from(3.0), Some(2.0));
        assert_eq!(line.steady_from(2.9), None);
        for i in 0..100 {
            let t = f64::from(i) * 0.05;
            assert!((line.clock_at(line.plan_at(t)) - t).abs() < 1e-9, "{t}");
        }
    }

    #[test]
    fn a_line_goes_on_into_another_and_can_be_taken_up_part_way() {
        let first = RateLine::ramp(2.0, |s| 1.0 + s);
        let line = first.then(1.0, &RateLine::ramp(1.0, |s| 1.5 - s));
        assert!((line.plan_at(1.0) - first.plan_at(1.0)).abs() < 1e-9);
        assert!((line.rate_at(1.0) - 1.5).abs() < 1e-9);
        assert!((line.rate_at(5.0) - 0.5).abs() < 1e-9);
        let rest = line.from(1.5);
        assert!((rest.plan_at(2.0) - (line.plan_at(3.5) - line.plan_at(1.5))).abs() < 1e-6);
        // At once: a step.
        let step = RateLine::steady(1.0).then(2.0, &RateLine::ramp(0.0, |_| 33.0));
        assert!((step.plan_at(3.0) - 35.0).abs() < 1e-9);
        assert!((step.clock_at(35.0) - 3.0).abs() < 1e-9);
    }

    #[test]
    fn only_points_that_make_a_rate_over_time_are_taken() {
        let read = |s: &str| serde_json::from_str::<RateLine>(s);
        let line = read("[[0,1],[2,3]]").unwrap();
        assert_eq!(
            serde_json::to_string(&line).unwrap(),
            "[[0.0,1.0],[2.0,3.0]]"
        );
        for bad in [
            "[]",
            "[[1,1]]",
            "[[0,1],[2,3],[1,3]]",
            "[[0,0]]",
            "[[0,-1]]",
            "[[0,34]]",
            "[[0,1],[1e300,1]]",
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
        let many = vec![[0.0, 1.0]; MAX_RATE_POINTS + 1];
        assert!(RateLine::try_from(many).is_err());
        assert_eq!(RateLine::ramp(f64::NAN, |_| f64::NAN).rate_at(0.0), 1.0);
    }
}
