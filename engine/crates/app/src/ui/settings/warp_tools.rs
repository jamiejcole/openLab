// SPDX-License-Identifier: GPL-3.0-or-later

//! The arithmetic of the stage editor's warping canvas: a region's mesh as lines on its output
//! route, and what a drag, a key or the links menu makes of its warp. Places are fractions of the
//! route from its top left; every point stays on the route.

use std::collections::{BTreeSet, HashMap};

use openlab_core::{WARP_UNIT, Warp, WarpKind, mesh_side};

pub type P = [f64; 2];

/// A side of a region's mesh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Top,
    Right,
    Bottom,
    Left,
}

impl Side {
    pub const ALL: [Self; 4] = [Self::Top, Self::Right, Self::Bottom, Self::Left];

    fn across(self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }
}

/// A region's warp to draw and edit: unwarped where it has none.
pub fn of(warp: Option<&Warp>) -> Warp {
    warp.filter(|w| w.problem().is_none())
        .cloned()
        .unwrap_or_else(|| Warp::identity(1, 1))
}

/// A place in the model's units, kept on the route.
fn unit(p: P) -> [u32; 2] {
    p.map(|v| {
        (v * f64::from(WARP_UNIT))
            .round()
            .clamp(0.0, f64::from(WARP_UNIT)) as u32
    })
}

fn fraction(p: [u32; 2]) -> P {
    p.map(|v| f64::from(v) / f64::from(WARP_UNIT))
}

pub fn point(warp: &Warp, i: usize) -> Option<P> {
    warp.points.get(i).copied().map(fraction)
}

/// Point `i`'s column and row.
pub fn place(warp: &Warp, i: usize) -> (usize, usize) {
    let across = mesh_side(warp.columns);
    (i % across, i / across)
}

pub fn index(warp: &Warp, x: usize, y: usize) -> usize {
    y * mesh_side(warp.columns) + x
}

/// Whether point `i` is a cell's corner, not a curve's handle.
pub fn is_node(warp: &Warp, i: usize) -> bool {
    let (x, y) = place(warp, i);
    x % 3 == 0 && y % 3 == 0
}

/// The points the kind lets the operator move: every one of a Bézier warp, else the cells'
/// corners.
pub fn editable(warp: &Warp, kind: WarpKind) -> Vec<usize> {
    (0..warp.points.len())
        .filter(|i| kind == WarpKind::Bezier || is_node(warp, *i))
        .collect()
}

/// A side as the kind draws it, left to right or top to bottom.
pub fn edge(warp: &Warp, kind: WarpKind, side: Side) -> Vec<P> {
    let cells = if side.across() {
        warp.columns
    } else {
        warp.rows
    };
    let steps = usize::from(cells) * 8;
    (0..=steps)
        .map(|i| {
            let f = i as f64 / steps.max(1) as f64;
            match side {
                Side::Top => warp.map(kind, f, 0.0),
                Side::Bottom => warp.map(kind, f, 1.0),
                Side::Left => warp.map(kind, 0.0, f),
                Side::Right => warp.map(kind, 1.0, f),
            }
        })
        .collect()
}

/// The region's outline, clockwise from its top left, not closed.
pub fn outline(warp: &Warp, kind: WarpKind) -> Vec<P> {
    let mut out = edge(warp, kind, Side::Top);
    out.extend(edge(warp, kind, Side::Right).into_iter().skip(1));
    out.extend(edge(warp, kind, Side::Bottom).into_iter().rev().skip(1));
    let left = edge(warp, kind, Side::Left);
    let last = left.len().saturating_sub(2);
    out.extend(left.into_iter().rev().skip(1).take(last));
    out
}

/// The lines between the cells.
pub fn mesh_lines(warp: &Warp, kind: WarpKind) -> Vec<Vec<P>> {
    let (columns, rows) = (usize::from(warp.columns), usize::from(warp.rows));
    let line = |cells: usize, at: &dyn Fn(f64) -> P| -> Vec<P> {
        let steps = cells * 6;
        (0..=steps)
            .map(|i| at(i as f64 / steps.max(1) as f64))
            .collect()
    };
    let down = (1..columns).map(|c| {
        let u = c as f64 / columns as f64;
        line(rows, &|f| warp.map(kind, u, f))
    });
    let across = (1..rows).map(|r| {
        let v = r as f64 / rows as f64;
        line(columns, &|f| warp.map(kind, f, v))
    });
    down.chain(across).collect()
}

/// Where the middle of the region's picture lands.
pub fn middle(warp: &Warp, kind: WarpKind) -> P {
    warp.map(kind, 0.5, 0.5)
}

