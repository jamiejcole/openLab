// SPDX-License-Identifier: GPL-3.0-or-later

//! A Fade cue's 2D path (VID-05; QLab 5 manual pp. 243-245): instead of moving its target's
//! picture values along the Curve tab's curve, the Fade moves two of them (translation by
//! default) along a drawn path, evenly by the path's length over the Fade's duration. Stored in
//! the Fade's kind (file format §5 `fade`, `path`); [`PathTrack`] is how the cue engine and the
//! stage host both read a position along it.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::video_geometry::{Axis, Pair, PictureParam};

/// Fewest points a path is followed with: a line. A Path-mode Fade with fewer is broken
/// (`path_too_short`); a new path has none (QLab 5, seen 2026-11-29).
pub const MIN_PATH_POINTS: usize = 2;
/// Most points a path has (QLab gives none; more is refused on every edit path, Q877).
pub const MAX_PATH_POINTS: usize = 1000;
/// Largest path value either way: a point may leave the target's ranges (the target stops at
/// its limit, Q876), but not by so much that the arithmetic loses its meaning.
pub const MAX_PATH_VALUE: f64 = 1.0e7;
/// Straight pieces each smoothed stretch between two points is drawn and followed as.
const SMOOTH_STEPS: usize = 16;

/// What one of a path's two axes moves (QLab 5 manual p. 244; its custom parameters).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathAxis {
    /// Nothing.
    #[default]
    None,
    TranslationX,
    TranslationY,
    /// A turn about the stage's X, Y or Z axis.
    RotationX,
    RotationY,
    RotationZ,
    ScaleX,
    ScaleY,
}

impl PathAxis {
    /// The picture value it moves (a turn is `Rotation`).
    pub fn param(self) -> Option<PictureParam> {
        Some(match self {
            Self::None => return None,
            Self::TranslationX => PictureParam::TranslationX,
            Self::TranslationY => PictureParam::TranslationY,
            Self::RotationX | Self::RotationY | Self::RotationZ => PictureParam::Rotation,
            Self::ScaleX => PictureParam::ScaleX,
            Self::ScaleY => PictureParam::ScaleY,
        })
    }

    /// The stage axis a turn turns about.
    pub fn turn_axis(self) -> Option<Axis> {
        match self {
            Self::RotationX => Some(Axis::X),
            Self::RotationY => Some(Axis::Y),
            Self::RotationZ => Some(Axis::Z),
            _ => None,
        }
    }
}

/// Where the path canvas puts the axes' zero (a drawing aid only).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathOrigin {
    #[default]
    Centre,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// A Fade's path and its settings. A field missing from a file is its default.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FadePath {
    /// The Geometry tab's Curve/Path switch: on, the Fade follows the path.
    pub on: bool,
    /// What the path's x moves (translation x by default).
    pub x: PathAxis,
    /// What the path's y moves (translation y by default).
    pub y: PathAxis,
    /// The points in order, start first, in the two values' own units (pixels, degrees,
    /// times), at most [`MAX_PATH_POINTS`], each ±[`MAX_PATH_VALUE`]. A new path has none.
    pub points: Vec<Pair>,
    /// The canvas's box (a drawing aid: points may lie outside it), 1 to [`MAX_PATH_VALUE`].
    pub width: f64,
    pub height: f64,
    pub origin: PathOrigin,
    /// The share of the duration (0 to 1) the target takes to come onto the path from where it
    /// is; 0 jumps to the start.
    pub merge: f64,
    /// Corners rounded (a curve through the points) or straight lines between them.
    pub smooth: bool,
    /// The Fade goes round again from the start each time it reaches the end, until stopped.
    #[serde(rename = "loop")]
    pub looped: bool,
}

impl Default for FadePath {
    fn default() -> Self {
        Self {
            on: false,
            x: PathAxis::TranslationX,
            y: PathAxis::TranslationY,
            points: Vec::new(),
            width: 1920.0,
            height: 1080.0,
            origin: PathOrigin::Centre,
            merge: 0.0,
            smooth: false,
            looped: false,
        }
    }
}

impl FadePath {
    /// Whether a Fade in Path mode can follow it: at least [`MIN_PATH_POINTS`] points.
    pub fn followable(&self) -> bool {
        self.points.len() >= MIN_PATH_POINTS
    }

