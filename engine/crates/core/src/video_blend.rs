// SPDX-License-Identifier: GPL-3.0-or-later

//! Edge blends and stage masks (VID-09; QLab 5 manual pp. 227-232). A region's edges may fade
//! to black over a width of stage pixels ("feathering"); where regions overlap the widths are
//! by default the overlap itself, so two projectors covering the same strip of the stage each
//! fade across it and together keep its brightness. One gamma per stage bends every blend's
//! curve. A stage's mask is a still image whose grey level is how much of the stage shows.
//!
//! The maths here is what the stage host's shader does, kept in one place so it can be tested
//! without a GPU.

use serde::{Deserialize, Serialize};

use crate::cue::MediaRef;
use crate::video::{MAX_REGIONS, MAX_STAGE_PIXELS, Region};

/// A new stage's blend gamma (QLab 5 shows 0.8 on a new stage).
pub const DEFAULT_BLEND_GAMMA: f64 = 0.8;
/// Lowest blend gamma.
pub const MIN_BLEND_GAMMA: f64 = 0.1;
/// Highest blend gamma.
pub const MAX_BLEND_GAMMA: f64 = 5.0;
/// Longest mask path, in bytes (the stage link's path limit).
pub const MAX_MASK_PATH_BYTES: usize = 4096;

/// How a region's four edges blend: `auto` takes each width from where other routed regions of
/// its stage overlap it; otherwise the stored widths, in stage pixels, each at most the side
/// they run across (left and right the region's width, top and bottom its height).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeBlend {
    #[serde(default = "yes")]
    pub auto: bool,
    #[serde(default)]
    pub top: u32,
    #[serde(default)]
    pub left: u32,
    #[serde(default)]
    pub right: u32,
    #[serde(default)]
    pub bottom: u32,
}

fn yes() -> bool {
    true
}

impl Default for EdgeBlend {
    fn default() -> Self {
        Self {
            auto: true,
            top: 0,
            left: 0,
            right: 0,
            bottom: 0,
        }
    }
}

impl EdgeBlend {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Top, left, right, bottom.
    pub fn sides(&self) -> [u32; 4] {
        [self.top, self.left, self.right, self.bottom]
    }

    /// Why these widths cannot be a region's of `width` x `height`: a side wider than the region
    /// runs across.
    pub fn problem(&self, width: u32, height: u32) -> Option<&'static str> {
        (self.left > width || self.right > width || self.top > height || self.bottom > height)
            .then_some("an edge blend is at most as wide as its region")
    }

    /// Puts each width within the side it runs across; `true` if one changed.
    pub fn clamp_to(&mut self, width: u32, height: u32) -> bool {
        let before = *self;
        self.left = self.left.min(width);
        self.right = self.right.min(width);
        self.top = self.top.min(height);
        self.bottom = self.bottom.min(height);
        before != *self
    }
}

/// A stage's blend gamma: every blend's fade is `share^gamma` of the picture, `share` the part
/// of the overlap the region gives (straight ramps at 1). Always finite, within
/// [`MIN_BLEND_GAMMA`] to [`MAX_BLEND_GAMMA`] in a workspace (load and every edit check), so the
/// float compares as an equivalence.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BlendGamma(pub f64);

impl Eq for BlendGamma {}

impl Default for BlendGamma {
    fn default() -> Self {
        Self(DEFAULT_BLEND_GAMMA)
    }
}

impl BlendGamma {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn ok(&self) -> bool {
        self.0.is_finite() && (MIN_BLEND_GAMMA..=MAX_BLEND_GAMMA).contains(&self.0)
    }

    /// Puts it within its range (a non-number becomes the default); `true` if it changed.
    pub fn repair(&mut self) -> bool {
        if self.ok() {
            return false;
        }
        self.0 = if self.0.is_finite() {
            self.0.clamp(MIN_BLEND_GAMMA, MAX_BLEND_GAMMA)
        } else {
            DEFAULT_BLEND_GAMMA
        };
        true
    }
}

/// Why `mask` cannot be a stage's mask: empty, too long or with control characters.
pub fn mask_problem(mask: &MediaRef) -> Option<&'static str> {
    let text = mask.as_str();
    (text.is_empty() || text.len() > MAX_MASK_PATH_BYTES || text.chars().any(char::is_control))
        .then_some("a mask is a file path of 1 to 4096 bytes without control characters")
}