/// Point `i` put at `to`. A Bézier warp's corner takes the handles round it along, so the curves
/// keep their shape; the other kinds keep their handles in straight lines.
pub fn move_point(warp: &Warp, kind: WarpKind, i: usize, to: P) -> Warp {
    let mut out = warp.clone();
    let (Some(from), Some(slot)) = (point(warp, i), out.points.get_mut(i)) else {
        return out;
    };
    *slot = unit(to);
    let to = fraction(*slot);
    if kind != WarpKind::Bezier {
        out.straighten();
        return out;
    }
    if is_node(warp, i) {
        let (x, y) = place(warp, i);
        let (across, down) = (mesh_side(warp.columns), mesh_side(warp.rows));
        for ny in y.saturating_sub(1)..=(y + 1).min(down - 1) {
            for nx in x.saturating_sub(1)..=(x + 1).min(across - 1) {
                let j = index(warp, nx, ny);
                if j != i
                    && let (Some(p), Some(slot)) = (point(warp, j), out.points.get_mut(j))
                {
                    *slot = unit([p[0] + to[0] - from[0], p[1] + to[1] - from[1]]);
                }
            }
        }
    }
    out
}

/// `points` moved together, held where the first of them meets the route's edge.
fn shift(warp: &Warp, kind: WarpKind, points: &[usize], dx: f64, dy: f64) -> Warp {
    let held = |axis: usize, by: f64| {
        let along = points
            .iter()
            .filter_map(|i| point(warp, *i)?.get(axis).copied());
        let (least, most) = along.fold((1.0f64, 0.0f64), |(l, m), v| (l.min(v), m.max(v)));
        by.min(1.0 - most).max(-least)
    };
    let (dx, dy) = (held(0, dx), held(1, dy));
    let mut out = warp.clone();
    for i in points {
        if let (Some(p), Some(slot)) = (point(warp, *i), out.points.get_mut(*i)) {
            *slot = unit([p[0] + dx, p[1] + dy]);
        }
    }
    if kind != WarpKind::Bezier {
        out.straighten();
    }
    out
}

/// The whole region moved.
pub fn translate(warp: &Warp, kind: WarpKind, dx: f64, dy: f64) -> Warp {
    let all: Vec<usize> = (0..warp.points.len()).collect();
    shift(warp, kind, &all, dx, dy)
}

/// A whole side moved; `across_only`: a top or bottom up and down only, a left or right sideways.
pub fn move_side(
    warp: &Warp,
    kind: WarpKind,
    side: Side,
    (dx, dy): (f64, f64),
    across_only: bool,
) -> Warp {
    let (across, down) = (mesh_side(warp.columns), mesh_side(warp.rows));
    let points: Vec<usize> = match side {
        Side::Top => (0..across).map(|x| index(warp, x, 0)).collect(),
        Side::Bottom => (0..across).map(|x| index(warp, x, down - 1)).collect(),
        Side::Left => (0..down).map(|y| index(warp, 0, y)).collect(),
        Side::Right => (0..down).map(|y| index(warp, across - 1, y)).collect(),
    };
    let dx = if across_only && side.across() {
        0.0
    } else {
        dx
    };
    let dy = if across_only && !side.across() {
        0.0
    } else {
        dy
    };
    shift(warp, kind, &points, dx, dy)
}

/// `p` put on the nearest of the route's edges and the guide lines (`guides` cells across and
/// down) that lies within `within`, each way by itself.
pub fn snap(p: P, guides: (u8, u8), within: P) -> P {
    let pull = |v: f64, cells: u8, near: f64| {
        let n = f64::from(cells.max(1));
        let line = (v * n).round().clamp(0.0, n) / n;
        if (line - v).abs() <= near { line } else { v }
    };
    [
        pull(p[0], guides.0, within[0]),
        pull(p[1], guides.1, within[1]),
    ]
}

/// The point beside `i` that is `dx` across and `dy` down from it, of those the kind lets the
/// operator move; `None` at the mesh's side.
pub fn beside(warp: &Warp, kind: WarpKind, i: usize, dx: i32, dy: i32) -> Option<usize> {
    let (mut x, mut y) = place(warp, i);
    let mut step = 1;
    if kind != WarpKind::Bezier {
        // From a handle a Bézier warp left chosen: its cell's corner first.
        (x, y) = (x - x % 3, y - y % 3);
        step = 3;
    }
    let go = |at: usize, by: i32, side: usize| {
        i32::try_from(at)
            .ok()
            .and_then(|at| usize::try_from(at + by * step).ok())
            .filter(|at| *at < side)
    };
    Some(index(
        warp,
        go(x, dx, mesh_side(warp.columns))?,
        go(y, dy, mesh_side(warp.rows))?,
    ))
}