    /// Whether a Fade in Path mode goes round it until stopped: on, looped, followable and
    /// moving something. Only a Video target follows a path, so the caller checks that too.
    pub fn loops(&self) -> bool {
        self.on
            && self.looped
            && self.followable()
            && (self.x.param().is_some() || self.y.param().is_some())
    }

    /// The stored names of the fields that are not as they must be.
    pub fn problems(&self) -> Vec<&'static str> {
        let mut bad = drawing_problems(&self.points, self.width, self.height);
        if !(self.merge.is_finite() && (0.0..=1.0).contains(&self.merge)) {
            bad.push("path.merge");
        }
        bad
    }

    /// Puts every field right: values within their ranges (not finite: 0, or the default), too
    /// many points cut. Returns the names of the fields changed.
    pub fn repair(&mut self) -> Vec<&'static str> {
        let bad = self.problems();
        let d = Self::default();
        for field in &bad {
            match *field {
                "path.points" => repair_points(&mut self.points),
                "path.width" => self.width = side(self.width, d.width),
                "path.height" => self.height = side(self.height, d.height),
                "path.merge" => {
                    self.merge = if self.merge.is_finite() {
                        self.merge.clamp(0.0, 1.0)
                    } else {
                        d.merge
                    }
                }
                _ => {}
            }
        }
        bad
    }
}

/// What is wrong with a drawn path's points and its canvas's box, by the stored names.
fn drawing_problems(points: &[Pair], width: f64, height: f64) -> Vec<&'static str> {
    let mut bad = Vec::new();
    let value_ok = |v: f64| v.is_finite() && v.abs() <= MAX_PATH_VALUE;
    if points.len() > MAX_PATH_POINTS || !points.iter().all(|p| value_ok(p.x) && value_ok(p.y)) {
        bad.push("path.points");
    }
    let side_ok = |v: f64| v.is_finite() && (1.0..=MAX_PATH_VALUE).contains(&v);
    if !side_ok(width) {
        bad.push("path.width");
    }
    if !side_ok(height) {
        bad.push("path.height");
    }
    bad
}

fn repair_points(points: &mut Vec<Pair>) {
    points.truncate(MAX_PATH_POINTS);
    for p in points {
        for v in [&mut p.x, &mut p.y] {
            *v = if v.is_finite() {
                v.clamp(-MAX_PATH_VALUE, MAX_PATH_VALUE)
            } else {
                0.0
            };
        }
    }
}

fn side(v: f64, default: f64) -> f64 {
    if v.is_finite() {
        v.clamp(1.0, MAX_PATH_VALUE)
    } else {
        default
    }
}

/// The path a Network cue's 2D fade sends (QLab 5 manual pp. 368-369): a point's x and y are
/// the two values sent as they are, relative to nothing. Drawn, measured and followed as a
/// Fade's path is, without what only a picture needs (what each axis moves, a merge from where
/// it is). A field missing from a file is its default.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkPath {
    /// The points in order, start first, at most [`MAX_PATH_POINTS`], each ±[`MAX_PATH_VALUE`].
    /// A new path has none (QLab 5, seen 2026-12-23).
    pub points: Vec<Pair>,
    /// The canvas's box (a drawing aid: points may lie outside it), 1 to [`MAX_PATH_VALUE`].
    pub width: f64,
    pub height: f64,
    pub origin: PathOrigin,
    /// Corners rounded (a curve through the points) or straight lines between them.
    pub smooth: bool,
    /// The cue goes round again from the start each time it reaches the end, until stopped.
    #[serde(rename = "loop")]
    pub looped: bool,
}

impl Default for NetworkPath {
    fn default() -> Self {
        Self {
            points: Vec::new(),
            width: 100.0,
            height: 100.0,
            origin: PathOrigin::Centre,
            smooth: false,
            looped: false,
        }
    }
}

impl NetworkPath {
    /// Whether it can be followed: at least [`MIN_PATH_POINTS`] points.
    pub fn followable(&self) -> bool {
        self.points.len() >= MIN_PATH_POINTS
    }