/// Each region's blend widths in force (top, left, right, bottom, stage pixels): a manual
/// region's stored widths cut to its size, an auto region's the overlap with each other region
/// that `routed` marks, on the side the overlap reaches. An overlap reaches a side when it runs
/// to that edge and not to the opposite one (one region inside another blends no side).
pub fn blend_widths(regions: &[Region], routed: impl Fn(&Region) -> bool) -> Vec<[u32; 4]> {
    regions
        .iter()
        .enumerate()
        .map(|(i, region)| {
            if !region.blend.auto {
                let mut b = region.blend;
                b.clamp_to(region.width, region.height);
                return b.sides();
            }
            let [l, t, r, btm] = edges(region);
            let mut sides = [0u32; 4];
            for (j, other) in regions.iter().enumerate() {
                if j == i || !routed(other) {
                    continue;
                }
                let [ol, ot, or, ob] = edges(other);
                let (il, it, ir, ib) = (l.max(ol), t.max(ot), r.min(or), btm.min(ob));
                if ir <= il || ib <= it {
                    continue;
                }
                let (w, h) = (to_u32(ir - il), to_u32(ib - it));
                if it == t && ib < btm {
                    sides[0] = sides[0].max(h);
                }
                if il == l && ir < r {
                    sides[1] = sides[1].max(w);
                }
                if ir == r && il > l {
                    sides[2] = sides[2].max(w);
                }
                if ib == btm && it > t {
                    sides[3] = sides[3].max(h);
                }
            }
            sides
        })
        .collect()
}

fn edges(r: &Region) -> [u64; 4] {
    let (x, y) = (u64::from(r.x), u64::from(r.y));
    [x, y, x + u64::from(r.width), y + u64::from(r.height)]
}

fn to_u32(v: u64) -> u32 {
    u32::try_from(v).unwrap_or(MAX_STAGE_PIXELS)
}

/// One region as the blend maths sees it: left, top, right, bottom in stage pixels, its widths
/// in force (top, left, right, bottom) and whether they are automatic (from overlaps) or typed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlendRect {
    pub edges: [f64; 4],
    pub widths: [f64; 4],
    pub auto: bool,
}

/// The ramp of `rect` at stage point `(x, y)`: 0 outside it, else the product over its blended
/// sides of how far in the point is across that side's width (1 past it).
pub fn ramp(rect: &BlendRect, x: f64, y: f64) -> f64 {
    if !rect.covers(x, y) {
        return 0.0;
    }
    let [l, t, r, b] = rect.edges;
    let [wt, wl, wr, wb] = rect.widths;
    let side = |d: f64, w: f64| {
        if w > 0.0 {
            (d / w).clamp(0.0, 1.0)
        } else {
            1.0
        }
    };
    side(y - t, wt) * side(x - l, wl) * side(r - x, wr) * side(b - y, wb)
}

/// The part of `rect`'s side `side` (0 top, 1 left, 2 right, 3 bottom) that `other` reaches past
/// (it covers both sides of that edge there), as the segment's ends, with how deep the two
/// overlap across that side; `None` where `other` does not cross that side.
fn crossed(rect: &BlendRect, other: &BlendRect, side: usize) -> Option<([f64; 2], [f64; 2], f64)> {
    let [l, t, r, b] = rect.edges;
    let [ol, ot, or, ob] = other.edges;
    let (lo_x, hi_x, lo_y, hi_y) = (l.max(ol), r.min(or), t.max(ot), b.min(ob));
    let (from, to, depth) = match side {
        0 if ot < t && t < ob => ([lo_x, t], [hi_x, t], b.min(ob) - t),
        1 if ol < l && l < or => ([l, lo_y], [l, hi_y], r.min(or) - l),
        2 if ol < r && r < or => ([r, lo_y], [r, hi_y], r - l.max(ol)),
        3 if ot < b && b < ob => ([lo_x, b], [hi_x, b], b - t.max(ot)),
        _ => return None,
    };
    let length = (to[0] - from[0]) + (to[1] - from[1]);
    (length > 0.0 && depth > 0.0).then_some((from, to, depth))
}