/// Every point that sits exactly where a point of another of the route's regions does, linked;
/// links there already are kept.
pub fn link_meeting(warps: &[Warp], kind: WarpKind) -> Vec<Warp> {
    let mut owners: HashMap<[u32; 2], BTreeSet<usize>> = HashMap::new();
    for (n, warp) in warps.iter().enumerate() {
        for i in editable(warp, kind) {
            if let Some(p) = warp.points.get(i) {
                owners.entry(*p).or_default().insert(n);
            }
        }
    }
    warps
        .iter()
        .map(|warp| {
            let meets = |i: &usize| {
                warp.points
                    .get(*i)
                    .and_then(|p| owners.get(p))
                    .is_some_and(|o| o.len() > 1)
            };
            let shared = editable(warp, kind).into_iter().filter(meets);
            let linked: BTreeSet<u32> = warp
                .linked
                .iter()
                .copied()
                .chain(shared.filter_map(|i| u32::try_from(i).ok()))
                .collect();
            Warp {
                linked: linked.into_iter().collect(),
                ..warp.clone()
            }
        })
        .collect()
}

/// `warp` with its points linked at `from` moved to `to`, as a linked point of another region
/// was; `None` when it has none there.
pub fn follow(warp: &Warp, kind: WarpKind, from: [u32; 2], to: P) -> Option<Warp> {
    let mut out: Option<Warp> = None;
    for i in &warp.linked {
        let i = usize::try_from(*i).ok()?;
        if warp.points.get(i) == Some(&from) {
            out = Some(move_point(out.as_ref().unwrap_or(warp), kind, i, to));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINEAR: WarpKind = WarpKind::Linear;

    /// A corner dragged past the route stops at its edge, and the handles stay in straight lines.
    #[test]
    fn a_moved_corner_stays_on_the_route_and_its_handles_straight() {
        let flat = Warp::identity(1, 1);
        let out = move_point(&flat, LINEAR, 15, [0.4, 1.7]);
        assert_eq!(out.points[15], [400_000, 1_000_000]);
        assert_eq!(out.points[13], [133_333, 1_000_000], "a third of the way");
        assert_eq!(out.problem(), None);
        // A Bézier corner takes the handles round it along.
        let out = move_point(&flat, WarpKind::Bezier, 0, [0.1, 0.2]);
        assert_eq!(out.points[1], [433_333, 200_000]);
        assert_eq!(out.points[5], [433_333, 533_333]);
        assert_eq!(out.points[2], flat.points[2]);
    }

    /// A region or side moved past the route's edge stops there with its shape kept.
    #[test]
    fn a_moved_region_keeps_its_shape_at_the_routes_edge() {
        let small = move_side(
            &Warp::identity(1, 1),
            LINEAR,
            Side::Right,
            (-0.5, 0.3),
            true,
        );
        assert_eq!(small.points[3], [500_000, 0]);
        let out = translate(&small, LINEAR, 0.9, 0.9);
        assert_eq!(out.points[0], [500_000, 0]);
        assert_eq!(out.points[15], [1_000_000, 1_000_000]);
    }

    /// Points of two regions that meet are linked, others are not, and one follows the other.
    #[test]
    fn meeting_points_link_and_move_together() {
        let left = move_side(
            &Warp::identity(1, 1),
            LINEAR,
            Side::Right,
            (-0.5, 0.0),
            true,
        );
        let right = move_side(&Warp::identity(1, 1), LINEAR, Side::Left, (0.5, 0.0), true);
        let linked = link_meeting(&[left, right], LINEAR);
        assert_eq!(linked[0].linked, vec![3, 15]);
        assert_eq!(linked[1].linked, vec![0, 12]);
        let to = [0.6, 0.1];
        let moved = follow(&linked[1], LINEAR, [500_000, 0], to).unwrap();
        assert_eq!(moved.points[0], [600_000, 100_000]);
        assert_eq!(follow(&linked[1], LINEAR, [1, 1], to), None);
    }

    /// A point near an edge or a guide line lands on it, each way by itself.
    #[test]
    fn a_point_snaps_to_the_guide_lines() {
        assert_eq!(snap([0.26, 0.4], (4, 4), [0.02, 0.02]), [0.25, 0.4]);
        assert_eq!(snap([1.3, 0.4], (4, 4), [0.02, 0.02])[0], 1.3);
        let fine = Warp::identity(2, 1);
        assert_eq!(beside(&fine, LINEAR, 0, 1, 0), Some(3));
        assert_eq!(beside(&fine, LINEAR, 0, -1, 0), None);
        assert_eq!(beside(&fine, WarpKind::Bezier, 0, 1, 0), Some(1));
    }
}