    /// Puts every field right, as [`FadePath::repair`] does. Returns the names of the fields
    /// changed.
    pub fn repair(&mut self) -> Vec<&'static str> {
        let bad = drawing_problems(&self.points, self.width, self.height);
        let d = Self::default();
        for field in &bad {
            match *field {
                "path.points" => repair_points(&mut self.points),
                "path.width" => self.width = side(self.width, d.width),
                "path.height" => self.height = side(self.height, d.height),
                _ => {}
            }
        }
        bad
    }

    /// The path as it is followed.
    pub fn track(&self) -> PathTrack {
        let points: Vec<[f64; 2]> = self.points.iter().map(|p| [p.x, p.y]).collect();
        PathTrack::new(&points, self.smooth)
    }
}

/// A path as it is followed: straight pieces (the points, or a curve through them when smooth)
/// and the length along it at each piece's start, so a share of the whole length is a place.
#[derive(Clone, Debug, PartialEq)]
pub struct PathTrack {
    points: Vec<[f64; 2]>,
    /// Length from the start to each point; the last is the whole length.
    along: Vec<f64>,
}

impl PathTrack {
    /// Follows `points` (none: the origin), straight or `smooth` (a Catmull-Rom curve through
    /// them, the two ends held).
    pub fn new(points: &[[f64; 2]], smooth: bool) -> Self {
        let mut pts: Vec<[f64; 2]> = Vec::new();
        if smooth && points.len() > 2 {
            pts.reserve(points.len() * SMOOTH_STEPS);
            // Each stretch with the points either side of it (an end standing in for the one
            // past it).
            let first = points.first().copied().unwrap_or_default();
            let last = points.last().copied().unwrap_or_default();
            let before = std::iter::once(first).chain(points.iter().copied());
            let after = points.iter().copied().skip(2).chain(std::iter::once(last));
            for (((p0, p1), p2), p3) in before
                .zip(points.iter().copied())
                .zip(points.iter().copied().skip(1))
                .zip(after)
            {
                for s in 0..SMOOTH_STEPS {
                    let t = s as f64 / SMOOTH_STEPS as f64;
                    let (t2, t3) = (t * t, t * t * t);
                    let c = |a: f64, b: f64, c: f64, d: f64| {
                        0.5 * (2.0 * b
                            + (c - a) * t
                            + (2.0 * a - 5.0 * b + 4.0 * c - d) * t2
                            + (3.0 * b - a - 3.0 * c + d) * t3)
                    };
                    pts.push([c(p0[0], p1[0], p2[0], p3[0]), c(p0[1], p1[1], p2[1], p3[1])]);
                }
            }
            pts.push(last);
        } else {
            pts.extend_from_slice(points);
        }
        if pts.is_empty() {
            pts.push([0.0, 0.0]);
        }
        let mut along = Vec::with_capacity(pts.len());
        let mut total = 0.0;
        along.push(0.0);
        for (a, b) in pts.iter().zip(pts.iter().skip(1)) {
            total += (b[0] - a[0]).hypot(b[1] - a[1]);
            along.push(total);
        }
        Self { points: pts, along }
    }

    /// The pieces it is followed as (for drawing it).
    pub fn points(&self) -> &[[f64; 2]] {
        &self.points
    }

    /// Its whole length.
    pub fn length(&self) -> f64 {
        self.along.last().copied().unwrap_or(0.0)
    }

    /// The place `share` (0 to 1) of the way along it by length. A path of no length stays on
    /// its first point.
    pub fn at(&self, share: f64) -> [f64; 2] {
        let total = self.length();
        let first = self.points.first().copied().unwrap_or_default();
        if total.is_nan() || total <= 0.0 || !share.is_finite() {
            return first;
        }
        let want = share.clamp(0.0, 1.0) * total;
        // The piece holding `want`: the last start at or before it.
        let i = self.along.partition_point(|&a| a <= want).saturating_sub(1);
        let (Some(&start), Some(&end), Some(&from), Some(&to)) = (
            self.points.get(i),
            self.points.get(i + 1),
            self.along.get(i),
            self.along.get(i + 1),
        ) else {
            return self.points.last().copied().unwrap_or(first);
        };
        let piece = to - from;
        let k = if piece > 0.0 {
            (want - from) / piece
        } else {
            0.0
        };
        [
            start[0] + (end[0] - start[0]) * k,
            start[1] + (end[1] - start[1]) * k,
        ]
    }
}