/// How far `(x, y)` is from the segment `from`-`to` (one along an axis).
fn distance(from: [f64; 2], to: [f64; 2], x: f64, y: f64) -> f64 {
    let dx = (from[0] - x).max(x - to[0]).max(0.0);
    let dy = (from[1] - y).max(y - to[1]).max(0.0);
    dx.hypot(dy)
}

/// How much of region `own` of `rects` shows at `(x, y)` before it is shared out: 0 outside it.
/// A typed blend: its ramp. An automatic one: 1, less only near the parts of its edges another
/// blended region reaches past, falling to 0 at them across how deep the two overlap there (so
/// it fades only where another region lights the stage too).
fn weight(rects: &[BlendRect], own: usize, x: f64, y: f64) -> f64 {
    let Some(rect) = rects.get(own) else {
        return 0.0;
    };
    if !rect.auto {
        return ramp(rect, x, y);
    }
    if !rect.covers(x, y) {
        return 0.0;
    }
    let mut w: f64 = 1.0;
    for (i, other) in rects.iter().take(MAX_REGIONS).enumerate() {
        if i == own || !other.blended() {
            continue;
        }
        for side in 0..4 {
            if let Some((from, to, depth)) = crossed(rect, other, side) {
                w = w.min((distance(from, to, x, y) / depth).clamp(0.0, 1.0));
            }
        }
    }
    w
}

/// The share of the picture region `own` of `rects` shows at stage point `(x, y)`, raised to
/// `gamma`. A region with no blend shows the whole picture and takes no part. Otherwise, where
/// other blended regions cover the point too, its weight over the sum of all their weights
/// there (so overlapping regions, however many and however they overlap, add up to the whole
/// picture); where it alone covers it, the whole picture for an automatic blend and its ramp for
/// a typed one (a lone region's typed blend is a feathered rim).
pub fn blend_factor(rects: &[BlendRect], own: usize, x: f64, y: f64, gamma: f64) -> f64 {
    let Some(rect) = rects.get(own) else {
        return 1.0;
    };
    if !rect.blended() {
        return 1.0;
    }
    if !rect.covers(x, y) {
        return 0.0;
    }
    let mine = weight(rects, own, x, y);
    let others = (rects.iter().take(MAX_REGIONS).enumerate())
        .filter(|(i, r)| *i != own && r.blended() && r.covers(x, y));
    let share = match others
        .map(|(i, _)| weight(rects, i, x, y))
        .reduce(|a, b| a + b)
    {
        Some(sum) if mine + sum > 0.0 => mine / (mine + sum),
        Some(_) => 0.0,
        None if rect.auto => 1.0,
        None => mine,
    };
    share.powf(gamma)
}

impl BlendRect {
    /// Whether any of its sides blends.
    pub fn blended(&self) -> bool {
        self.widths.iter().any(|w| *w > 0.0)
    }

