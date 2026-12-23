// SPDX-License-Identifier: GPL-3.0-or-later

//! A Fade's path as its canvas edits it: where a point goes in, a ring, the flips and turns of
//! the chosen points, what the two axes stand for. The curve through the points is core's own
//! `PathTrack`, so what is drawn is what the engine follows.

use std::borrow::Cow;

use openlab_core::{
    CueKind, FadeMode, FadePath, MAX_PATH_VALUE, NetworkPath, Pair, PathAxis, PathOrigin,
    PathTrack, VideoGeometry,
};

/// The axes' choices, in the order they are listed.
pub const AXES: [PathAxis; 8] = [
    PathAxis::None,
    PathAxis::TranslationX,
    PathAxis::TranslationY,
    PathAxis::RotationX,
    PathAxis::RotationY,
    PathAxis::RotationZ,
    PathAxis::ScaleX,
    PathAxis::ScaleY,
];

pub const ORIGINS: [PathOrigin; 5] = [
    PathOrigin::Centre,
    PathOrigin::TopLeft,
    PathOrigin::TopRight,
    PathOrigin::BottomLeft,
    PathOrigin::BottomRight,
];

/// The points a ring is made of, before the one that closes it.
const RING: usize = 24;

/// What a path moves, as the pop-up in the left column has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moves {
    Nothing,
    Position,
    /// Two values chosen one by one.
    Chosen,
}

impl Moves {
    pub const ALL: [Self; 3] = [Self::Nothing, Self::Position, Self::Chosen];

    pub fn of(path: &FadePath) -> Self {
        match (path.x, path.y) {
            (PathAxis::None, PathAxis::None) => Self::Nothing,
            (PathAxis::TranslationX, PathAxis::TranslationY) => Self::Position,
            _ => Self::Chosen,
        }
    }
}

/// The path of a Fade, or of a Network cue's 2D fade as the canvas draws one.
pub fn of(kind: &CueKind) -> Option<Cow<'_, FadePath>> {
    match kind {
        CueKind::Fade { path, .. } => Some(Cow::Borrowed(path)),
        CueKind::Network { send, .. } => Some(Cow::Owned(from_network(&send.path))),
        _ => None,
    }
}

fn from_network(path: &NetworkPath) -> FadePath {
    FadePath {
        points: path.points.clone(),
        width: path.width,
        height: path.height,
        origin: path.origin,
        smooth: path.smooth,
        looped: path.looped,
        ..FadePath::default()
    }
}

/// Makes `apply`'s change to the cue's path. A Network cue's keeps only what it has.
pub fn update(kind: &mut CueKind, apply: impl FnOnce(&mut FadePath)) {
    match kind {
        CueKind::Fade { path, .. } => apply(path),
        CueKind::Network { send, .. } => {
            let mut path = from_network(&send.path);
            apply(&mut path);
            send.path.points = path.points;
            (send.path.width, send.path.height) = (path.width, path.height);
            send.path.origin = path.origin;
            (send.path.smooth, send.path.looped) = (path.smooth, path.looped);
        }
        _ => {}
    }
}

/// Whether the cue is a Fade that follows its path.
pub fn on(kind: &CueKind) -> bool {
    matches!(kind, CueKind::Fade { path, .. } if path.on)
}

pub fn tidy(v: f64) -> f64 {
    ((v * 10.0).round() / 10.0).clamp(-MAX_PATH_VALUE, MAX_PATH_VALUE)
}

pub fn tidied(p: Pair) -> Pair {
    Pair {
        x: tidy(p.x),
        y: tidy(p.y),
    }
}

/// A point as the canvas writes it.
pub fn coordinates(p: Pair) -> String {
    format!("({}, {})", decimal(p.x), decimal(p.y))
}

/// A point's value with one decimal; never a minus nought.
pub fn decimal(v: f64) -> String {
    format!("{:.1}", if v.abs() < 0.05 { 0.0 } else { v })
}

/// The path as it is followed: straight pieces, or a curve through the points.
pub fn track(points: &[Pair], smooth: bool) -> PathTrack {
    let points: Vec<[f64; 2]> = points.iter().map(|p| [p.x, p.y]).collect();
    PathTrack::new(&points, smooth)
}