/// One value moving along a path (a ramp's path, VID-05): `axis` 0 follows the path's x, 1 its
/// y. Over a pass of `period` samples from the ramp's start it goes from `start` (the share of
/// the way along on the ramp's sample: 0, or where a pause held it) on along the path, after
/// coming onto it from the ramp's `from` by `merge` (the share at which it is on it; at or
/// before `start`: already on it); a looped one goes round again from the path's start at each
/// end, merging only the first time. The engine, the stage host and the link read it by
/// [`PathRamp::value`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(from = "StoredPathRamp", into = "StoredPathRamp")]
pub struct PathRamp {
    pub points: Vec<[f64; 2]>,
    pub smooth: bool,
    pub looped: bool,
    pub axis: u8,
    pub period: u64,
    pub start: f64,
    pub merge: f64,
    track: Arc<PathTrack>,
}

impl PartialEq for PathRamp {
    fn eq(&self, o: &Self) -> bool {
        self.points == o.points
            && self.smooth == o.smooth
            && self.looped == o.looped
            && self.axis == o.axis
            && self.period == o.period
            && self.start == o.start
            && self.merge == o.merge
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredPathRamp {
    points: Vec<[f64; 2]>,
    smooth: bool,
    #[serde(rename = "loop")]
    looped: bool,
    axis: u8,
    period: u64,
    start: f64,
    merge: f64,
}

impl From<StoredPathRamp> for PathRamp {
    fn from(s: StoredPathRamp) -> Self {
        Self::new(
            s.points, s.smooth, s.looped, s.axis, s.period, s.start, s.merge,
        )
    }
}

impl From<PathRamp> for StoredPathRamp {
    fn from(p: PathRamp) -> Self {
        Self {
            points: p.points,
            smooth: p.smooth,
            looped: p.looped,
            axis: p.axis,
            period: p.period,
            start: p.start,
            merge: p.merge,
        }
    }
}

impl PathRamp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        points: Vec<[f64; 2]>,
        smooth: bool,
        looped: bool,
        axis: u8,
        period: u64,
        start: f64,
        merge: f64,
    ) -> Self {
        // A path past its limit is refused by `is_valid`; it is not followed, so nothing of its
        // size is built (a hostile link line could hold hundreds of thousands of points).
        let followed: &[[f64; 2]] = if points.len() <= MAX_PATH_POINTS {
            &points
        } else {
            &[]
        };
        let track = Arc::new(PathTrack::new(followed, smooth));
        Self {
            points,
            smooth,
            looped,
            axis,
            period,
            start,
            merge,
            track,
        }
    }

    /// The same path resumed `share` of the way along (its merge kept: still to come if it is
    /// further along).
    pub fn resumed(&self, share: f64) -> Self {
        Self {
            start: share.clamp(0.0, 1.0),
            ..self.clone()
        }
    }

    /// The same path for the other axis.
    pub fn for_axis(&self, axis: u8) -> Self {
        Self {
            axis,
            ..self.clone()
        }
    }

    /// Whether it holds together: points within their range ([`MIN_PATH_POINTS`] to
    /// [`MAX_PATH_POINTS`]), an axis of 0 or 1, a pass of some length, shares 0 to 1.
    pub fn is_valid(&self) -> bool {
        let value_ok = |v: f64| v.is_finite() && v.abs() <= MAX_PATH_VALUE;
        (MIN_PATH_POINTS..=MAX_PATH_POINTS).contains(&self.points.len())
            && self.points.iter().all(|p| value_ok(p[0]) && value_ok(p[1]))
            && self.axis <= 1
            && self.period > 0
            && self.start.is_finite()
            && (0.0..=1.0).contains(&self.start)
            && self.merge.is_finite()
            && (0.0..=1.0).contains(&self.merge)
    }

    /// The share of the way along `elapsed` samples after the ramp's start, before a loop
    /// wraps it (past 1 only when looped).
    fn share(&self, elapsed: u64) -> f64 {
        let s = self.start + elapsed as f64 / self.period.max(1) as f64;
        if self.looped { s } else { s.min(1.0) }
    }