    fn covers(&self, x: f64, y: f64) -> bool {
        let [l, t, r, b] = self.edges;
        x >= l && x <= r && y >= t && y <= b
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{RegionId, RouteId};
    use uuid::Uuid;

    fn region(n: u128, x: u32, y: u32, w: u32, h: u32) -> Region {
        let mut r = Region::whole(
            RegionId(Uuid::from_u128(n)),
            Some(RouteId(Uuid::from_u128(n))),
            w,
            h,
        );
        r.x = x;
        r.y = y;
        r
    }

    fn rects(regions: &[Region]) -> Vec<BlendRect> {
        let widths = blend_widths(regions, |r| r.route.is_some());
        regions
            .iter()
            .zip(widths)
            .map(|(r, w)| BlendRect {
                edges: edges(r).map(|v| v as f64),
                widths: w.map(f64::from),
                auto: r.blend.auto,
            })
            .collect()
    }

    /// VID-09 "Overlapping regions": A 0-1920 and B 1480-3400 blend 440 px each, on facing sides.
    #[test]
    fn auto_widths_are_the_overlap_on_the_side_it_reaches() {
        let regions = [region(1, 0, 0, 1920, 1080), region(2, 1480, 0, 1920, 1080)];
        let w = blend_widths(&regions, |r| r.route.is_some());
        assert_eq!(w, [[0, 0, 440, 0], [0, 440, 0, 0]]);
        // A region on no route is not blended against.
        let w = blend_widths(&regions, |r| r.x == 0);
        assert_eq!(w, [[0, 0, 0, 0], [0, 440, 0, 0]]);
        // One region inside another blends no side of the outer one.
        let inner = [region(1, 0, 0, 1920, 1080), region(2, 100, 100, 200, 200)];
        assert_eq!(blend_widths(&inner, |_| true)[0], [0, 0, 0, 0]);
    }

    /// "Manual blend widths": stored widths are used, cut to the region; the limit refuses wider.
    #[test]
    fn manual_widths_are_cut_to_the_region_and_wider_ones_are_a_problem() {
        let mut r = region(1, 0, 0, 100, 50);
        r.blend = EdgeBlend {
            auto: false,
            top: 60,
            left: 0,
            right: 200,
            bottom: 10,
        };
        assert_eq!(blend_widths(&[r.clone()], |_| true), [[50, 0, 100, 10]]);
        assert!(r.blend.problem(100, 50).is_some());
        assert!(r.blend.clamp_to(100, 50));
        assert!(r.blend.problem(100, 50).is_none());
    }

    /// "Blend curve": across the band the two shares, brought back through the gamma, always add
    /// to the whole; at gamma 1 they are straight ramps.
    #[test]
    fn two_overlapping_regions_keep_the_brightness_constant_at_every_gamma() {
        let regions = [region(1, 0, 0, 1920, 1080), region(2, 1480, 0, 1920, 1080)];
        let rects = rects(&regions);
        for gamma in [0.5, 0.8, 1.0, 2.2] {
            for col in 1480..1920 {
                let x = f64::from(col) + 0.5;
                let a = blend_factor(&rects, 0, x, 540.0, gamma);
                let b = blend_factor(&rects, 1, x, 540.0, gamma);
                let sum = a.powf(1.0 / gamma) + b.powf(1.0 / gamma);
                assert!((sum - 1.0).abs() < 1e-9, "gamma {gamma} col {col}: {sum}");
                if gamma == 1.0 {
                    let want = (1920.0 - x) / 440.0;
                    assert!((a - want).abs() < 1e-9, "straight ramp at {col}");
                }
            }
        }
        // Outside the band each shows the whole picture.
        assert_eq!(blend_factor(&rects, 0, 100.0, 540.0, 0.8), 1.0);
        assert_eq!(blend_factor(&rects, 1, 3000.0, 540.0, 0.8), 1.0);
        // The midpoint moves with the gamma.
        let mid = |g| blend_factor(&rects, 0, 1700.0, 540.0, g);
        assert!(mid(0.5) > mid(1.0) && mid(1.0) > mid(2.0));
    }

    /// "More than two overlaps" (change log 5.1.3): three regions over one patch share it whole.
    #[test]
    fn three_regions_over_one_patch_share_it_whole() {
        let regions = [
            region(1, 0, 0, 1200, 1000),
            region(2, 800, 0, 1200, 1000),
            region(3, 400, 600, 1200, 1000),
        ];
        let all = rects(&regions);
        for (x, y) in [
            (1000.5, 800.5),
            (900.5, 700.5),
            (1100.5, 950.5),
            (850.0, 650.0),
        ] {
            let sum: f64 = (0..3).map(|i| blend_factor(&all, i, x, y, 1.0)).sum();
            assert!((sum - 1.0).abs() < 1e-9, "({x}, {y}): {sum}");
        }
        // Removing one recomputes: the other two still share the whole.
        let two = rects(&regions[..2]);
        let sum: f64 = (0..2)
            .map(|i| blend_factor(&two, i, 1000.5, 800.5, 1.0))
            .sum();
        assert!((sum - 1.0).abs() < 1e-9);
    }

    /// "More than two overlaps" where regions overlap only partly (A 0-1100 x 0-700, B 800-1920
    /// x 0-700, C 500-1400 x 500-1080 with a typed 120 top blend), and with A moved so another
    /// covers it top and bottom: at every point some region lights, the shares (brought back
    /// through the gamma) add to the whole, and a region alone at a point shows the whole
    /// picture there, however wide its widths in force are along that edge.
    #[test]
    fn partly_overlapping_regions_keep_the_brightness_constant_and_lone_areas_whole() {
        let mut c = region(3, 500, 500, 900, 580);
        c.blend = EdgeBlend {
            auto: false,
            top: 120,
            left: 0,
            right: 0,
            bottom: 0,
        };
        let layouts = [
            vec![
                region(1, 0, 0, 1100, 700),
                region(2, 800, 0, 1120, 700),
                c.clone(),
            ],
            vec![
                region(1, 300, 190, 1100, 700),
                region(2, 800, 0, 1120, 700),
                c,
            ],
        ];
        for regions in &layouts {
            let all = rects(regions);
            // Widths in force run along whole edges, wider than the overlap along part of them.
            assert!(all[0].widths.iter().any(|w| *w > 0.0));
            for gamma in [1.0, 0.8, 2.2] {
                for row in (0..1080).step_by(10) {
                    for col in (0..1920).step_by(10) {
                        let (x, y) = (f64::from(col) + 0.5, f64::from(row) + 0.5);
                        let covering: Vec<usize> =
                            (0..3).filter(|&i| all[i].covers(x, y)).collect();
                        if covering.is_empty() {
                            continue;
                        }
                        let shares: Vec<f64> = (covering.iter())
                            .map(|&i| blend_factor(&all, i, x, y, gamma))
                            .collect();
                        let sum: f64 = shares.iter().map(|f| f.powf(1.0 / gamma)).sum();
                        // C's own top band, where only C lights, feathers as typed.
                        let in_c_band = covering == [2] && y < 620.0;
                        if !in_c_band {
                            assert!((sum - 1.0).abs() < 1e-9, "({x}, {y}) g {gamma}: {shares:?}");
                        }
                        if covering.len() == 1 && !in_c_band {
                            assert_eq!(shares[0], 1.0, "lone at ({x}, {y})");
                        }
                    }
                }
            }
        }
        // The QA case: A's row 100 between x 524 and 800 is A's alone, so whole.
        let first = rects(&layouts[0]);
        for col in 524..800 {
            assert_eq!(
                blend_factor(&first, 0, f64::from(col) + 0.5, 100.5, 0.8),
                1.0
            );
        }
    }

    /// A lone region's blend feathers its rim.
    #[test]
    fn a_lone_region_feathers_its_rim() {
        let mut r = region(1, 0, 0, 1000, 1000);
        r.blend = EdgeBlend {
            auto: false,
            top: 100,
            left: 100,
            right: 100,
            bottom: 100,
        };
        let lone = rects(&[r]);
        assert_eq!(blend_factor(&lone, 0, 500.0, 500.0, 1.0), 1.0);
        assert!((blend_factor(&lone, 0, 50.0, 500.0, 1.0) - 0.5).abs() < 1e-9);
        assert_eq!(blend_factor(&lone, 0, 0.0, 500.0, 1.0), 0.0);
        // Overlapping regions without blends both show the whole picture (hard edges).
        let mut a = region(1, 0, 0, 1000, 100);
        let mut b = region(2, 500, 0, 1000, 100);
        for r in [&mut a, &mut b] {
            r.blend.auto = false;
        }
        let hard = rects(&[a, b]);
        assert_eq!(blend_factor(&hard, 0, 700.0, 50.0, 0.8), 1.0);
        assert_eq!(blend_factor(&hard, 1, 700.0, 50.0, 0.8), 1.0);
    }

    #[test]
    fn gamma_repairs_to_its_range_and_a_non_number_to_the_default() {
        let mut g = BlendGamma(0.0);
        assert!(g.repair());
        assert_eq!(g.0, MIN_BLEND_GAMMA);
        let mut g = BlendGamma(f64::NAN);
        assert!(g.repair());
        assert_eq!(g, BlendGamma::default());
        let mut g = BlendGamma(99.0);
        assert!(g.repair());
        assert_eq!(g.0, MAX_BLEND_GAMMA);
        assert!(!BlendGamma(1.0).clone().repair());
        assert!(mask_problem(&MediaRef::new("")).is_some());
        assert!(mask_problem(&MediaRef::new("a\nb.png")).is_some());
        assert!(mask_problem(&MediaRef::new("/m.png")).is_none());
    }
}