/// The nearest place on the path to `to`, and where in the list a point put there goes. `None`
/// for a path of under two points.
pub fn nearest(to: Pair, points: &[Pair], smooth: bool) -> Option<(Pair, usize)> {
    let stretches = points.len().checked_sub(1).filter(|n| *n > 0)?;
    let track = track(points, smooth);
    let line = track.points();
    // The curve is as many pieces for each stretch between two points.
    let per = (line.len().saturating_sub(1) / stretches).max(1);
    let mut best: Option<(f64, Pair, usize)> = None;
    for (i, (a, b)) in line.iter().zip(line.iter().skip(1)).enumerate() {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let long = dx * dx + dy * dy;
        let along = if long > 0.0 {
            (((to.x - a[0]) * dx + (to.y - a[1]) * dy) / long).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let place = Pair {
            x: a[0] + dx * along,
            y: a[1] + dy * along,
        };
        let away = (to.x - place.x).hypot(to.y - place.y);
        if best.is_none_or(|(least, ..)| away < least) {
            best = Some((away, place, (i / per).min(stretches - 1) + 1));
        }
    }
    best.map(|(_, place, at)| (place, at))
}

/// A ring drawn from `start`, its diameter running to `end`, closed on the point it began at;
/// `from_centre`: `start` is its centre and it begins at `end`.
pub fn ring(start: Pair, end: Pair, from_centre: bool) -> Vec<Pair> {
    let (centre, from) = if from_centre {
        (start, end)
    } else {
        let middle = Pair {
            x: (start.x + end.x) / 2.0,
            y: (start.y + end.y) / 2.0,
        };
        (middle, start)
    };
    let (rx, ry) = (from.x - centre.x, from.y - centre.y);
    (0..=RING)
        .map(|k| {
            let (sin, cos) = (std::f64::consts::TAU * k as f64 / RING as f64).sin_cos();
            Pair {
                x: centre.x + rx * cos - ry * sin,
                y: centre.y + rx * sin + ry * cos,
            }
        })
        .collect()
}

/// The least and most corners of the box round `points`.
pub fn bounds(points: impl IntoIterator<Item = Pair>) -> Option<(Pair, Pair)> {
    let mut points = points.into_iter();
    let first = points.next()?;
    Some(points.fold((first, first), |(least, most), p| {
        (
            Pair {
                x: least.x.min(p.x),
                y: least.y.min(p.y),
            },
            Pair {
                x: most.x.max(p.x),
                y: most.y.max(p.y),
            },
        )
    }))
}

/// What the lower tools make of the chosen points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Top to bottom.
    FlipVertical,
    /// Left to right.
    FlipHorizontal,
    /// A quarter turn.
    Turn {
        clockwise: bool,
    },
    Reverse,
}

/// Makes `change` of the points `chosen` (all of them when none is), about the middle of the box
/// round them.
pub fn apply(change: Change, points: &mut [Pair], chosen: &[usize]) {
    let mut at: Vec<usize> = if chosen.is_empty() {
        (0..points.len()).collect()
    } else {
        let there = chosen.iter().copied().filter(|i| *i < points.len());
        there.collect()
    };
    at.sort_unstable();
    let was: Vec<Pair> = at.iter().filter_map(|i| points.get(*i).copied()).collect();
    let Some((least, most)) = bounds(was.iter().copied()) else {
        return;
    };
    let (cx, cy) = ((least.x + most.x) / 2.0, (least.y + most.y) / 2.0);
    let made: Vec<Pair> = match change {
        Change::Reverse => was.iter().rev().copied().collect(),
        _ => was
            .iter()
            .map(|p| {
                let (dx, dy) = (p.x - cx, p.y - cy);
                // The y axis points up.
                let (x, y) = match change {
                    Change::FlipVertical => (dx, -dy),
                    Change::FlipHorizontal => (-dx, dy),
                    Change::Turn { clockwise: true } => (dy, -dx),
                    Change::Turn { clockwise: false } => (-dy, dx),
                    Change::Reverse => (dx, dy),
                };
                Pair {
                    x: cx + x,
                    y: cy + y,
                }
            })
            .collect(),
    };
    for (i, p) in at.into_iter().zip(made) {
        if let Some(slot) = points.get_mut(i) {
            *slot = p;
        }
    }
    for p in points {
        *p = tidied(*p);
    }
}

/// The middle of the canvas's box in the path's own values: the axes cross in the middle of it
/// or at a corner.
pub fn box_centre(path: &FadePath) -> Pair {
    let (w, h) = (path.width / 2.0, path.height / 2.0);
    let (x, y) = match path.origin {
        PathOrigin::Centre => (0.0, 0.0),
        PathOrigin::TopLeft => (w, -h),
        PathOrigin::TopRight => (-w, -h),
        PathOrigin::BottomLeft => (w, h),
        PathOrigin::BottomRight => (-w, h),
    };
    Pair { x, y }
}