    /// Its value `elapsed` samples after the ramp's start, coming from `from`. A looped one
    /// does the whole pass again each time round, from `from` and merging again (QLab 5, seen
    /// 2026-11-29).
    pub fn value(&self, from: f64, elapsed: u64) -> f64 {
        let share = self.share(elapsed);
        let share = if share > 1.0 {
            let again = share.fract();
            if again == 0.0 { 1.0 } else { again }
        } else {
            share
        };
        let on = share;
        let [x, y] = self.track.at(on);
        let p = if self.axis == 0 { x } else { y };
        // Each time round a looped pass starts at its beginning.
        let begun = if self.start > share { 0.0 } else { self.start };
        if share < self.merge && self.merge > begun {
            let w = (share - begun) / (self.merge - begun);
            from + (p - from) * w.clamp(0.0, 1.0)
        } else {
            p
        }
    }

    /// The share of the way along (0 to 1) `elapsed` samples after the ramp's start: where a
    /// pause holds it, for the ramp that resumes it.
    pub fn share_at(&self, elapsed: u64) -> f64 {
        let s = self.share(elapsed);
        if s > 1.0 { s.fract() } else { s }
    }

    /// The followed pieces (for drawing).
    pub fn track(&self) -> &PathTrack {
        &self.track
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Lengths come from `hypot`, which is not exactly rounded (Miri adds a little error on
    // purpose), so values along a track are compared within a tolerance, never exactly.
    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    fn near(a: [f64; 2], b: [f64; 2]) -> bool {
        close(a[0], b[0]) && close(a[1], b[1])
    }

    #[test]
    fn a_track_is_followed_evenly_by_length() {
        // An L: 300 along x then 100 up y.
        let t = PathTrack::new(&[[0.0, 0.0], [300.0, 0.0], [300.0, 100.0]], false);
        assert!(close(t.length(), 400.0));
        assert!(near(t.at(0.0), [0.0, 0.0]));
        assert!(near(t.at(0.5), [200.0, 0.0]));
        assert!(near(t.at(0.875), [300.0, 50.0]));
        assert!(near(t.at(1.0), [300.0, 100.0]));
        assert!(near(t.at(7.0), [300.0, 100.0]), "past the end: the end");
        // A path of no length stays on its point.
        let still = PathTrack::new(&[[5.0, 5.0], [5.0, 5.0]], false);
        assert!(near(still.at(0.5), [5.0, 5.0]));
    }

    #[test]
    fn a_smooth_track_passes_through_its_points_and_rounds_the_corner() {
        let pts = [[0.0, 0.0], [300.0, 0.0], [300.0, 300.0]];
        let t = PathTrack::new(&pts, true);
        let drawn = t.points();
        assert!(near(drawn[0], pts[0]) && near(drawn[16], pts[1]));
        assert!(near(*drawn.last().unwrap(), pts[2]));
        // Before the corner it already bends upward: not on the straight line y = 0.
        assert!(drawn[12][1].abs() > 1.0, "{:?}", drawn[12]);
        let straight = PathTrack::new(&pts, false);
        assert_eq!(straight.points().len(), 3);
    }

    #[test]
    fn a_path_ramp_merges_from_where_it_was_then_follows_the_path() {
        let r = PathRamp::new(
            vec![[100.0, 0.0], [500.0, 0.0]],
            false,
            false,
            0,
            1000,
            0.0,
            0.25,
        );
        // Starts where the picture was (0), on the path by a quarter.
        assert!(close(r.value(0.0, 0), 0.0));
        assert!(close(r.value(0.0, 250), 200.0));
        assert!(close(r.value(0.0, 500), 300.0));
        assert!(close(r.value(0.0, 1000), 500.0));
        assert!(close(r.value(0.0, 5000), 500.0), "held at the end");
        // No merge: on the path's start at once.
        let jump = PathRamp::new(
            vec![[100.0, 0.0], [500.0, 0.0]],
            false,
            false,
            0,
            1000,
            0.0,
            0.0,
        );
        assert!(close(jump.value(0.0, 0), 100.0));
        // Its y follows the same path.
        let y = PathRamp::new(
            vec![[0.0, 10.0], [0.0, 30.0]],
            false,
            false,
            1,
            1000,
            0.0,
            0.0,
        );
        assert!(close(y.value(0.0, 500), 20.0));
    }

    #[test]
    fn a_looped_path_goes_round_again_and_a_resumed_one_goes_on_from_its_share() {
        let r = PathRamp::new(
            vec![[0.0, 0.0], [100.0, 0.0]],
            false,
            true,
            0,
            1000,
            0.0,
            0.0,
        );
        assert!(close(r.value(0.0, 500), 50.0));
        assert!(close(r.value(0.0, 1500), 50.0), "the second time round");
        // Merging, each time round comes onto the path again from where it began.
        let merging = PathRamp::new(
            vec![[100.0, 0.0], [500.0, 0.0]],
            false,
            true,
            0,
            1000,
            0.0,
            0.25,
        );
        assert!(close(merging.value(0.0, 250), 200.0));
        assert!(close(merging.value(0.0, 1000), 500.0), "the end of a pass");
        assert!(merging.value(0.0, 1001) < 1.0, "again from where it began");
        assert!(close(merging.value(0.0, 1250), 200.0));
        assert!(close(r.share_at(1250), 0.25));
        let resumed = PathRamp::new(
            vec![[0.0, 0.0], [100.0, 0.0]],
            false,
            false,
            0,
            1000,
            0.5,
            0.0,
        );
        assert!(close(resumed.value(0.0, 0), 50.0));
        assert!(close(resumed.value(0.0, 250), 75.0));
    }

    #[test]
    fn a_path_is_checked_and_repaired_field_by_field() {
        let new = FadePath::default();
        assert!(new.problems().is_empty());
        assert!(
            new.points.is_empty() && !new.followable(),
            "a new path has no points"
        );
        let mut p = FadePath {
            points: vec![Pair {
                x: f64::NAN,
                y: 1e9,
            }],
            width: 0.0,
            merge: 2.0,
            ..FadePath::default()
        };
        assert_eq!(p.problems(), ["path.points", "path.width", "path.merge"]);
        assert_eq!(p.repair(), ["path.points", "path.width", "path.merge"]);
        assert!(p.problems().is_empty());
        assert_eq!(
            p.points,
            [Pair {
                x: 0.0,
                y: MAX_PATH_VALUE
            }]
        );
        let mut long = FadePath {
            points: vec![Pair { x: 0.0, y: 0.0 }; MAX_PATH_POINTS + 1],
            ..FadePath::default()
        };
        assert_eq!(long.repair(), ["path.points"]);
        assert_eq!(long.points.len(), MAX_PATH_POINTS);
        // A point past a target's range but within the path's is kept.
        let far = FadePath {
            points: vec![
                Pair { x: 0.0, y: 0.0 },
                Pair {
                    x: 100_000.0,
                    y: 0.0,
                },
            ],
            ..FadePath::default()
        };
        assert!(far.problems().is_empty());
    }

    /// A link line holding far more points than a path may (a hostile or broken peer) is read
    /// without building a track of its size, and refused.
    #[test]
    fn a_path_ramp_past_its_limit_builds_nothing_of_its_size_and_is_refused() {
        let many = vec![[1.0, 2.0]; MAX_PATH_POINTS * 100];
        let r = PathRamp::new(many, true, false, 0, 1000, 0.0, 0.0);
        assert!(r.track().points().len() <= 1, "no track of its size");
        assert!(!r.is_valid());
        assert_eq!(r.value(5.0, 10), 0.0, "not followed");
    }

    #[test]
    fn a_path_ramp_reads_back_from_its_line() {
        let r = PathRamp::new(
            vec![[1.0, 2.0], [3.0, 4.5]],
            true,
            true,
            1,
            48_000,
            0.25,
            0.5,
        );
        let line = serde_json::to_string(&r).unwrap();
        assert!(line.contains("\"loop\":true"));
        let back: PathRamp = serde_json::from_str(&line).unwrap();
        assert_eq!(back, r);
        assert_eq!(back.value(0.0, 100), r.value(0.0, 100));
        assert!(r.is_valid());
        assert!(!PathRamp::new(vec![[0.0, 0.0]], false, false, 0, 1, 0.0, 0.0).is_valid());
        assert!(
            !PathRamp::new(vec![[0.0, 0.0], [1.0, 1.0]], false, false, 2, 1, 0.0, 0.0).is_valid()
        );
    }
}