/// Where a target of picture `from` stands on the path's axes before the Fade: a relative Fade
/// adds to it, so it stands where the axes cross. A turn is not read back.
pub fn home(path: &FadePath, mode: FadeMode, from: &VideoGeometry) -> Pair {
    let value = |axis: PathAxis| match axis {
        _ if mode == FadeMode::Relative => 0.0,
        PathAxis::TranslationX => from.translation.x,
        PathAxis::TranslationY => from.translation.y,
        PathAxis::ScaleX => from.scale.x,
        PathAxis::ScaleY => from.scale.y,
        _ => 0.0,
    };
    Pair {
        x: value(path.x),
        y: value(path.y),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f64, y: f64) -> Pair {
        Pair { x, y }
    }

    #[test]
    fn the_tools_flip_turn_and_reverse_about_the_middle_of_the_points() {
        let path = [at(0.0, 0.0), at(100.0, 50.0), at(40.0, 100.0)];
        let made = |change, chosen: &[usize]| {
            let mut points = path.to_vec();
            apply(change, &mut points, chosen);
            points
        };
        assert_eq!(
            made(Change::FlipVertical, &[]),
            [at(0.0, 100.0), at(100.0, 50.0), at(40.0, 0.0)]
        );
        assert_eq!(
            made(Change::FlipHorizontal, &[]),
            [at(100.0, 0.0), at(0.0, 50.0), at(60.0, 100.0)]
        );
        assert_eq!(
            made(Change::Turn { clockwise: true }, &[]),
            [at(0.0, 100.0), at(50.0, 0.0), at(100.0, 60.0)]
        );
        let mut back = made(Change::Turn { clockwise: true }, &[]);
        apply(Change::Turn { clockwise: false }, &mut back, &[]);
        assert_eq!(back, path);
        assert_eq!(made(Change::Reverse, &[]), [path[2], path[1], path[0]]);
        // The chosen ones alone, whatever order they were chosen in; one past the end is none.
        assert_eq!(
            made(Change::Reverse, &[2, 0, 9]),
            [path[2], path[1], path[0]]
        );
        assert_eq!(made(Change::FlipVertical, &[1]), path);
        apply(Change::Reverse, &mut [], &[]);
    }

    #[test]
    fn a_point_goes_in_at_the_nearest_place_after_the_point_before_it() {
        let path = [at(0.0, 0.0), at(100.0, 0.0), at(100.0, 100.0)];
        let (place, after) = nearest(at(50.0, 20.0), &path, false).unwrap();
        assert_eq!((place, after), (at(50.0, 0.0), 1));
        let (place, after) = nearest(at(300.0, 60.0), &path, false).unwrap();
        assert_eq!((place, after), (at(100.0, 60.0), 2));
        // On the curve too, which leaves the straight line between its points.
        let (place, after) = nearest(at(90.0, -30.0), &path, true).unwrap();
        assert_eq!(after, 1);
        assert!(place.y < 0.0, "{place:?}");
        assert!(nearest(at(0.0, 0.0), &path[..1], false).is_none());
        let still = [at(5.0, 5.0), at(5.0, 5.0)];
        assert_eq!(
            nearest(at(0.0, 0.0), &still, false),
            Some((at(5.0, 5.0), 1))
        );
    }

    #[test]
    fn a_ring_starts_and_ends_where_it_was_pressed() {
        let ring_of = ring(at(0.0, 0.0), at(200.0, 0.0), false);
        assert_eq!(ring_of.len(), 25);
        for (p, wanted) in [(ring_of[0], at(0.0, 0.0)), (ring_of[12], at(200.0, 0.0))] {
            assert_eq!(tidied(p), wanted);
        }
        assert_eq!(tidied(ring_of[24]), tidied(ring_of[0]));
        let about = ring(at(0.0, 0.0), at(50.0, 0.0), true);
        assert_eq!(tidied(about[0]), at(50.0, 0.0));
        assert_eq!(tidied(about[12]), at(-50.0, 0.0));
    }

    #[test]
    fn a_point_is_kept_to_a_tenth_and_within_its_range() {
        assert_eq!(tidied(at(1.26, -3e9)), at(1.3, -MAX_PATH_VALUE));
        assert_eq!(coordinates(at(-0.01, 12.0)), "(0.0, 12.0)");
    }

    #[test]
    fn a_target_stands_at_its_own_values_or_where_the_axes_cross() {
        let from = VideoGeometry {
            translation: at(30.0, -40.0),
            scale: at(2.0, 3.0),
            ..VideoGeometry::default()
        };
        let mut path = FadePath::default();
        assert_eq!(home(&path, FadeMode::Absolute, &from), at(30.0, -40.0));
        assert_eq!(home(&path, FadeMode::Relative, &from), at(0.0, 0.0));
        (path.x, path.y) = (PathAxis::ScaleY, PathAxis::RotationZ);
        assert_eq!(home(&path, FadeMode::Absolute, &from), at(3.0, 0.0));
        assert_eq!(Moves::of(&path), Moves::Chosen);
    }
}
