// SPDX-License-Identifier: GPL-3.0-or-later

//! The stage host's state, the same on every platform: which stages and output routes the engine
//! wants, which displays exist, and where each route is. A [`Platform`] does the drawing and the
//! windows.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufRead, Write};
use std::time::Instant;

use openlab_core::stage_link::{
    Crowd, Display, EffectsState, FileId, FromStage, GUEST_PICTURES, GridShade, LINK_VERSION, Line,
    LinkLevel, MAX_PICTURES, MonitorLayout, PACE_MOST_DRIFT, PACE_SLACK, RouteOutput, RouteState,
    StageOutput, TextPicture, ToStage, decode_to_stage, effect_range, encode, read_line,
};
use std::sync::Arc;

use crate::effects::Chain;
use crate::load::{self, CardTimes, Load, Output, Shed, Shown, target_key};
use crate::monitor_layout::{CLONE_STEP, Frame, Report, fit_frame};

use openlab_core::{
    BlendRect, EffectId, EffectKind, HOLD_BEFORE_END, PictureFades, PictureLook, PictureParam,
    PictureRamp, PlanPass, RateWarp, RouteId, RouteScaling, StageId, VideoGeometry, WarpVertex,
    fade_factor, plan_point,
};

/// What a stage shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picture {
    /// Nothing plays on it.
    Black,
    /// The test card for a frame number (test support).
    #[cfg(feature = "test-support")]
    TestCard(u16),
}

/// One Video cue's picture as a stage draws it: where in its file it is and how opaque.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CuePicture {
    pub picture: u64,
    /// Seconds into the file (a still ignores it).
    pub position: f64,
    /// Seconds until the pass of its plan under way ends (infinite without one).
    pub left: f64,
    /// Seconds of the file it moves on by each second.
    pub speed: f64,
    /// Where it goes when that pass ends, when not straight on (a loop's start): the decoder
    /// gets that frame ready while the pass ends ([`PRIME_AHEAD`] before).
    pub next: Option<f64>,
    /// It stands still: paused, loaded, without a plan, or its plan is over (it holds its last
    /// frame). The frame at `position` is the one shown, however far ahead it is asked for.
    pub held: bool,
    /// Its plan ends with the pass under way: nothing past that pass's end is ever shown.
    pub last: bool,
    /// The number of the plan's pass it is in (`PlanPoint::pass`): a new number is a seam.
    pub pass: u64,
    /// Its integrated fades times how far its stop's fade has gone (1 until it stops, then
    /// down to 0, gone) times what a playlist's crossfade leaves of it. Drawn times the
    /// geometry's opacity.
    pub opacity: f32,
    /// `position` is already where it is at the refresh its frame is shown at (a picture on the
    /// video clock, its display's next refresh known): it is drawn there, with no frame ahead.
    pub at_refresh: bool,
    /// Where it sits on its stage, how opaque, its layer and its sampling.
    pub geometry: VideoGeometry,
    /// Its effects and its blend mode, drawn where the platform has built what draws them.
    pub look: Chain,
    /// An audition's, beside the show's: the first to go without what there is no room for.
    pub guest: bool,
}

/// How long before a jump in a picture's plan (the end of a loop's pass) its decoder is told
/// where the next pass starts, so it can have that frame ready at the seam.
pub const PRIME_AHEAD: f64 = 1.0;

impl CuePicture {
    /// Where in its file the picture is `ahead` seconds later (a frame shown at the display's
    /// next refresh): past the end of the pass under way, in the next pass; held when its plan
    /// is over, and where that plan will hold when it ends within `ahead` (the frame after its
    /// range is never asked for, so it is neither flashed nor held).
    pub fn position_after(&self, ahead: f64) -> f64 {
        if self.held || ahead <= 0.0 {
            return self.position;
        }
        match self.next {
            Some(next) if ahead >= self.left => next + (ahead - self.left) * self.speed,
            None if self.last => {
                let end = self.position + self.left * self.speed - HOLD_BEFORE_END;
                (self.position + ahead * self.speed)
                    .min(end)
                    .max(self.position)
            }
            _ => self.position + ahead * self.speed,
        }
    }

    /// The plan's pass the picture is in `ahead` seconds later: the next once the pass under way
    /// ends (never past a plan that is over, or about to be).
    pub fn pass_after(&self, ahead: f64) -> u64 {
        let crosses = !self.held && !self.last && ahead > 0.0 && ahead >= self.left;
        self.pass.saturating_add(u64::from(crosses))
    }

    /// The jump the decoder may get ready for now, if one is near.
    pub fn upcoming(&self) -> Option<f64> {
        self.next.filter(|_| self.left <= PRIME_AHEAD)
    }
}

/// One stage, or one region of it, as a target draws it: the stage's pixel size, what it shows
/// behind its cues, its cues' pictures, the earliest started first (so the later-started is
/// drawn on top), and where on the target the part drawn lands.
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub stage: StageId,
    pub width: u32,
    pub height: u32,
    pub picture: Picture,
    pub cues: Vec<CuePicture>,
    pub place: Placement,
    /// The region's test grid, drawn over its cues' pictures; `None`: none.
    pub grid: Option<GridShade>,
    /// How the region's edges fade, with its stage's other regions; `None`: no blend.
    pub blend: Option<LayerBlend>,
    /// The stage's mask, over the whole layer after its blend; `None`: none.
    pub mask: Option<crate::mask::Mask>,
    /// The region's warp on its route as the triangles it is drawn in (`Warp::triangles`):
    /// what the layer shows (black, pictures, grid) is drawn as the region unwarped, then
    /// through these onto its route; `None`: unwarped.
    pub warp: Option<Arc<[WarpVertex]>>,
    /// It is there for auditions alone: without them nothing of its stage would be drawn here.
    pub guest: bool,
}

/// A region's blend as its layer draws it: every routed region of its stage (stage pixels),
/// which one it is and the stage's gamma (`openlab_core::blend_factor`, which the shader does).
#[derive(Clone, Debug, PartialEq)]
pub struct LayerBlend {
    pub rects: Vec<BlendRect>,
    pub own: usize,
    pub gamma: f64,
}

/// The bars of a region's test grid in stage pixels, each as quad corners (top left, top right,
/// bottom left, bottom right) cut to the region `region` (left, top, width, height) of a stage of
/// `stage` pixels: the region's outline, the stage's centre lines and a line every 128 pixels
/// from the centre (every 128 times as many as the stage's longer side takes to keep to 32 a
/// side). The bars are a few pixels thick, thicker on a larger stage.
pub fn grid_bars(stage: (u32, u32), region: [u32; 4]) -> Vec<[[f64; 2]; 4]> {
    let (w, h) = (f64::from(stage.0), f64::from(stage.1));
    let [rx, ry, rw, rh] = region.map(f64::from);
    let (left, top, right, bottom) = (rx, ry, rx + rw, ry + rh);
    let thick = (w.min(h) / GRID_LINE_PER).round().clamp(2.0, 8.0);
    let step = 128.0 * (w.max(h) / 4096.0).ceil().max(1.0);
    let mut bars = Vec::new();
    let mut rect = |l: f64, t: f64, r: f64, b: f64| {
        let (l, t, r, b) = (l.max(left), t.max(top), r.min(right), b.min(bottom));
        if r > l && b > t {
            bars.push([[l, t], [r, t], [l, b], [r, b]]);
        }
    };
    rect(left, top, right, top + thick);
    rect(left, bottom - thick, right, bottom);
    rect(left, top, left + thick, bottom);
    rect(right - thick, top, right, bottom);
    for x in grid_lines((w / 2.0).floor(), w, step) {
        rect(x - thick / 2.0, top, x + thick / 2.0, bottom);
    }
    for y in grid_lines((h / 2.0).floor(), h, step) {
        rect(left, y - thick / 2.0, right, y + thick / 2.0);
    }
    bars
}

/// The positions of a grid's lines along one axis of `extent` pixels: the centre `c` and every
/// `step` from it that lies inside.
fn grid_lines(c: f64, extent: f64, step: f64) -> Vec<f64> {
    let mut at = vec![c];
    let mut d = step;
    while c - d >= 0.0 || c + d <= extent {
        at.extend(
            [c - d, c + d]
                .into_iter()
                .filter(|x| (0.0..=extent).contains(x)),
        );
        d += step;
    }
    at
}

/// A grid bar's thickness: stage pixels per 360 pixels of its shorter side (3 on 1080 lines),
/// at least 2 and at most 8.
const GRID_LINE_PER: f64 = 360.0;

/// Where a rectangle of a stage lands on a target (QLab 5 manual pp. 229-234): `region` (left,
/// top, width, height in stage pixels) fills a route of `route` pixels, which is turned clockwise
/// by `rotation` degrees and put on the target by `scaling`, centred. What lands outside the
/// target is cut off; the rest of the target is black.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub region: [u32; 4],
    pub route: (u32, u32),
    pub rotation: u16,
    pub scaling: RouteScaling,
    /// Rear projection: the route is mirrored left to right on the display (its own rectangle).
    pub mirror: bool,
    /// The pixel size of the display the route is shown on, which the scaling is worked out
    /// against whatever size the target is drawn at (a probe draws a display smaller); `None`:
    /// the target's own (a monitor window, a stage's own probe).
    pub screen: Option<(u32, u32)>,
    /// Where on the display the route is shown: left, top, right and bottom as fractions of the
    /// display from its top left. A route shown on a part of a display (a splitter's output) is
    /// put on that part as though it were a whole display, `screen` being the part's pixel size.
    pub part: [f64; 4],
}

/// The whole of a display: [`Placement::part`] of a route that is not on a part of one.
pub const WHOLE_DISPLAY: [f64; 4] = [0.0, 0.0, 1.0, 1.0];

impl Placement {
    /// A whole stage of `width` x `height` fitted to the target, its shape kept: a monitor
    /// window, or a probe of the stage itself.
    pub fn whole(width: u32, height: u32) -> Self {
        Self {
            region: [0, 0, width, height],
            route: (width, height),
            rotation: 0,
            scaling: RouteScaling::Fit,
            mirror: false,
            screen: None,
            part: WHOLE_DISPLAY,
        }
    }

    /// The region's rectangle on a target of `size` pixels: left, top, right, bottom as
    /// fractions of the target from its top left (a scaling that overhangs goes past 0 or 1,
    /// or past the part of the display it is shown on). Worked out on the display's own size
    /// when it is known, so a target of another size (of its shape) shows the same.
    pub fn dest(&self, size: (u32, u32)) -> [f64; 4] {
        let [l, t, r, b] = self.dest_in_part(size);
        let [pl, pt, pr, pb] = self.part;
        let (pw, ph) = (pr - pl, pb - pt);
        [pl + l * pw, pt + t * ph, pl + r * pw, pt + b * ph]
    }

    /// Where the region lands that stays on its part of the display: `dest` cut at the part's
    /// edges (what a scaling that overhangs would draw outside it is not drawn).
    pub fn lands(&self, size: (u32, u32)) -> [f64; 4] {
        let [l, t, r, b] = self.dest(size);
        let [pl, pt, pr, pb] = self.part;
        [
            l.max(pl),
            t.max(pt),
            r.min(pr).max(l.max(pl)),
            b.min(pb).max(t.max(pt)),
        ]
    }

    /// The region's rectangle as fractions of the part of the display it is shown on.
    fn dest_in_part(&self, size: (u32, u32)) -> [f64; 4] {
        let [pl, pt, pr, pb] = self.part;
        let (tw, th) = self.screen.unwrap_or((
            (f64::from(size.0) * (pr - pl)).round().max(1.0) as u32,
            (f64::from(size.1) * (pb - pt)).round().max(1.0) as u32,
        ));
        let (tw, th) = (f64::from(tw.max(1)), f64::from(th.max(1)));
        let (rw, rh) = (
            f64::from(self.route.0.max(1)),
            f64::from(self.route.1.max(1)),
        );
        let (rw, rh) = if matches!(self.rotation, 90 | 270) {
            (rh, rw)
        } else {
            (rw, rh)
        };
        let (w, h) = match self.scaling {
            RouteScaling::Centre => (rw, rh),
            RouteScaling::Fit => {
                let s = (tw / rw).min(th / rh);
                (rw * s, rh * s)
            }
            RouteScaling::Fill => {
                let s = (tw / rw).max(th / rh);
                (rw * s, rh * s)
            }
            RouteScaling::Stretch => (tw, th),
        };
        let (left, top) = ((tw - w) / 2.0, (th - h) / 2.0);
        [left / tw, top / th, (left + w) / tw, (top + h) / th]
    }

    /// Where the stage point `[x, y]` (stage pixels from its top left) lands on a target of
    /// `size` pixels, as fractions of the target from its top left.
    pub fn map(&self, size: (u32, u32), [x, y]: [f64; 2]) -> [f64; 2] {
        let [rx, ry, rw, rh] = self.region.map(f64::from);
        // Where in the route, 0 to 1 from its top left.
        self.map_route(size, [(x - rx) / rw.max(1.0), (y - ry) / rh.max(1.0)])
    }

    /// Where the point `[u, v]` of the route (fractions of it from its top left) lands on a
    /// target of `size` pixels, as fractions of the target from its top left.
    pub fn map_route(&self, size: (u32, u32), [u, v]: [f64; 2]) -> [f64; 2] {
        // A quarter turn clockwise takes the route's top edge down the right side.
        let (u, v) = match self.rotation {
            90 => (1.0 - v, u),
            180 => (1.0 - u, 1.0 - v),
            270 => (v, 1.0 - u),
            _ => (u, v),
        };
        // Rear projection mirrors across the route's rectangle on the display, after the turn.
        let u = if self.mirror { 1.0 - u } else { u };
        let [l, t, r, b] = self.dest(size);
        [l + u * (r - l), t + v * (b - t)]
    }
}

/// A route's alignment guides as a display draws them, over everything on it (QLab 5 manual
/// p. 233): an outline of the route's whole raster, its centre lines, marks at its corners and
/// centre, and its name, in its colour, placed (turned and scaled) as the route's regions are.
#[derive(Clone, Debug, PartialEq)]
pub struct Guide {
    pub route: RouteId,
    pub name: String,
    pub colour: [u8; 3],
    /// The route's whole raster on the display: `region` covers the route.
    pub place: Placement,
}

/// A guide line's thickness, in display pixels per 360 pixels of the display's shorter side
/// (3 on a 1080-line display), at least [`GUIDE_LINE_LEAST`] and at most [`GUIDE_LINE_MOST`].
const GUIDE_LINE_PER: f64 = 360.0;
const GUIDE_LINE_LEAST: f64 = 2.0;
const GUIDE_LINE_MOST: f64 = 8.0;
/// A registration mark's circle radius as a fraction of the route's shorter side (50 pixels on a
/// 1080-line route). The marks at the corners are centred on the corners themselves, so the
/// route's edge cuts each into a quarter; the diameters reach [`GUIDE_MARK_REACH`] times the
/// radius.
const GUIDE_MARK_RADIUS: f64 = 0.046;
const GUIDE_MARK_REACH: f64 = 1.2;
/// The short quads a mark's circle is drawn with.
const GUIDE_RING_STEPS: u32 = 32;
/// The name's height as a fraction of the route's height, and where its centre is (fractions of
/// the route from its top left: in the top left quarter, clear of the centre lines and marks).
const GUIDE_LABEL_HEIGHT: f64 = 0.06;
const GUIDE_LABEL_CENTRE: (f64, f64) = (0.25, 0.25);
/// The widest the name may be, as a fraction of the route's width (within its quarter): a
/// longer one is drawn smaller.
const GUIDE_LABEL_WIDEST: f64 = 0.4;
/// The name's least and greatest height in display pixels.
pub const GUIDE_LABEL_LEAST_PX: u32 = 10;
pub const GUIDE_LABEL_MOST_PX: u32 = 256;

impl Guide {
    /// Route pixels per display pixel across the route's x and its y: the route as turned and
    /// scaled onto the display (its own size when known, else the target's), so lines and the
    /// name are as thick on a probe drawn smaller as on the display.
    fn route_per_pixel(&self, target: (u32, u32)) -> (f64, f64) {
        let (tw, th) = self.place.screen.unwrap_or(target);
        let [l, t, r, b] = self.place.dest_in_part(target);
        let (across, down) = ((r - l) * f64::from(tw), (b - t) * f64::from(th));
        // A quarter turn lays the route's x down the display.
        let (along_x, along_y) = if matches!(self.place.rotation, 90 | 270) {
            (down, across)
        } else {
            (across, down)
        };
        let (rw, rh) = (
            f64::from(self.place.route.0.max(1)),
            f64::from(self.place.route.1.max(1)),
        );
        (rw / along_x.max(1e-6), rh / along_y.max(1e-6))
    }

    /// The guide's lines as quads in route pixels (each four corners: top left, top right,
    /// bottom left, bottom right): the outline inside the route's edge, the two centre lines,
    /// and a registration mark (a circle crossed by its two diameters, round on the display) at
    /// each corner and at the centre. Each line is a few display pixels thick (`GUIDE_LINE_*`).
    pub fn quads(&self, target: (u32, u32)) -> Vec<[[f64; 2]; 4]> {
        let (kx, ky) = self.route_per_pixel(target);
        let (tw, th) = self.place.screen.unwrap_or(target);
        let line =
            (f64::from(tw.min(th)) / GUIDE_LINE_PER).clamp(GUIDE_LINE_LEAST, GUIDE_LINE_MOST);
        // Across x a vertical line is `vx` route pixels thick, across y a horizontal one `hy`.
        let (vx, hy) = (line * kx, line * ky);
        let (rw, rh) = (
            f64::from(self.place.route.0.max(1)),
            f64::from(self.place.route.1.max(1)),
        );
        let (cx, cy) = (rw / 2.0, rh / 2.0);
        let rect = |l: f64, t: f64, r: f64, b: f64| [[l, t], [r, t], [l, b], [r, b]];
        let mut quads = vec![
            rect(0.0, 0.0, rw, hy),
            rect(0.0, rh - hy, rw, rh),
            rect(0.0, 0.0, vx, rh),
            rect(rw - vx, 0.0, rw, rh),
            rect(0.0, cy - hy / 2.0, rw, cy + hy / 2.0),
            rect(cx - vx / 2.0, 0.0, cx + vx / 2.0, rh),
        ];
        let short = rw.min(rh);
        // The circle's radius on the display, from the route's shorter side across its x.
        let radius = short * GUIDE_MARK_RADIUS / kx;
        let marks = [(0.0, 0.0), (rw, 0.0), (0.0, rh), (rw, rh), (cx, cy)];
        for (x, y) in marks {
            // The two diagonals, reaching a little past the circle (in display pixels, so
            // they are at 45 degrees on the display), a line thick across.
            let reach = radius * GUIDE_MARK_REACH;
            let half = line / 2.0 / std::f64::consts::SQRT_2;
            let at = |dx: f64, dy: f64| [x + dx * kx, y + dy * ky];
            for (from, to, side) in [
                ((-reach, -reach), (reach, reach), (half, -half)),
                ((-reach, reach), (reach, -reach), (half, half)),
            ] {
                quads.push([
                    at(from.0 + side.0, from.1 + side.1),
                    at(to.0 + side.0, to.1 + side.1),
                    at(from.0 - side.0, from.1 - side.1),
                    at(to.0 - side.0, to.1 - side.1),
                ]);
            }
            // The circle: a ring of short quads, round on the display.
            let ring = |r: f64, a: f64| [x + r * a.cos() * kx, y + r * a.sin() * ky];
            let inner = (radius - line).max(0.0);
            for k in 0..GUIDE_RING_STEPS {
                let step = std::f64::consts::TAU / f64::from(GUIDE_RING_STEPS);
                let (a0, a1) = (step * f64::from(k), step * f64::from(k + 1));
                quads.push([
                    ring(radius, a0),
                    ring(radius, a1),
                    ring(inner, a0),
                    ring(inner, a1),
                ]);
            }
        }
        quads
    }

    /// The height in display pixels the name is drawn at on a target of `target` pixels.
    pub fn label_height(&self, target: (u32, u32)) -> u32 {
        let (kx, ky) = self.route_per_pixel(target);
        // The height up and down the display: the route's y, or its x when turned a quarter.
        let (side, per) = if matches!(self.place.rotation, 90 | 270) {
            (f64::from(self.place.route.0.max(1)), kx)
        } else {
            (f64::from(self.place.route.1.max(1)), ky)
        };
        let px = side * GUIDE_LABEL_HEIGHT / per;
        (px.round() as u32).clamp(GUIDE_LABEL_LEAST_PX, GUIDE_LABEL_MOST_PX)
    }

    /// Where the name drawn `size` display pixels (width, height) lands, in route pixels (left,
    /// top, right, bottom): centred on `GUIDE_LABEL_CENTRE`, made smaller if it would be wider
    /// than `GUIDE_LABEL_WIDEST` of the route's side that lies across the display. The name is
    /// never turned with the route, so on a route turned a quarter its box is as long in route x
    /// as the name is high on the display.
    pub fn label_box(&self, target: (u32, u32), (w, h): (u32, u32)) -> [f64; 4] {
        let (kx, ky) = self.route_per_pixel(target);
        let (rw, rh) = (
            f64::from(self.place.route.0.max(1)),
            f64::from(self.place.route.1.max(1)),
        );
        let quarter = matches!(self.place.rotation, 90 | 270);
        // The name's extent along the route's x and y, and the route's side across the display.
        let (mut lw, mut lh, across) = if quarter {
            (f64::from(h) * kx, f64::from(w) * ky, rh)
        } else {
            (f64::from(w) * kx, f64::from(h) * ky, rw)
        };
        let widest = across * GUIDE_LABEL_WIDEST;
        let shown = if quarter { lh } else { lw };
        if shown > widest {
            let k = widest / shown;
            lw *= k;
            lh *= k;
        }
        let (cx, cy) = (rw * GUIDE_LABEL_CENTRE.0, rh * GUIDE_LABEL_CENTRE.1);
        [cx - lw / 2.0, cy - lh / 2.0, cx + lw / 2.0, cy + lh / 2.0]
    }

    /// The name's four corners in route pixels (top left, top right, bottom left, bottom right
    /// as they appear on the display), so the text reads upright on the display whatever the
    /// route's turn or mirroring: each corner of [`Guide::label_box`] is put where the route's
    /// placement lands it and the four are named by where that is.
    pub fn label_quad(&self, target: (u32, u32), drawn: (u32, u32)) -> [[f64; 2]; 4] {
        let [l, t, r, b] = self.label_box(target, drawn);
        let corners = [[l, t], [r, t], [l, b], [r, b]];
        let on_display = corners.map(|c| self.place.map(target, c));
        let cx = on_display.iter().map(|p| p[0]).sum::<f64>() / 4.0;
        let cy = on_display.iter().map(|p| p[1]).sum::<f64>() / 4.0;
        let mut quad = corners;
        for (corner, at) in corners.iter().zip(&on_display) {
            let slot = usize::from(at[0] > cx) + 2 * usize::from(at[1] > cy);
            if let Some(place) = quad.get_mut(slot) {
                *place = *corner;
            }
        }
        quad
    }
}

/// Where a picture is in its run.
#[derive(Clone, Debug, PartialEq)]
enum Run {
    /// Loaded at `offset`, not playing yet.
    Held { offset: f64 },
    /// Playing from sample `at`, `offset` seconds into the file, `action` seconds into its
    /// cue's action and `into` seconds into `plan` then; held at `offset` without a plan. With
    /// `warp` (a Fade cue moving its rate) `into` is its own time, which the warp turns into the
    /// plan's.
    Playing {
        at: u64,
        offset: f64,
        action: f64,
        plan: Vec<PlanPass>,
        into: f64,
        warp: Option<Arc<RateWarp>>,
    },
    /// Holding the frame at `offset` from sample `at`, `action` seconds into its cue's action,
    /// in pass `pass` of the plan it was playing (so its decoder sees no seam at the pause).
    Paused {
        at: u64,
        offset: f64,
        action: f64,
        pass: u64,
    },
}

/// Where a run is at a sample: its file position, the pass's time left and next jump, whether
/// its plan is over, and how far into its cue's action it is.
struct Place {
    position: f64,
    left: f64,
    speed: f64,
    next: Option<f64>,
    held: bool,
    last: bool,
    action: f64,
    pass: u64,
}

/// One Video cue run's picture on the stage host.
#[derive(Clone, Debug)]
struct Pic {
    stage: StageId,
    run: Run,
    /// Where it was before its last change, for the samples before that change is due (a
    /// pause or resume dated a little ahead of the clock).
    before: Option<Run>,
    /// The sample it first played on: drawn from then on.
    since: Option<u64>,
    /// Fading out from sample `.0` over `.1` samples; gone on sample `.2` (the fade's end, or
    /// the stop's cut if that comes first).
    stop: Option<(u64, u64, u64)>,
    /// Not seen from sample `.2` on, for good, fading from sample `.0` over `.1` samples until then
    /// ([`ToStage::Hush`]).
    hush: Option<(u64, u64, u64)>,
    /// When its cue was started, for the stacking (later on top), as its plays say.
    order: (u64, u64),
    geometry: VideoGeometry,
    /// Its blend mode and effects, and the same as they are drawn.
    look: PictureLook,
    chain: Chain,
    /// An audition's ([`CuePicture::guest`]).
    guest: bool,
    /// What it goes without for the graphics card's sake, to the end of its run.
    shed: Shed,
    /// The engine knows that it does.
    told_shed: bool,
    /// The operator was told that they are still being built ([`BUILD_LATE`]).
    told_unbuilt: bool,
    /// Its integrated fades, as its last play gave them.
    fades: PictureFades,
    /// The geometry values Fade cues move (VID-05), drawn over `geometry`'s: per value, its
    /// ramps by start sample, each in force from its sample until the next one's.
    ramps: BTreeMap<PictureParam, Vec<PictureRamp>>,
    /// The numbers of its effects Fade cues move (VID-10), by effect and the number's key, in
    /// the same way: only ones its `look` has, so no more than its effects have numbers.
    effect_ramps: BTreeMap<(EffectId, &'static str), Vec<PictureRamp>>,
    /// What a playlist's crossfade leaves of it ([`ToStage::Cross`]), by sample as `ramps`.
    crosses: Vec<Cross>,
    /// On the video clock while playing (its last play `paced`).
    pace: Option<Pace>,
}

/// Most ramps of one value kept at once: the one in force and those dated ahead of the clock
/// (a lookahead holds one or two; a hostile engine cannot grow the list past this).
const MAX_RAMPS: usize = 8;

/// What is in force from a sample on, until the next of its list.
trait Dated {
    fn at(&self) -> u64;
}

impl Dated for PictureRamp {
    fn at(&self) -> u64 {
        self.at
    }
}

/// The rise and the fall of a [`ToStage::Cross`] and the sample they are in force from.
#[derive(Clone, Debug)]
struct Cross {
    at: u64,
    rise: Box<PictureRamp>,
    fall: Box<PictureRamp>,
}

impl Dated for Cross {
    fn at(&self) -> u64 {
        self.at
    }
}

/// Takes `ramp` into `list` from its sample on: a ramp dated at or after it is replaced, and
/// ramps the clock (`clock`) has left behind for a later one are dropped.
fn take_ramp<T: Dated>(list: &mut Vec<T>, ramp: T, clock: u64) {
    list.retain(|r| r.at() < ramp.at());
    list.push(ramp);
    // The last one started by the clock is in force; those before it are over.
    let current = list.iter().rposition(|r| r.at() <= clock).unwrap_or(0);
    list.drain(..current);
    if list.len() > MAX_RAMPS {
        let over = list.len() - MAX_RAMPS;
        list.drain(..over);
    }
}

/// The value `list` gives on sample `clock` and the ramp that gives it: the one in force, or
/// where the first dated ahead starts.
fn ramped(list: &[PictureRamp], clock: u64) -> Option<(f64, &PictureRamp)> {
    match list.iter().rev().find(|r| r.at <= clock) {
        Some(r) => Some((r.value(clock), r)),
        None => list.first().map(|r| (r.from, r)),
    }
}

/// How long building what draws effects may take before the operator is told, of each picture
/// played with any, that it is drawn plain for now. Compiling takes well under a second.
pub const BUILD_LATE: std::time::Duration = std::time::Duration::from_secs(10);

/// A paced play from sample `at`: it keeps the display it was paced by, and its anchor when the
/// play is from the same sample (a plan sent again: what was told stays told) or from a sample
/// it told the engine (the engine following that report), so the picture moves on unbroken; any
/// other play is anchored where the engine's clock reaches it.
///
/// The engine answers a report with a play from its sample only after a round trip, and a
/// stage host that fell behind (its main thread held, its input backed up) may have told
/// another since, which the engine drops as of a play it has replaced: so a play is matched
/// against every report still kept, not only the last, and what the picture moved since that
/// report (in the later ones too) is told again of the new play at once.
fn repace(was: Option<Pace>, at: u64) -> Pace {
    let Some(was) = was else {
        return Pace::default();
    };
    if let Some((a, d)) = was.anchor.filter(|(a, _)| *a == at) {
        return Pace {
            anchor: Some((a, d)),
            ..was
        };
    }
    let told = (was.told.iter().rev()).find(|t| t.at == at);
    let anchor = told.map(|t| (t.at, t.display));
    // Of the new play: where the picture was from it as last followed, less what that report
    // told (which the new play takes).
    let off = told.map_or(0.0, |t| was.off - t.off);
    Pace {
        display: was.display,
        period: was.period,
        anchor,
        told: Vec::new(),
        told_off: 0.0,
        off,
        seen: if anchor.is_some() { was.seen } else { None },
    }
}

/// Most reports a paced picture keeps for the play the engine sends back from one: a stage host
/// tells one at most every [`PACE_STEP`] of drift, so these span seconds of a display's clock
/// far from the engine's, past any round trip that still follows it.
const MAX_TOLD: usize = 16;

/// A position told the engine (`FromStage::Paced`), kept for the play the engine sends back.
#[derive(Clone, Copy, Debug)]
struct Told {
    /// The report's sample (`at`), which the engine's play following it is dated.
    at: u64,
    /// The display's clock that puts the told position on that sample.
    display: f64,
    /// The picture's distance from the engine's clock it told (`Pace::told_off` then).
    off: f64,
}

impl Pic {
    /// Puts picture `id`'s paced run (its play dated `played`) on the engine's clock from
    /// sample `clock`, where its display's clock had taken it, and says so for `reason`.
    fn lose_pace(
        &mut self,
        id: u64,
        played: u64,
        (clock, rate): (u64, u32),
        reason: &str,
    ) -> FromStage {
        self.unpace(clock, rate);
        let (at, into) = match self.run {
            Run::Playing { at, into, .. } => (at, into),
            _ => (clock, 0.0),
        };
        FromStage::PaceLost {
            picture: id,
            from: played,
            at,
            into: into.clamp(0.0, openlab_core::MAX_TIME),
            reason: reason.to_owned(),
        }
    }

    /// Puts a paced playing run on the engine's clock from sample `clock`, where its display's
    /// clock had taken it.
    fn unpace(&mut self, clock: u64, rate: u32) {
        let own = (self.pace.take()).and_then(|p| p.own(clock, rate));
        if let (
            Some(own),
            Run::Playing {
                at, action, into, ..
            },
        ) = (own, &mut self.run)
            && clock >= *at
        {
            let ran = own.saturating_sub(*at) as f64 / f64::from(rate.max(1));
            *into += ran;
            *action += ran;
            *at = clock;
        }
    }

    fn ramp(&mut self, param: PictureParam, ramp: PictureRamp, clock: u64) {
        take_ramp(self.ramps.entry(param).or_default(), ramp, clock);
    }

    /// Takes `ramp` for number `param` of its effect `effect`, of kind `kind`; one that its
    /// effects do not have moves nothing.
    fn effect_ramp(
        &mut self,
        (effect, kind, param): (EffectId, EffectKind, &str),
        ramp: PictureRamp,
        clock: u64,
    ) {
        let own = (self.look.picture_effects.get(effect)).filter(|e| e.kind() == Some(kind));
        let number = effect_range(kind, param)
            .and_then(|_| kind.params().iter().find(|spec| spec.key == param));
        if let (Some(_), Some(spec)) = (own, number) {
            let key = (effect, spec.key.as_ref());
            take_ramp(self.effect_ramps.entry(key).or_default(), ramp, clock);
        }
    }

    /// Takes `look`, which ends the ramps of its effects when they are not the same ones in the
    /// same order.
    fn set_look(&mut self, look: PictureLook) {
        if !self.look.same_effects(&look) {
            self.effect_ramps.clear();
        }
        self.chain = Chain::from(&look);
        self.look = look;
    }

    /// What a playlist's crossfade leaves of it on sample `clock`: all of it where none does.
    fn crossed(&self, clock: u64) -> f64 {
        let due = self.crosses.iter().rev().find(|c| c.at <= clock);
        (due.or(self.crosses.first())).map_or(1.0, |c| {
            (c.rise.value(clock) * c.fall.value(clock)).clamp(0.0, 1.0)
        })
    }

    /// What its picture goes through on sample `clock`: the numbers Fade cues move as their
    /// ramps have them, the rest its own.
    fn chain_at(&self, clock: u64) -> Chain {
        if self.effect_ramps.is_empty() {
            return self.chain;
        }
        let mut look = self.look.clone();
        for ((effect, key), list) in &self.effect_ramps {
            let kind = (look.picture_effects.get(*effect)).and_then(|e| e.kind());
            if let (Some(kind), Some((value, _))) = (kind, ramped(list, clock)) {
                (look.picture_effects).set_number(*effect, kind, key, value);
            }
        }
        Chain::from(&look)
    }

    /// Its geometry on sample `clock`: the values Fade cues move as their ramps have them, the
    /// rest its own.
    fn geometry_at(&self, clock: u64) -> VideoGeometry {
        let mut g = self.geometry;
        for (param, list) in &self.ramps {
            let Some((value, ramp)) = ramped(list, clock) else {
                continue;
            };
            // A path may run past a value's range: the picture stops at its limit (Q876). A
            // turn's ramp turns its own turn.
            param.set(
                &mut g,
                PictureParam::clamp(*param, value),
                ramp.turn.as_ref(),
            );
        }
        g
    }

    fn place(run: &Run, clock: u64, rate: u32) -> Place {
        // Standing still, it is asked for its own frame whatever the look-ahead: a frame due a
        // refresh later is the same one, and never one past the range it was held in.
        let still = |offset, action, pass| Place {
            position: offset,
            left: f64::INFINITY,
            speed: 1.0,
            next: None,
            held: true,
            last: false,
            action,
            pass,
        };
        match run {
            Run::Held { offset } => still(*offset, 0.0, 0),
            Run::Paused {
                offset,
                action,
                pass,
                ..
            } => still(*offset, *action, *pass),
            Run::Playing {
                at,
                offset,
                action,
                plan,
                into,
                warp,
            } => {
                // Signed: a picture on the video clock may be behind its play's sample (its
                // display's clock behind the engine's when it was told where it was).
                let elapsed = (clock as f64 - *at as f64) / f64::from(rate.max(1));
                let action = (action + elapsed).max(0.0);
                let own = (into + elapsed).max(0.0);
                let (t, rate_now) = match warp {
                    Some(w) => (w.plan_at(own), w.rate_at(own)),
                    None => (own, 1.0),
                };
                match plan_point(plan, t) {
                    Some(p) => Place {
                        position: p.position,
                        // In the clock's seconds, as the glide reaches the pass's end.
                        left: match warp {
                            Some(w) => (w.own_at(t + p.left) - own).max(0.0),
                            None => p.left,
                        },
                        speed: p.speed * rate_now,
                        next: p.next,
                        held: p.ended,
                        last: p.last,
                        action,
                        pass: p.pass,
                    },
                    // No plan: held where it is (a still has no position; a movie never runs
                    // on past the range it was given).
                    None => still(*offset, action, 0),
                }
            }
        }
    }

    /// What is drawn at sample `clock`, if anything.
    fn at(&self, picture: u64, clock: u64, rate: u32) -> Option<CuePicture> {
        let since = self.since?;
        if clock < since {
            return None;
        }
        let due = match self.run {
            Run::Held { .. } => true,
            Run::Playing { at, .. } | Run::Paused { at, .. } => clock >= at,
        };
        let run = if due {
            &self.run
        } else {
            self.before.as_ref().unwrap_or(&self.run)
        };
        let stopping = left_of(self.stop, clock)?;
        // The lower of the two: a stop neither shows a hushed picture again nor fades it anew.
        let stopping = stopping.min(left_of(self.hush, clock).unwrap_or(0.0));
        // A paced run's plan moves on by its display's clock, and is drawn where it is at the
        // refresh its frame is shown at when that is known; a run before a change dated ahead
        // is on the engine's.
        let (own, at_refresh) = match &self.pace {
            Some(p) if due => match p.shown_after(clock) {
                Some(s) => (p.own(s, rate).unwrap_or(s), true),
                None => (p.own(clock, rate).unwrap_or(clock), false),
            },
            _ => (clock, false),
        };
        let place = Self::place(run, own, rate);
        let faded = fade_factor(&self.fades, place.action, place.position) as f32;
        Some(CuePicture {
            picture,
            position: place.position,
            left: place.left,
            speed: place.speed,
            next: place.next,
            held: place.held,
            last: place.last,
            pass: place.pass,
            opacity: stopping * faded * self.crossed(clock) as f32,
            geometry: self.geometry_at(clock),
            look: self.chain_at(clock).shed(self.shed),
            guest: self.guest,
            at_refresh,
        })
    }
}

/// What a fade out from sample `.0` over `.1` samples, cut on sample `.2`, leaves on sample `clock`;
/// `None` once it is over.
fn left_of(fade: Option<(u64, u64, u64)>, clock: u64) -> Option<f32> {
    let Some((at, fade, end)) = fade else {
        return Some(1.0);
    };
    if clock >= end {
        return None;
    }
    let gone = clock.saturating_sub(at);
    (gone == 0 || gone < fade).then(|| 1.0 - gone as f32 / fade.max(1) as f32)
}

/// What became of one display's frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presented {
    Drawn,
    /// The window is up but could not take this frame (the system gave no drawable for it in
    /// time, as under heavy GPU load): it keeps showing what it showed.
    Skipped,
}

/// A display's clock as a picture on the video clock is paced by (`Platform::display_clock`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refresh {
    /// Its own clock (`time`, seconds from any start) at the refresh a frame drawn now is shown
    /// at, `lead` seconds from now (negative: a refresh already shown, read late). It moves on
    /// one refresh at a time, at the display's rate, which drifts from the audio device's.
    At { time: f64, lead: f64 },
    /// It gives no refresh clock: a picture paced by it follows the engine's clock, said once.
    None,
    /// Its clock has yet to be read (just plugged in): a picture paced by it waits on the
    /// engine's clock, nothing said.
    Pending,
    /// Not known on this platform (offscreen with no hand-moved display clock): a paced picture
    /// keeps to the engine's clock as if its display did, and nothing is said.
    Engine,
}

/// How far (seconds) a paced picture's display may take it from where the engine's clock would
/// before the engine is told (`FromStage::Paced`): under a frame, and over what a display's
/// clock is read to.
pub const PACE_STEP: f64 = 0.0005;

/// How slowly (seconds of the display's clock) the told distance from the engine's clock follows
/// the measured one: the engine's clock is known here only to a few milliseconds (between its
/// messages, or a block of its samples), and the engine should follow the display's drift, not
/// that.
pub const PACE_SMOOTHING: f64 = 2.0;

/// A picture on the video clock: its plan moves on by its stage's display's clock.
#[derive(Clone, Debug, Default)]
struct Pace {
    /// The display it is paced by, once one of its stage's regions is shown on one.
    display: Option<String>,
    /// That display's refresh period in the engine's samples (a 60th of a second where its rate
    /// is not known).
    period: u64,
    /// Its run's `at` and the display's clock then: its plan moves on by the display's clock
    /// from there.
    anchor: Option<(u64, f64)>,
    /// The positions told the engine of this play, oldest first (at most [`MAX_TOLD`]), for
    /// the play the engine sends back from one's sample.
    told: Vec<Told>,
    /// How far (seconds) the picture was from the engine's clock when last told (`PACE_STEP`).
    told_off: f64,
    /// That distance as followed (smoothed on a real display, `PACE_SMOOTHING`).
    off: f64,
    /// The display's clock at its latest refresh read, and the engine's sample at that refresh
    /// (when it is shown; offscreen, when it was read): before and after it the plan runs by
    /// the engine's clock from there.
    seen: Option<(u64, f64)>,
}

impl Pace {
    /// The sample of the engine's clock its run's plan is at on sample `clock` (by the display's
    /// clock as last seen); `None` before it is anchored.
    fn own(&self, clock: u64, rate: u32) -> Option<u64> {
        let (at, d0) = self.anchor?;
        let (seen, d) = self.seen?;
        // `as` saturates; a display's clock this far off has lost its pace long before.
        let ran = ((d - d0) * f64::from(rate)).round() as i64;
        Some(at.saturating_add_signed(ran.saturating_add(signed_since(clock, seen))))
    }

    /// The engine's sample at the refresh the frame asked for on sample `clock` is shown at,
    /// when the display's clock has said its next refresh and that is still ahead: the refresh
    /// after it, as a frame asked for now is drawn at the next draw (the decoder answers each
    /// ask by the next). Anchored or not: before the anchor the picture is on the engine's
    /// clock there, as the anchor then puts it.
    fn shown_after(&self, clock: u64) -> Option<u64> {
        let (seen, _) = self.seen?;
        (seen > clock).then(|| seen.saturating_add(self.period))
    }
}

/// Samples from `from` to `to`, negative when `to` is before it.
fn signed_since(to: u64, from: u64) -> i64 {
    if to >= from {
        i64::try_from(to - from).unwrap_or(i64::MAX)
    } else {
        i64::try_from(from - to).map_or(i64::MIN, |n| -n)
    }
}

/// The windows and the drawing of one platform.
pub trait Platform {
    /// Whether this build shows video at all.
    fn video(&self) -> bool;
    /// The displays connected now.
    fn displays(&mut self) -> Vec<Display>;
    /// Draws `layers` (bottom first, each placed by its route) and over them `guides` on
    /// `display`, opening or moving its window as needed. An error: the display's routes cannot
    /// be drawn.
    fn present(
        &mut self,
        display: &Display,
        layers: &[Layer],
        guides: &[Guide],
    ) -> Result<Presented, String>;
    /// Takes the window of display `display` down, if it has one.
    fn close(&mut self, display: &str);
    /// How this platform reads a mask image into grey pixels; `None`: masks are not drawn.
    fn mask_decoder(&self) -> Option<crate::mask::Decoder> {
        None
    }
    /// Draws `layers` (bottom first) and over them `guides` on a target of `size` pixels and
    /// reads the colour (RGBA) at each point (fractions of the target, from the top left) back
    /// from the GPU.
    #[cfg(feature = "test-support")]
    fn probe(
        &mut self,
        size: (u32, u32),
        layers: &[Layer],
        guides: &[Guide],
        points: &[[f32; 2]],
    ) -> Result<Vec<[u8; 4]>, String>;
    /// Test support: moves the media clock on (`--media-clock-by-hand`).
    #[cfg(feature = "test-support")]
    fn advance_media_clock(&mut self, _ms: u64) {}
    /// How `display`'s own clock reads now, for pictures on the video clock.
    fn display_clock(&mut self, _display: &str) -> Refresh {
        Refresh::Engine
    }
    /// Pictures on the video clock are paced by `displays` now (none: no picture is), the
    /// fastest first: their clocks keep running, and with `drives` the first's refreshes ask
    /// for the frames (else the timer does); every other display's clock may stop.
    fn pace_by(&mut self, _displays: &[&str], _drives: bool) {}
    /// Test support: every virtual display with a refresh rate refreshes `refreshes` more
    /// times (`--display-clock-by-hand`).
    #[cfg(feature = "test-support")]
    fn advance_display_clock(&mut self, _refreshes: u32) {}
    /// Test support: replaces virtual displays; `false` where the displays are real.
    #[cfg(feature = "test-support")]
    fn set_virtual_displays(&mut self, _displays: Vec<Display>) -> bool {
        false
    }
    /// Starts opening a Video cue's file for `picture` (a video, or a still with `still`), to
    /// be shown from `offset` seconds; the open never blocks the caller: its end is a
    /// [`PictureEvent`]. An error here (nothing was started) fails the picture at once. `guest`:
    /// it is an audition's beside the show's.
    fn open_picture(
        &mut self,
        _picture: u64,
        _file: &str,
        _still: bool,
        _offset: f64,
        _guest: bool,
    ) -> Result<(), String> {
        Err("this computer's openLab has no video output".into())
    }
    /// Opens a Text cue's picture for `picture`: the text drawn into a still of its own. Made
    /// here at once (the text is small); its open is a [`PictureEvent`] like a file's.
    fn open_text(
        &mut self,
        _picture: u64,
        _text: &TextPicture,
        _guest: bool,
    ) -> Result<(), String> {
        Err("this computer's openLab has no video output".into())
    }
    /// Which of the fonts (PostScript names) this machine does not have.
    fn missing_fonts(&mut self, _fonts: &[String]) -> Vec<String> {
        Vec::new()
    }
    /// Lets the picture's file go.
    fn close_picture(&mut self, _picture: u64) {}
    /// What happened to pictures since the last call: opened, opened again after its reader
    /// failed, or failed (could not be opened, decoded or drawn, or took too long) with why.
    fn take_picture_events(&mut self) -> Vec<PictureEvent> {
        Vec::new()
    }
    /// How many bytes of graphics memory this process may use without a loss of speed, as the
    /// system says; `None` if it does not, or if no graphics card draws here.
    fn graphics_memory(&self) -> Option<u64> {
        None
    }
    /// Whether this computer can draw effects and blend modes, once what draws them is built.
    fn draws_effects(&self) -> bool {
        false
    }
    /// Starts building what draws effects and blend modes, and comes back at once: until it is
    /// built, and when it cannot be, every picture is drawn plain. How it went is an
    /// [`EffectsEvent`]; an error here is one too.
    fn build_effects(&mut self) -> Result<(), String> {
        Err("this computer's openLab has no video output".into())
    }
    /// How long the graphics card took for what was drawn since the last call, and since when it
    /// is busy; never waits for it. Nothing where that is not known.
    fn take_card_times(&mut self) -> CardTimes {
        CardTimes::default()
    }
    /// What became of drawing effects and blend modes since the last call.
    fn take_effects_events(&mut self) -> Vec<EffectsEvent> {
        Vec::new()
    }
    /// Whether the engine's clock runs on between its messages (windows on real displays):
    /// offscreen, a picture is drawn exactly at the last clock the engine sent.
    fn live(&self) -> bool {
        false
    }
    /// Draws `layer` (one stage) fitted to the monitor window `key` titled `title`, black bars
    /// where the shapes differ, opening the window as `open` says if it is not open.
    /// Called after every display has been drawn; a monitor never holds the displays up, so
    /// one that cannot take a frame now skips it.
    fn present_monitor(
        &mut self,
        _key: MonitorKey,
        _title: &str,
        _layer: &Layer,
        _open: &MonitorOpen,
    ) -> Result<(), String> {
        Ok(())
    }
    /// Told of all that is about to be drawn, before any of it: what is to be on each display and
    /// in each monitor window, in an order that never changes. Which blend modes there is room
    /// for is worked out from that.
    fn prepare(&mut self, _displays: &[(&Display, &[Layer])], _monitors: &[(MonitorKey, &Layer)]) {}
    /// Brings the monitor window to the front, if it is open.
    fn raise_monitor(&mut self, _key: MonitorKey) {}
    /// Takes the monitor window down, if it is open.
    fn close_monitor(&mut self, _key: MonitorKey) {}
    /// What the operator did to monitor windows since the last call: closed one, pressed its
    /// clone button, or moved, resized or ticked Float (told as the window's layout, and once
    /// for a window as it is first placed).
    fn take_monitor_events(&mut self) -> Vec<MonitorEvent> {
        Vec::new()
    }
    /// The monitor window is drawn above other windows (`true`) or among them.
    fn set_monitor_above(&mut self, _key: MonitorKey, _above: bool) {}
    /// Whether the operator's app is the front application (true where it is not known): a
    /// floating monitor stays above only while it is, so it never covers another application.
    fn operator_front(&self) -> bool {
        true
    }
    /// The usable area of each connected display, in the system's own points, the main one
    /// first; empty where not known.
    fn screen_areas(&self) -> Vec<Frame> {
        Vec::new()
    }
    /// Test support: the window's Float box is ticked or cleared as the operator would.
    #[cfg(feature = "test-support")]
    fn set_monitor_float(&mut self, _key: MonitorKey, _float: bool) {}
    /// Test support: the window is moved and resized as the operator would.
    #[cfg(feature = "test-support")]
    fn set_monitor_frame(&mut self, _key: MonitorKey, _frame: Frame) {}
    /// The display with the menu bar (the operator's; a laptop's only one), if it is one of
    /// the displays listed.
    fn menu_bar_display(&self) -> Option<String> {
        None
    }
    /// The window on `display` (none: on no display) stands back under every app's windows,
    /// over the desktop, from its next present; every other window covers its display.
    fn stand_back(&mut self, _display: Option<&str>) {}
    /// The operator's app, by process id (none known: `None`): a click on a stage brings it
    /// forward with the keys.
    fn set_operator(&mut self, _pid: Option<u32>) {}
    /// A show runs (`on`) or no longer does: while it does the system is asked not to slow this process
    /// down, whatever covers its windows. The error is for the log: nothing stops for it.
    fn set_show_on(&mut self, _on: bool) -> Result<(), String> {
        Ok(())
    }
    /// Called from every poll: the stage host never keeps the keys. If something made it the
    /// active app (a click on a stage, the system at its start), the operator's app gets them back.
    fn keep_keys_with_operator(&mut self) {}
}

/// Most windows one stage's monitor has (the clone button stops there).
pub const MAX_MONITOR_WINDOWS: usize = 8;

/// A side of a window frame as a point count.
fn layout_side(side: u32) -> i32 {
    i32::try_from(side).unwrap_or(i32::MAX)
}

/// A monitor window: its stage and its number among that stage's windows (never reused while
/// the stage's monitor is up).
pub type MonitorKey = (StageId, u32);

/// How a monitor window opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorOpen {
    pub float: bool,
    /// Drawn above other windows now.
    pub above: bool,
    /// Where; `None`: the stage's shape, cascaded from the centre of the main screen.
    pub frame: Option<Frame>,
}

/// What the operator did to a monitor window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MonitorEvent {
    /// Closed it.
    Closed(MonitorKey),
    /// Pressed its clone button.
    Clone(MonitorKey),
    /// It is now like this (a move, a resize, Float ticked, or its first placing).
    Layout(MonitorKey, MonitorLayout),
}

/// How long the stage host may hear nothing at all from the engine (it pings every second while
/// its control thread runs, and sends the clock while pictures play) before the window on the
/// display with the menu bar stands back under the app's windows: four missed pings, so one
/// late or slow tick never does, and the operator of a hung engine sees the app again within
/// about five seconds.
pub const ENGINE_SILENCE: std::time::Duration = std::time::Duration::from_secs(4);
/// How long a display may give no drawable, frame after frame, before its stages fail: three of
/// macOS's one-second drawable timeouts, past a burst of GPU load, while a frozen picture on the
/// audience's display is still told to the engine and the operator within seconds.
pub const SKIP_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);
/// How often auditions are asked to end, one ask for each of their steps, before the show loses
/// effects though they are still there; once is enough where a display shows nothing new.
const MOST_ASKS: u32 = 3;
/// How often monitor windows are drawn while auditions in them give way to the show.
const SLOW_MONITORS: std::time::Duration = std::time::Duration::from_millis(100);
/// How long after its stages failed for lack of drawables a display is tried again (and again
/// after each try that finds none): a try with no drawable can hold the stage host up to
/// macOS's one-second drawable timeout, stalling every other display, so it is not made every
/// frame; every 3 s holds the others at most a second in four while the display is dead, and
/// brings a keep-black stage back within a few seconds of drawables returning with nothing
/// else to draw it.
pub const SKIP_RETRY: std::time::Duration = std::time::Duration::from_secs(3);

/// One stage's monitor as the engine asked for it: its windows (one, and a clone for each press
/// of a clone button).
#[derive(Debug)]
struct Monitor {
    title: String,
    /// The operator closed every window: it stays closed until the engine raises it again or
    /// drops it.
    closed: bool,
    /// Where a window opens (what the engine had of this machine when the monitor was asked for).
    layout: Option<MonitorLayout>,
    windows: Vec<MonitorWindow>,
    /// The number the next window gets.
    next: u32,
    report: Report,
}

/// One window of a stage's monitor.
#[derive(Clone, Copy, Debug)]
struct MonitorWindow {
    id: u32,
    float: bool,
    frame: Option<Frame>,
    /// Drawn above other windows now: Float on and the operator's app in front.
    above: bool,
}

/// How far past the last clock message the stage host moves the clock on by itself. The
/// engine tells the clock at most every 10 ms and only as its device's blocks pass (about
/// every 11 to 21 ms at 512 to 1024 frames), so this covers a block and a late wake.
const CLOCK_HOLD: std::time::Duration = std::time::Duration::from_millis(30);

/// What became of a picture's file on the platform.
#[derive(Clone, Debug, PartialEq)]
pub enum PictureEvent {
    /// Open, and for a movie which file it is.
    Opened(u64, Option<FileId>),
    /// Its movie's reader failed and the movie was opened again, and why: it plays on.
    Reopened(u64, String),
    Failed(u64, String),
}

/// Whether effects and blend modes can be drawn (or why not): of every picture (`None`), or of
/// one.
pub type EffectsEvent = (Option<u64>, Result<(), String>);

/// The engine's sample clock as last told.
#[derive(Clone, Copy, Debug)]
struct Clock {
    sample: u64,
    rate: u32,
    told: Instant,
    /// Where it had run on to when told (live only): it never goes back behind it.
    floor: u64,
}

/// What the host loop does after a message.
#[derive(Debug, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Quit,
    /// Test support: stop answering, as a hung stage host would.
    #[cfg(feature = "test-support")]
    Hang,
}

pub struct Host<P: Platform> {
    platform: P,
    stages: Vec<StageOutput>,
    routes: Vec<RouteOutput>,
    displays: Vec<Display>,
    states: HashMap<RouteId, RouteState>,
    pictures: HashMap<StageId, Picture>,
    /// Video cues' pictures, by the engine's id.
    pics: BTreeMap<u64, Pic>,
    clock: Option<Clock>,
    /// Displays with a window up.
    presented: BTreeSet<String>,
    /// Displays whose last frame was skipped, with when the stretch of skips began (warned once
    /// for the stretch).
    skipping: BTreeMap<String, Instant>,
    /// Displays whose stages failed for lack of drawables ([`SKIP_LIMIT`]), with when they were
    /// last tried: not presented again until [`SKIP_RETRY`] after that, when the next poll tries
    /// once (a display change tries at once).
    starved: BTreeMap<String, Instant>,
    /// When the engine last sent anything.
    heard: Instant,
    /// The engine has been silent past `silence_limit`: the window on the display with the menu
    /// bar stands back, so a hung engine never locks the operator out of their own display.
    silent: bool,
    /// The app asked the window on the display with the menu bar to stand back (a question of
    /// its own is up).
    stand_back: bool,
    silence_limit: std::time::Duration,
    /// An app is connected to the engine (`ToStage::App`; until the engine says otherwise, one
    /// is taken to be). While none is, every output window is down: no stage outlives the app.
    app_connected: bool,
    /// A failed picture was dropped since the stages were last drawn: the next poll draws them
    /// again, so its last frame never stays in a window.
    redraw_due: bool,
    /// Picture lines are being read in a burst (`step`): each marks the stages to draw, drawn
    /// once at its end, so one GO's pictures land on one frame.
    deferring: bool,
    /// Monitor windows the engine asked for, by stage.
    monitors: BTreeMap<StageId, Monitor>,
    /// The host's own clock, for holding back monitor reports and for `load`: when it was made.
    epoch: Instant,
    /// Test support: whether the operator's app is in front, in place of the platform's word.
    #[cfg(feature = "test-support")]
    front: Option<bool>,
    /// Stage masks, read on a thread of their own.
    masks: crate::mask::Masks,
    /// Each warped region's triangles, by stage and region index, from the last `stages`.
    meshes: HashMap<(StageId, usize), Arc<[WarpVertex]>>,
    /// What draws effects is to be built from the next poll: once `hello` has gone out, which
    /// said so. Never built without being said: a graphics driver that crashes building it would
    /// then stop every stage host the engine starts, which leaves effects out only after a crash
    /// of one that said so.
    build_due: bool,
    /// Since when it is being built.
    building: Option<Instant>,
    /// What was last told of them for every picture.
    effects_told: Option<EffectsState>,
    /// How busy the graphics card is.
    load: Load,
    /// Auditions are drawn by another stage host on the same card ([`ToStage::Auditions`]).
    beside: bool,
    /// How often the auditions drawn now, here or there, were asked to end ([`FromStage::Crowded`]);
    /// none: they were asked nothing.
    asked: Option<u32>,
    /// An audition began since a frame was last drawn.
    guest_began: bool,
    /// Monitor windows are drawn every [`SLOW_MONITORS`] alone.
    slow_monitors: bool,
    /// When they last were.
    monitors_drawn: Option<Instant>,
}

impl<P: Platform> Host<P> {
    pub fn new(platform: P) -> Self {
        let platform_decoder = platform.mask_decoder();
        Self {
            platform,
            stages: Vec::new(),
            routes: Vec::new(),
            displays: Vec::new(),
            states: HashMap::new(),
            pictures: HashMap::new(),
            pics: BTreeMap::new(),
            clock: None,
            presented: BTreeSet::new(),
            skipping: BTreeMap::new(),
            starved: BTreeMap::new(),
            heard: Instant::now(),
            silent: false,
            stand_back: false,
            silence_limit: ENGINE_SILENCE,
            app_connected: true,
            redraw_due: false,
            deferring: false,
            masks: crate::mask::Masks::new(platform_decoder),
            monitors: BTreeMap::new(),
            epoch: Instant::now(),
            #[cfg(feature = "test-support")]
            front: None,
            meshes: HashMap::new(),
            build_due: false,
            building: None,
            effects_told: None,
            load: Load::default(),
            beside: false,
            asked: None,
            guest_began: false,
            slow_monitors: false,
            monitors_drawn: None,
        }
    }

    /// The engine's sample now, and its rate: the last clock told, moved on by this process's
    /// own clock since when the platform is live, by at most `CLOCK_HOLD`. The engine tells the
    /// clock at least every 10 ms while a picture is up; when it stops (no output device
    /// running, so the show's clock stands still, or a stalled engine) the picture stops with
    /// it instead of playing on and jumping back when the clock moves again.
    fn now(&self) -> (u64, u32) {
        self.now_after(self.clock.map(|c| c.told.elapsed()))
    }

    /// [`Self::now`] when `since` has passed since the last clock message.
    fn now_after(&self, since: Option<std::time::Duration>) -> (u64, u32) {
        match self.clock {
            None => (0, 1),
            Some(c) if self.platform.live() => {
                let since = since.unwrap_or_default().min(CLOCK_HOLD);
                let ran = since.as_secs_f64() * f64::from(c.rate);
                (c.sample.saturating_add(ran as u64).max(c.floor), c.rate)
            }
            Some(c) => (c.sample, c.rate),
        }
    }

    /// Whether any picture is up or due: the windows are drawn again as the clock moves.
    pub fn playing(&self) -> bool {
        !self.pics.is_empty()
    }

    /// Draws again (the clock moved) and drops pictures whose fade is over; reports any that
    /// failed.
    pub fn redraw(&mut self, out: &mut Vec<FromStage>) {
        if self.pics.is_empty() && !self.redraw_due {
            return;
        }
        self.apply(out);
    }

    fn picture_message(&mut self, message: ToStage, out: &mut Vec<FromStage>) {
        let (sample, rate) = self.now();
        match message {
            ToStage::Clock { sample, rate } => {
                // The clock told again (before each play the engine sends it, several in one
                // of its blocks alike): it runs on from when it was first told, never back, so
                // a picture already drawn from a later sample is not hidden again.
                if self
                    .clock
                    .is_some_and(|c| c.sample == sample && c.rate == rate)
                {
                    return;
                }
                // Run on past the clock now told (the engine held its clock while its device's
                // latency rose): it holds there until the clock catches up rather than step back
                // and hide a picture already drawn. A step back further than it can run on is
                // the clock really going back, and is followed.
                let ran = self.now().0;
                let hold = (CLOCK_HOLD.as_secs_f64() * f64::from(rate)) as u64;
                let floor = match self.clock {
                    Some(c) if self.platform.live() && c.rate == rate => ran,
                    _ => 0,
                };
                let floor = if floor > sample.saturating_add(hold) {
                    0
                } else {
                    floor
                };
                // Drawn by the platform's own frame loop (or a probe), not on every clock.
                self.clock = Some(Clock {
                    sample,
                    rate,
                    told: Instant::now(),
                    floor,
                });
                return;
            }
            ToStage::Load {
                picture,
                stage,
                file,
                still,
                offset,
                geometry,
                text,
                look,
                guest,
                shed,
            } => {
                self.drop_picture(picture);
                if !self.stages.iter().any(|s| s.id == stage) {
                    out.push(FromStage::PictureFailed {
                        picture,
                        reason: "its stage is not there".into(),
                    });
                } else if self.pics.len() >= MAX_PICTURES + GUEST_PICTURES {
                    out.push(FromStage::PictureFailed {
                        picture,
                        reason: "too many pictures at once".into(),
                    });
                } else {
                    let opened = match &text {
                        Some(text) => self.platform.open_text(picture, text, guest),
                        None => (self.platform).open_picture(picture, &file, still, offset, guest),
                    };
                    match opened {
                        Ok(()) => {
                            let chain = Chain::from(&look);
                            self.pics.insert(
                                picture,
                                Pic {
                                    stage,
                                    run: Run::Held { offset },
                                    before: None,
                                    since: None,
                                    stop: None,
                                    hush: None,
                                    order: (u64::MAX, 0),
                                    geometry,
                                    chain,
                                    look,
                                    guest,
                                    shed: if shed {
                                        Shed::first(&chain)
                                    } else {
                                        Shed::Nothing
                                    },
                                    told_shed: shed,
                                    told_unbuilt: false,
                                    fades: PictureFades::NONE,
                                    ramps: BTreeMap::new(),
                                    effect_ramps: BTreeMap::new(),
                                    crosses: Vec::new(),
                                    pace: None,
                                },
                            );
                        }
                        Err(reason) => out.push(FromStage::PictureFailed {
                            picture,
                            reason: short(reason),
                        }),
                    }
                }
            }
            ToStage::Play {
                picture,
                at,
                place,
                offset,
                action,
                plan,
                into,
                fades,
                paced,
                glide,
            } => {
                if let Some(p) = self.pics.get_mut(&picture) {
                    p.pace = paced.then(|| repace(p.pace.take(), at));
                    let run = Run::Playing {
                        at,
                        offset,
                        action,
                        plan,
                        into,
                        warp: glide.map(|g| Arc::new(g.warp())),
                    };
                    let was = std::mem::replace(&mut p.run, run);
                    p.before = p.since.is_some().then_some(was);
                    // Taken at once: a play dated ahead (a devamp's continuation) changes the
                    // fades only where the run before it ends anyway.
                    p.fades = fades;
                    self.guest_began |= p.guest && p.since.is_none();
                    p.since.get_or_insert(at);
                    p.order = place;
                }
            }
            ToStage::Pause {
                picture,
                at,
                offset,
                action,
            } => {
                if let Some(p) = self.pics.get_mut(&picture) {
                    // The pass it pauses in, so its decoder holds the frame shown rather than
                    // reading again as at a loop's seam.
                    let own = (p.pace.as_ref())
                        .and_then(|c| c.own(at, rate))
                        .unwrap_or(at);
                    let pass = Pic::place(&p.run, own, rate).pass;
                    p.pace = None;
                    let paused = Run::Paused {
                        at,
                        offset,
                        action,
                        pass,
                    };
                    p.before = Some(std::mem::replace(&mut p.run, paused));
                }
            }
            ToStage::Stop {
                picture,
                at,
                fade,
                cut,
            } => {
                let end = at.saturating_add(fade).min(cut.unwrap_or(u64::MAX));
                let gone = match self.pics.get_mut(&picture) {
                    // Never shown, or a stop that ends by now: gone now.
                    Some(p) if p.since.is_none() || end <= sample => true,
                    Some(p) => {
                        p.stop = Some((at, fade, end));
                        false
                    }
                    None => false,
                };
                if gone {
                    self.drop_picture(picture);
                }
            }
            ToStage::Hush { picture, at, fade } => {
                if let Some(p) = self.pics.get_mut(&picture) {
                    let end = at.saturating_add(fade);
                    match &mut p.hush {
                        // It fades as it did, and is brought to its end sooner.
                        Some((_, _, sooner)) => *sooner = end.min(*sooner),
                        hush => *hush = Some((at, fade, end)),
                    }
                }
            }
            ToStage::Unload { picture } => self.drop_picture(picture),
            ToStage::ShedEffects { picture } => match self.pics.get_mut(&picture) {
                Some(p) => {
                    p.shed = p.shed.max(Shed::Areas);
                    p.told_shed = true;
                }
                None => return,
            },
            // Drawn so from the next frame; its run (and the decoder) are untouched.
            ToStage::Geometry {
                picture,
                geometry,
                look,
            } => match self.pics.get_mut(&picture) {
                Some(p) => {
                    p.geometry = geometry;
                    p.set_look(look);
                }
                None => return,
            },
            ToStage::Ramp {
                picture,
                param,
                ramp,
            } => match self.pics.get_mut(&picture) {
                Some(p) => p.ramp(param, ramp, sample),
                None => return,
            },
            ToStage::EffectRamp {
                picture,
                effect,
                kind,
                param,
                ramp,
            } => match self.pics.get_mut(&picture) {
                Some(p) => p.effect_ramp((effect, kind, &param), ramp, sample),
                None => return,
            },
            ToStage::Cross {
                picture,
                at,
                rise,
                fall,
            } => match self.pics.get_mut(&picture) {
                Some(p) => take_ramp(&mut p.crosses, Cross { at, rise, fall }, sample),
                None => return,
            },
            _ => return,
        }
        if self.deferring {
            self.redraw_due = true;
        } else {
            self.apply(out);
        }
    }

    /// Reports the pictures the platform opened, or could not open, decode or draw, since it
    /// was last asked, and drops the failed ones.
    fn report_failures(&mut self, out: &mut Vec<FromStage>) {
        for event in self.platform.take_picture_events() {
            match event {
                PictureEvent::Opened(picture, file) if self.pics.contains_key(&picture) => {
                    out.push(FromStage::PictureOpened { picture, file });
                }
                PictureEvent::Opened(..) => {}
                // One line in the show log; the cue is not told, as it plays on.
                PictureEvent::Reopened(_, why) => out.push(FromStage::Log {
                    level: LinkLevel::Warn,
                    message: short(why),
                }),
                PictureEvent::Failed(picture, reason) => {
                    self.redraw_due |= self.pics.contains_key(&picture);
                    self.drop_picture(picture);
                    out.push(FromStage::PictureFailed {
                        picture,
                        reason: short(reason),
                    });
                }
            }
        }
    }

    /// Between messages: reports what became of pictures' files (an open that ended, a decode
    /// that failed or fell behind) and the monitor windows the operator closed.
    /// Returns whether it drew.
    pub fn poll(&mut self, out: &mut Vec<FromStage>) -> bool {
        let now = Instant::now();
        self.platform.keep_keys_with_operator();
        self.check_silence(now, out);
        self.report_failures(out);
        self.take_effects(now, out);
        self.take_masks(out);
        // A picture that failed leaves its display now, whether or not others still play:
        // nothing else would draw a stage left with none. A display starved of drawables is
        // tried again when due, likewise.
        let retry =
            (self.starved.values()).any(|&t| now.saturating_duration_since(t) >= SKIP_RETRY);
        let draw = self.redraw_due || retry;
        if draw {
            self.apply(out);
        }
        for event in self.platform.take_monitor_events() {
            self.monitor_event(event, out);
        }
        self.monitor_levels();
        self.report_monitors(false, out);
        draw
    }

    /// Starts building what draws effects if that is due, and tells the engine what became of
    /// them. Once built, the stages are drawn again: a still standing there gets its effects.
    /// One that takes very long (a graphics driver that does not come back) is told of each
    /// picture it keeps plain, once: nothing else would say why.
    fn take_effects(&mut self, now: Instant, out: &mut Vec<FromStage>) {
        let mut events = Vec::new();
        if std::mem::take(&mut self.build_due) {
            self.building = Some(now);
            if let Err(why) = self.platform.build_effects() {
                events.push((None, Err(why)));
            }
        }
        events.extend(self.platform.take_effects_events());
        if events.iter().any(|(picture, _)| picture.is_none()) {
            self.building = None;
        }
        if (self.building).is_some_and(|t| now.saturating_duration_since(t) >= BUILD_LATE) {
            for (id, p) in &mut self.pics {
                if p.since.is_some()
                    && p.look.is_seen()
                    && !std::mem::replace(&mut p.told_unbuilt, true)
                {
                    let why = "what draws them is still being built";
                    events.push((Some(*id), Err(why.to_owned())));
                }
            }
        }
        for (picture, became) in events {
            let (state, reason) = match became {
                Ok(()) => (EffectsState::Drawn, None),
                Err(why) => (EffectsState::Unavailable, Some(short(why))),
            };
            match picture {
                Some(id) if !self.pics.contains_key(&id) => continue,
                Some(_) => {}
                None => {
                    self.redraw_due = true;
                    // Built again for a graphics card in another's place: nothing new.
                    if self.effects_told.replace(state) == Some(state) {
                        continue;
                    }
                }
            }
            out.push(FromStage::EffectsStatus {
                picture,
                state,
                reason,
            });
        }
    }

    /// Takes the mask thread's reads: a changed mask draws its stage again, and each change of
    /// a mask's state is told to the engine.
    fn take_masks(&mut self, out: &mut Vec<FromStage>) {
        let mut told = Vec::new();
        if self.masks.take(&mut told) {
            self.redraw_due = true;
        }
        for (stage, problem) in told {
            out.push(FromStage::MaskStatus {
                stage,
                missing: problem.as_ref().is_some_and(|p| p.missing),
                problem: problem.map(|p| short(p.why)),
            });
        }
    }

    /// Draws what lines read in a burst changed (`step`), once.
    pub fn draw_due(&mut self, out: &mut Vec<FromStage>) {
        if self.redraw_due {
            self.apply(out);
        }
    }

    /// Test support: every window of the stage's monitor is gone at once: the engine is told,
    /// and it stays closed until the engine raises it again.
    #[cfg(feature = "test-support")]
    fn monitor_closed(&mut self, stage: StageId, out: &mut Vec<FromStage>) {
        let Some(m) = self.monitors.get_mut(&stage) else {
            return;
        };
        if m.closed {
            return;
        }
        for w in std::mem::take(&mut m.windows) {
            self.platform.close_monitor((stage, w.id));
        }
        m.closed = true;
        self.report_monitors(true, out);
        out.push(FromStage::MonitorClosed { stage });
    }

    /// One window of a monitor is gone; the monitor is closed with the last.
    fn close_window(&mut self, key: MonitorKey, out: &mut Vec<FromStage>) {
        let Some(m) = self.monitors.get_mut(&key.0) else {
            return;
        };
        let Some(at) = m.windows.iter().position(|w| w.id == key.1) else {
            return;
        };
        m.windows.remove(at);
        self.platform.close_monitor(key);
        if m.windows.is_empty() {
            m.closed = true;
            self.report_monitors(true, out);
            out.push(FromStage::MonitorClosed { stage: key.0 });
        }
    }

    /// What the operator did to a monitor window.
    fn monitor_event(&mut self, event: MonitorEvent, out: &mut Vec<FromStage>) {
        match event {
            MonitorEvent::Closed(key) => self.close_window(key, out),
            MonitorEvent::Clone(key) => self.clone_window(key),
            MonitorEvent::Layout(key, layout) => {
                let Some(m) = self.monitors.get_mut(&key.0) else {
                    return;
                };
                let Some(w) = m.windows.iter_mut().find(|w| w.id == key.1) else {
                    return;
                };
                w.float = layout.float;
                w.frame = Some([
                    layout.x,
                    layout.y,
                    layout_side(layout.width),
                    layout_side(layout.height),
                ]);
                m.report.seen(layout);
            }
        }
    }

    /// Another window of the monitor, copying `key`'s: its Float and size, a step down and to the
    /// right of it (kept on a screen), drawn the same stage.
    fn clone_window(&mut self, key: MonitorKey) {
        let screens = self.platform.screen_areas();
        let Some(m) = self.monitors.get_mut(&key.0).filter(|m| !m.closed) else {
            return;
        };
        let Some((from, source)) = m
            .windows
            .iter()
            .enumerate()
            .find(|(_, w)| w.id == key.1)
            .map(|(i, w)| (i, *w))
        else {
            return;
        };
        if m.windows.len() >= MAX_MONITOR_WINDOWS {
            return;
        }
        let frame = source.frame.map(|[x, y, w, h]| {
            fit_frame(
                [
                    x.saturating_add(CLONE_STEP),
                    y.saturating_sub(CLONE_STEP),
                    w,
                    h,
                ],
                &screens,
            )
        });
        let id = m.next;
        m.next = m.next.wrapping_add(1);
        m.windows.insert(
            from + 1,
            MonitorWindow {
                id,
                float: source.float,
                frame,
                above: source.above,
            },
        );
        self.redraw_due = true;
    }

    /// Whether the operator's app is the front application.
    fn operator_front(&self) -> bool {
        #[cfg(feature = "test-support")]
        if let Some(front) = self.front {
            return front;
        }
        self.platform.operator_front()
    }

    /// A floating window is above other windows only while the operator's app is the front
    /// application, so it never covers another application's windows.
    fn monitor_levels(&mut self) {
        let front = self.operator_front();
        for (stage, m) in &mut self.monitors {
            for w in &mut m.windows {
                let above = w.float && front;
                if w.above != above {
                    w.above = above;
                    self.platform.set_monitor_above((*stage, w.id), above);
                }
            }
        }
    }

    /// Tells the engine of a monitor window moved, resized or floated, a stage at a time.
    fn report_monitors(&mut self, force: bool, out: &mut Vec<FromStage>) {
        let now = u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX);
        for (stage, m) in &mut self.monitors {
            if let Some(layout) = m.report.due(now, force) {
                out.push(FromStage::MonitorLayout {
                    stage: *stage,
                    layout,
                });
            }
        }
    }

    /// Follows a new stage set's monitors: one no longer asked for goes, a new one opens at the
    /// layout the engine remembers (kept on a connected screen), a title follows its stage's
    /// name. One the operator closed stays closed, and windows already open stay where they are.
    fn follow_monitors(&mut self, stages: &[StageOutput]) {
        let wanted: BTreeMap<StageId, &StageOutput> = stages
            .iter()
            .filter(|s| s.monitor.is_some())
            .map(|s| (s.id, s))
            .collect();
        let gone: Vec<StageId> = self
            .monitors
            .keys()
            .filter(|id| !wanted.contains_key(id))
            .copied()
            .collect();
        for stage in gone {
            if let Some(m) = self.monitors.remove(&stage) {
                for w in m.windows {
                    self.platform.close_monitor((stage, w.id));
                }
            }
        }
        let screens = self.platform.screen_areas();
        let front = self.operator_front();
        for (stage, output) in wanted {
            let layout = output.monitor_layout;
            let m = self.monitors.entry(stage).or_insert_with(|| {
                let float = layout.is_some_and(|l| l.float);
                Monitor {
                    title: String::new(),
                    closed: false,
                    layout,
                    windows: vec![MonitorWindow {
                        id: 0,
                        float,
                        frame: layout.map(|l| {
                            fit_frame(
                                [l.x, l.y, layout_side(l.width), layout_side(l.height)],
                                &screens,
                            )
                        }),
                        above: float && front,
                    }],
                    next: 1,
                    report: Report::new(layout),
                }
            });
            if let Some(title) = &output.monitor {
                title.clone_into(&mut m.title);
            }
            m.layout = layout;
        }
    }

    /// Test support: the operator does `action` to the monitor's `window`th window.
    #[cfg(feature = "test-support")]
    fn monitor_ui(
        &mut self,
        stage: StageId,
        window: usize,
        action: openlab_core::stage_link::MonitorUi,
        out: &mut Vec<FromStage>,
    ) {
        use openlab_core::stage_link::MonitorUi;
        let Some(w) = self
            .monitors
            .get(&stage)
            .and_then(|m| m.windows.get(window).copied())
        else {
            return;
        };
        let key = (stage, w.id);
        let [x, y, width, height] = w.frame.unwrap_or([0, 0, 640, 360]);
        let layout = |float: bool, [x, y, width, height]: Frame| MonitorLayout {
            float,
            x,
            y,
            width: u32::try_from(width).unwrap_or(1),
            height: u32::try_from(height).unwrap_or(1),
        };
        match action {
            MonitorUi::Clone => {
                self.platform.set_monitor_float(key, w.float);
                self.monitor_event(MonitorEvent::Clone(key), out);
            }
            MonitorUi::Float { on } => {
                self.platform.set_monitor_float(key, on);
                let l = layout(on, [x, y, width, height]);
                self.monitor_event(MonitorEvent::Layout(key, l), out);
            }
            MonitorUi::Frame {
                x,
                y,
                width,
                height,
            } => {
                let frame = [x, y, layout_side(width), layout_side(height)];
                self.platform.set_monitor_frame(key, frame);
                let l = layout(w.float, frame);
                self.monitor_event(MonitorEvent::Layout(key, l), out);
            }
            MonitorUi::Close => self.monitor_event(MonitorEvent::Closed(key), out),
        }
        self.monitor_levels();
        self.redraw_due = true;
    }

    /// One message from [`serve`], or (`None`) a poll between messages, which also draws
    /// playing pictures again as a display's frame loop does: a picture whose stop is over
    /// goes, and a stage left with nothing to show is hidden or kept black.
    pub fn step(&mut self, message: Option<ToStage>, out: &mut Vec<FromStage>) -> Flow {
        match message {
            Some(message) => {
                self.deferring = true;
                let flow = self.handle(message, out);
                self.deferring = false;
                flow
            }
            None => {
                if !self.poll(out) {
                    self.redraw(out);
                }
                Flow::Continue
            }
        }
    }

    /// Paces each playing picture on the video clock by its stage's display at engine sample
    /// `clock`: anchors a run that has reached its play, tells the engine where the display's
    /// clock has taken one once that is [`PACE_STEP`] from where the engine's clock would, and
    /// puts one whose display is gone, or gives no refresh clock, back on the engine's clock
    /// from where it is, saying so (QLab 5 manual p. 211). A stage on no connected display
    /// plays on the engine's clock and says nothing.
    fn pace(&mut self, (clock, rate): (u64, u32), out: &mut Vec<FromStage>) {
        let paced: Vec<u64> = (self.pics.iter())
            .filter(|(_, p)| p.pace.is_some())
            .map(|(id, _)| *id)
            .collect();
        for id in paced {
            let stage = match self.pics.get(&id) {
                Some(p) => p.stage,
                None => continue,
            };
            let had = (self.pics.get(&id))
                .and_then(|p| p.pace.as_ref())
                .and_then(|c| c.display.clone());
            let display = had.clone().or_else(|| self.pacing_display(stage));
            let reading = display.as_deref().map(|d| {
                let connected = self.displays.iter().any(|x| x.id == d);
                (connected, self.platform.display_clock(d))
            });
            let Some(p) = self.pics.get_mut(&id) else {
                continue;
            };
            let Run::Playing { at, into, .. } = p.run else {
                continue;
            };
            let played = at;
            let Some(pace) = p.pace.as_mut() else {
                continue;
            };
            let (d, lead) = match reading {
                // No display yet, or its clock not read yet: on the engine's clock, nothing
                // said.
                None | Some((true, Refresh::Pending)) => {
                    pace.anchor = None;
                    continue;
                }
                Some((true, Refresh::At { time, lead })) => (time, lead),
                Some((true, Refresh::Engine)) => (clock as f64 / f64::from(rate.max(1)), 0.0),
                Some((connected, _)) => {
                    let reason = if connected {
                        "its display gives no refresh clock"
                    } else {
                        "its display is gone"
                    };
                    out.push(p.lose_pace(id, played, (clock, rate), reason));
                    continue;
                }
            };
            let fps = (display.as_deref())
                .and_then(|d| self.displays.iter().find(|x| x.id == d))
                .map_or(0, |d| d.fps);
            pace.period = u64::from(rate) / u64::from(if fps == 0 { 60 } else { fps });
            pace.display = display;
            if clock < at {
                continue;
            }
            let rate_f = f64::from(rate.max(1));
            let fresh = pace.seen.is_some_and(|(_, was)| was != d);
            let dt = pace.seen.map_or(0.0, |(_, was)| (d - was).max(0.0));
            let before = pace.seen;
            if pace.seen.is_none_or(|(_, was)| was != d) {
                // The engine's sample at that refresh: when it is shown, where the platform
                // says how far ahead that is, so not when this draw happened to read it.
                let shown = clock as f64 + lead * rate_f;
                pace.seen = Some((shown.max(0.0) as u64, d));
            }
            let seen = pace.seen.map_or(clock, |(seen, _)| seen);
            // Anchored at the first refresh seen after the play, from the engine's place on the
            // sample of that refresh: one already there when the play began may be a whole
            // refresh old (offscreen, read with no lead), which would put the picture that far
            // behind the engine for the whole run. Until then it is on the engine's clock.
            if pace.anchor.is_none() && fresh {
                let since = (seen as f64 - at as f64) / rate_f;
                pace.anchor = Some((at, d - since));
            }
            let own = pace.own(clock, rate);
            let off = own.map_or(0.0, |own| (own as f64 - clock as f64) / rate_f);
            // A display that stopped refreshing, or whose clock jumped or runs far from the
            // audio clock, no longer paces it: on from the last refresh that was in bounds.
            let span = clock.saturating_sub(at) as f64 / rate_f;
            if off.abs() > PACE_SLACK + PACE_MOST_DRIFT * span {
                pace.seen = before;
                let reason = "its display's clock jumped or ran too far from the audio clock";
                out.push(p.lose_pace(id, played, (clock, rate), reason));
                continue;
            }
            if clock.saturating_sub(seen) as f64 / rate_f > PACE_SLACK {
                let reason = "its display stopped refreshing";
                out.push(p.lose_pace(id, played, (clock, rate), reason));
                continue;
            }
            let Some(own) = own else {
                continue;
            };
            pace.off += (off - pace.off) * (dt / PACE_SMOOTHING).min(1.0);
            if (pace.off - pace.told_off).abs() < PACE_STEP {
                continue;
            }
            pace.told_off = pace.off;
            // Told where its smoothed distance puts it; the display clock that puts it there
            // is kept for the play the engine sends back, so the picture moves on unbroken.
            let told = into + (clock.saturating_sub(at) as f64) / rate_f + pace.off;
            let actual = into + (own as f64 - at as f64) / rate_f;
            let since = signed_since(clock, seen) as f64 / rate_f;
            if pace.told.len() >= MAX_TOLD {
                pace.told.remove(0);
            }
            pace.told.push(Told {
                at: clock,
                display: d - (actual - told) + since,
                off: pace.off,
            });
            if told.is_finite() && told >= 0.0 {
                out.push(FromStage::Paced {
                    picture: id,
                    from: at,
                    at: clock,
                    into: told.min(openlab_core::MAX_TIME),
                });
            }
        }
        self.pace_displays();
    }

    /// Tells the platform which connected displays pace pictures now, the one with the highest
    /// refresh rate first, and whether its refreshes may draw the frames: only when it is at
    /// least as fast as every display a picture is up on (a monitor window may be on any), so
    /// no other picture is drawn at a slower cadence than the timer's. None when no picture is
    /// paced.
    fn pace_displays(&mut self) {
        let mut by: Vec<&Display> = Vec::new();
        for p in self.pics.values() {
            let Some(pace) = &p.pace else { continue };
            let display = pace
                .display
                .clone()
                .or_else(|| self.pacing_display(p.stage));
            let found = display.and_then(|d| self.displays.iter().find(|x| x.id == d));
            if let Some(d) = found
                && !by.iter().any(|b| b.id == d.id)
            {
                by.push(d);
            }
        }
        // Stable: on a tie the first found.
        by.sort_by_key(|d| std::cmp::Reverse(d.fps));
        let fastest_up = self.fastest_display_up();
        let drives = by.first().is_some_and(|d| d.fps >= fastest_up);
        let ids: Vec<&str> = by.iter().map(|d| d.id.as_str()).collect();
        self.platform.pace_by(&ids, drives);
    }

    /// The highest refresh rate of the connected displays a picture is up on: its stage's
    /// regions' displays, or any display while its stage's monitor is open.
    fn fastest_display_up(&self) -> u32 {
        let mut fastest = 0;
        // Up once played (one only loaded is not drawn).
        for p in self.pics.values().filter(|p| p.since.is_some()) {
            let monitored = (self.monitors.get(&p.stage)).is_some_and(|m| !m.closed);
            let on: Vec<&Display> = if monitored {
                self.displays.iter().collect()
            } else {
                self.stage_displays(p.stage).collect()
            };
            fastest = on.iter().map(|d| d.fps).fold(fastest, u32::max);
        }
        fastest
    }

    /// The connected displays `stage`'s regions' routes are shown on, in region order.
    fn stage_displays(&self, stage: StageId) -> impl Iterator<Item = &Display> {
        let regions = (self.stages.iter().find(|s| s.id == stage)).map_or(&[][..], |s| &s.regions);
        regions.iter().filter_map(|r| {
            (self.routes.iter())
                .find(|o| o.id == r.route)
                .and_then(|o| o.display.as_ref())
                .and_then(|d| self.displays.iter().find(|x| &x.id == d))
        })
    }

    /// The display a picture on `stage` is paced by: of the connected displays its regions'
    /// routes are shown on, the one with the highest refresh rate, the first region's on a tie
    /// (QLab 5 manual p. 166).
    fn pacing_display(&self, stage: StageId) -> Option<String> {
        let mut best: Option<&Display> = None;
        for d in self.stage_displays(stage) {
            if best.is_none_or(|b| d.fps > b.fps) {
                best = Some(d);
            }
        }
        best.map(|d| d.id.clone())
    }

    fn drop_picture(&mut self, picture: u64) {
        if self.pics.remove(&picture).is_some() {
            self.platform.close_picture(picture);
        }
    }

    /// The pictures drawn on `stage` at `clock`, bottom first: the lowest layer first, and on
    /// one layer the earliest started first (QLab 5 manual p. 213).
    fn cues_on(&self, stage: StageId, (clock, rate): (u64, u32)) -> Vec<CuePicture> {
        let mut on: Vec<((u16, u64, u64), CuePicture)> = self
            .pics
            .iter()
            .filter(|(_, p)| p.stage == stage)
            .filter_map(|(id, p)| {
                let order = (p.geometry.layer, p.order.0, p.order.1);
                Some((order, p.at(*id, clock, rate)?))
            })
            .collect();
        on.sort_by_key(|(order, _)| *order);
        on.into_iter().map(|(_, c)| c).collect()
    }

    /// Drops the pictures whose fade-out is over at `clock`.
    fn prune(&mut self, (clock, _): (u64, u32)) {
        let done: Vec<u64> = self
            .pics
            .iter()
            .filter(|(_, p)| p.stop.is_some_and(|(_, _, end)| clock >= end))
            .map(|(id, _)| *id)
            .collect();
        for id in done {
            self.drop_picture(id);
        }
    }

    pub fn platform_mut(&mut self) -> &mut P {
        &mut self.platform
    }

    /// Test support: how long the engine may be silent (`--engine-silence-ms`).
    #[cfg(feature = "test-support")]
    pub fn set_engine_silence(&mut self, limit: std::time::Duration) {
        self.silence_limit = limit;
    }

    /// Stands the window on the display with the menu bar back once the engine has said nothing
    /// for `silence_limit` at `now` (a hung engine: its pings stop when its control thread
    /// does). What every display shows is unchanged.
    pub fn check_silence(&mut self, now: Instant, out: &mut Vec<FromStage>) {
        if self.silent || now.saturating_duration_since(self.heard) < self.silence_limit {
            return;
        }
        self.silent = true;
        if let Some(display) = self.platform.menu_bar_display() {
            out.push(FromStage::Log {
                level: LinkLevel::Warn,
                message: format!(
                    "the engine has not answered for {} s: the stage window on the display with the menu bar ({display}) stands back under the app's windows until it does",
                    self.silence_limit.as_secs_f64()
                ),
            });
        }
        self.apply(out);
    }

    /// Handles one message from the engine; the answers go to `out`. The engine is heard: a
    /// window standing back for its silence covers its display again.
    pub fn handle(&mut self, message: ToStage, out: &mut Vec<FromStage>) -> Flow {
        self.heard = Instant::now();
        let back = std::mem::take(&mut self.silent);
        let flow = self.handle_message(message, out);
        if back && flow == Flow::Continue {
            self.apply(out);
        }
        flow
    }

    fn handle_message(&mut self, message: ToStage, out: &mut Vec<FromStage>) -> Flow {
        match message {
            ToStage::Hello { version, effects } => {
                let effects = effects && self.platform.video() && self.platform.draws_effects();
                out.push(FromStage::Hello {
                    version: LINK_VERSION,
                    pid: std::process::id(),
                    video: self.platform.video(),
                    // Without, the engine sends none, and says that they are not drawn.
                    effects,
                    memory: self.platform.graphics_memory(),
                });
                if version != LINK_VERSION {
                    return Flow::Quit;
                }
                // Listed even when empty: the engine places new workspaces' Output 1 when the
                // first list comes, so a machine with no display says so now, not when a
                // projector is first plugged in.
                self.read_displays(true, out);
                self.build_due = effects;
            }
            ToStage::Stages { mut stages, routes } => {
                self.meshes = warp_meshes(&mut stages, out);
                self.pictures
                    .retain(|id, _| stages.iter().any(|s| s.id == *id));
                let gone: Vec<u64> = self
                    .pics
                    .iter()
                    .filter(|(_, p)| !stages.iter().any(|s| s.id == p.stage))
                    .map(|(id, _)| *id)
                    .collect();
                // Its cue cannot be seen any more: it breaks, as a decode failure does.
                for picture in gone {
                    self.drop_picture(picture);
                    out.push(FromStage::PictureFailed {
                        picture,
                        reason: "its stage was removed".into(),
                    });
                }
                self.follow_monitors(&stages);
                self.masks.set(
                    stages
                        .iter()
                        .filter_map(|s| Some((s.id, s.mask.clone()?, (s.width, s.height)))),
                );
                self.stages = stages;
                self.routes = routes;
                // Every route's state is reported after a new set, changed or not, so the
                // engine knows each route it sent has been dealt with.
                self.states.clear();
                self.apply(out);
            }
            ToStage::Ping { seq } => out.push(FromStage::Pong { seq }),
            ToStage::CheckFonts { fonts } => {
                let missing = self.platform.missing_fonts(&fonts);
                out.push(FromStage::Fonts {
                    checked: fonts,
                    missing,
                });
            }
            ToStage::Quit => {
                for display in std::mem::take(&mut self.presented) {
                    self.platform.close(&display);
                }
                for (stage, m) in std::mem::take(&mut self.monitors) {
                    for w in m.windows {
                        self.platform.close_monitor((stage, w.id));
                    }
                }
                return Flow::Quit;
            }
            ToStage::StandBack { on, seq } => {
                if std::mem::replace(&mut self.stand_back, on) != on
                    && let Some(display) = self.platform.menu_bar_display()
                {
                    out.push(FromStage::Log {
                        level: LinkLevel::Info,
                        message: if on {
                            format!(
                                "the stage window on {display} stands back for the app's question"
                            )
                        } else {
                            format!("the stage window on {display} covers its display again")
                        },
                    });
                }
                self.apply(out);
                // Only now: the app holds its own black on that display under the window until
                // this answer, so the black never covers the picture before the window does.
                out.push(FromStage::StoodBack { seq });
            }
            ToStage::App { connected, pid } => {
                self.platform.set_operator(pid);
                if std::mem::replace(&mut self.app_connected, connected) != connected {
                    out.push(FromStage::Log {
                        level: LinkLevel::Info,
                        message: if connected {
                            "the app is back: the stage windows are up again".into()
                        } else {
                            "the app is gone: every stage window is down until it is back".into()
                        },
                    });
                    self.apply(out);
                }
            }
            ToStage::Auditions { beside } => {
                self.guest_began |= beside && !self.beside;
                self.beside = beside;
            }
            ToStage::MonitorRate { slow } => self.slow_monitors = slow,
            ToStage::ShowOn { on } => {
                if let Err(e) = self.platform.set_show_on(on) {
                    out.push(FromStage::Log {
                        level: LinkLevel::Warn,
                        message: format!(
                            "the system may slow the stages down while they are covered: {e}"
                        ),
                    });
                }
            }
            ToStage::RaiseMonitor { stage } => {
                let screens = self.platform.screen_areas();
                let front = self.operator_front();
                if let Some(m) = self.monitors.get_mut(&stage) {
                    // Closed by the operator: a window opens again at the layout the engine
                    // remembers, drawn by the next apply.
                    if m.closed || m.windows.is_empty() {
                        m.closed = false;
                        let float = m.layout.is_some_and(|l| l.float);
                        let id = m.next;
                        m.next = m.next.wrapping_add(1);
                        m.windows = vec![MonitorWindow {
                            id,
                            float,
                            frame: m.layout.map(|l| {
                                fit_frame(
                                    [l.x, l.y, layout_side(l.width), layout_side(l.height)],
                                    &screens,
                                )
                            }),
                            above: float && front,
                        }];
                    }
                    for w in &m.windows {
                        self.platform.raise_monitor((stage, w.id));
                    }
                    self.apply(out);
                }
            }
            #[cfg(feature = "test-support")]
            ToStage::CloseMonitorWindow { stage } => self.monitor_closed(stage, out),
            #[cfg(feature = "test-support")]
            ToStage::OperatorFront { front } => {
                self.front = Some(front);
                self.monitor_levels();
            }
            #[cfg(feature = "test-support")]
            ToStage::MonitorUi {
                stage,
                window,
                action,
            } => self.monitor_ui(stage, window as usize, action, out),
            #[cfg(feature = "test-support")]
            ToStage::ProbeMonitorWindows { stage } => {
                self.monitor_levels();
                out.push(FromStage::MonitorWindows {
                    stage,
                    windows: self.monitors.get(&stage).map_or_else(Vec::new, |m| {
                        m.windows
                            .iter()
                            .map(|w| openlab_core::stage_link::MonitorWindow {
                                float: w.float,
                                above: w.above,
                                frame: w.frame,
                            })
                            .collect()
                    }),
                });
            }
            #[cfg(feature = "test-support")]
            ToStage::ProbeMonitor {
                stage,
                width,
                height,
                points,
            } => {
                self.redraw(out);
                let probed = self.probe_monitor(stage, (width, height), &points, out);
                self.report_failures(out);
                out.push(probed);
            }
            #[cfg(feature = "test-support")]
            ToStage::TestCard { stage, frame } => {
                if self.stages.iter().any(|s| s.id == stage) {
                    self.pictures.insert(stage, Picture::TestCard(frame));
                    self.apply(out);
                }
            }
            #[cfg(feature = "test-support")]
            ToStage::Probe { stage, points } => {
                // As a frame drawn now would: pictures whose stop is over go and the stages'
                // states follow, reported ahead of the answer.
                self.redraw(out);
                let probed = self.probe_stage(stage, &points, out);
                // A picture that failed as the probe drew it is reported first, so the engine
                // has it (and a test that finds nothing on a stage can say why) once it has the
                // probe's answer.
                self.report_failures(out);
                out.push(probed);
            }
            #[cfg(feature = "test-support")]
            ToStage::ProbeDisplay { display, points } => {
                // As a frame drawn now would: pictures whose stop is over go and the stages'
                // states follow, reported ahead of the answer.
                self.redraw(out);
                let probed = self.probe_display(display, &points, out);
                // A picture that failed as the probe drew it is reported first, so the engine
                // has it (and a test that finds nothing on a stage can say why) once it has the
                // probe's answer.
                self.report_failures(out);
                out.push(probed);
            }
            #[cfg(feature = "test-support")]
            ToStage::Hang => return Flow::Hang,
            #[cfg(feature = "test-support")]
            ToStage::AdvanceMediaClock { ms } => {
                self.platform.advance_media_clock(ms);
                self.report_failures(out);
            }
            #[cfg(feature = "test-support")]
            ToStage::AdvanceDisplayClock { refreshes } => {
                self.platform.advance_display_clock(refreshes);
                // Drawn at the new refresh, as a display would: paced pictures say where
                // it took them.
                self.redraw(out);
            }
            #[cfg(feature = "test-support")]
            ToStage::SetDisplays { displays } => {
                if self.platform.set_virtual_displays(displays) {
                    self.displays_changed(out);
                }
            }
            other => self.picture_message(other, out),
        }
        Flow::Continue
    }

    /// Reads the displays again and puts every stage where it now belongs (a display came or
    /// went, or its size changed).
    pub fn displays_changed(&mut self, out: &mut Vec<FromStage>) {
        self.read_displays(false, out);
    }

    /// As [`Host::displays_changed`]; `always` sends the list even when it has not changed.
    fn read_displays(&mut self, always: bool, out: &mut Vec<FromStage>) {
        let mut displays = self.platform.displays();
        displays.truncate(openlab_core::stage_link::MAX_DISPLAYS);
        // The main display is the one with the menu bar, else the first listed.
        let main = self.platform.menu_bar_display();
        let main = main
            .filter(|m| displays.iter().any(|d| &d.id == m))
            .or_else(|| displays.first().map(|d| d.id.clone()));
        for d in &mut displays {
            d.main = main.as_deref() == Some(d.id.as_str());
        }
        // The system's displays changed: one starved of drawables is tried again at once.
        self.starved.clear();
        if always || displays != self.displays {
            self.displays = displays.clone();
            out.push(FromStage::Displays { displays });
        }
        self.apply(out);
    }

    /// `display` could not take this frame. Its window stays up with its last frame and the next
    /// poll draws again (nothing else might: no picture may be playing), warning once per
    /// stretch so a GPU under load does not flood the show log. Past [`SKIP_LIMIT`] of skips
    /// the display counts as failed.
    fn skipped(&mut self, display: &str, out: &mut Vec<FromStage>) -> Result<(), String> {
        let now = Instant::now();
        let began = *self.skipping.entry(display.to_owned()).or_insert_with(|| {
            out.push(FromStage::Log {
                level: LinkLevel::Warn,
                message: short(format!(
                    "display {display} skipped frames: the system gave no picture to draw into"
                )),
            });
            now
        });
        if now.saturating_duration_since(began) >= SKIP_LIMIT {
            self.starved.insert(display.to_owned(), now);
            return Err(starved_reason());
        }
        self.redraw_due = true;
        Ok(())
    }

    /// Leaves effects out, for the rest of their cues' runs, when the graphics card cannot draw
    /// all that is on show (`load`), at `instant`, before the frame at `clock` is drawn. The
    /// engine is told once of each cue. A display that showed nothing new for want of them going
    /// gets its whole [`SKIP_LIMIT`] again: the card has draws under way with them yet.
    ///
    /// While auditions are drawn, here or beside, nothing of the show goes: the engine is told, and
    /// they give way step by step until they are over. Only then is the show's need measured,
    /// afresh.
    fn relieve(&mut self, instant: Instant, clock: (u64, u32), out: &mut Vec<FromStage>) {
        let times = self.platform.take_card_times();
        let frame = |fps: u32| 1.0 / f64::from(if fps == 0 { 60 } else { fps.min(60) });
        let mut on: Vec<Output> = (self.displays.iter())
            .filter(|d| self.presented.contains(&d.id))
            .map(|d| Output {
                key: target_key(&d.id),
                period: frame(d.fps),
                starved: (self.skipping.get(&d.id))
                    .map(|began| instant.saturating_duration_since(*began)),
            })
            .collect();
        // Beside a display a monitor window skips frames by itself, and is none's reason to lose
        // its effects.
        if on.is_empty() {
            let windows = (self.monitors.iter())
                .flat_map(|(stage, m)| m.windows.iter().map(move |w| (*stage, w.id)));
            on.extend(windows.map(|key: MonitorKey| Output {
                key: target_key(key),
                period: if self.slow_monitors {
                    SLOW_MONITORS.as_secs_f64()
                } else {
                    frame(0)
                },
                starved: None,
            }));
        }
        let since = instant.saturating_duration_since(self.epoch);
        self.load.take(since, times, &on);
        let guests =
            self.beside || (self.pics.values()).any(|p| p.guest) && self.shows_guest(clock);
        // One that began goes through every step, whatever was asked of those before it.
        let began = std::mem::take(&mut self.guest_began);
        if (began || !guests) && self.asked.take().is_some() {
            self.load.afresh(since);
            return;
        }
        if guests && self.asked.is_none_or(|n| n < MOST_ASKS) {
            if let Some(crowd) = self.load.crowd() {
                out.push(FromStage::Crowded { crowd });
                self.asked = Some(match crowd {
                    Crowd::Short => 0,
                    Crowd::Long => self.asked.unwrap_or(0) + 1,
                    Crowd::Starved => MOST_ASKS,
                });
                self.load.shed(since);
                // Before, a display that shows nothing new must come to be one that starves.
                if crowd == Crowd::Starved {
                    self.wait_afresh(instant);
                }
            }
            return;
        }
        // Auditions asked to end that are still there: the engine does not answer, or cannot end
        // them. The show waits no longer.
        //
        // What is not built is not drawn, so it costs nothing.
        if self.effects_told != Some(EffectsState::Drawn) {
            return;
        }
        let Some(step) = self.load.step() else {
            return;
        };
        let shed = load::choose(step, &self.shown(clock));
        if shed.is_empty() {
            return;
        }
        for (picture, what) in shed {
            let Some(p) = self.pics.get_mut(&picture) else {
                continue;
            };
            p.shed = what;
            if !std::mem::replace(&mut p.told_shed, true) {
                out.push(FromStage::EffectsStatus {
                    picture: Some(picture),
                    state: EffectsState::Overloaded,
                    reason: None,
                });
            }
        }
        self.load.shed(since);
        self.wait_afresh(instant);
    }

    /// Displays that show nothing new have their whole [`SKIP_LIMIT`] again from `instant`.
    fn wait_afresh(&mut self, instant: Instant) {
        for began in self.skipping.values_mut() {
            *began = instant;
        }
    }

    /// Whether an audition is seen on some output.
    fn shows_guest(&self, clock: (u64, u32)) -> bool {
        self.shown(clock).iter().any(|c| c.guest)
    }

    /// The cues seen on some output, the lowest first: by their stage's place, then by their own
    /// on it.
    fn shown(&self, clock: (u64, u32)) -> Vec<Shown> {
        if !self.app_connected {
            return Vec::new();
        }
        let mut stages: Vec<&StageOutput> = (self.stages.iter())
            .filter(|s| {
                self.stage_displays(s.id).next().is_some()
                    || self.monitors.get(&s.id).is_some_and(|m| !m.closed)
            })
            .collect();
        stages.sort_by_key(|s| s.stack);
        (stages.iter())
            .flat_map(|s| self.cues_on(s.id, clock))
            .filter(|c| f64::from(c.opacity) * c.geometry.opacity > 0.0)
            .map(|c| Shown {
                picture: c.picture,
                guest: c.guest,
                look: c.look,
            })
            .collect()
    }

    /// What every output would show at `now`: each route's state, the layers each display draws
    /// (bottom first: by stage stack, then region order) with the routes drawn there, and each
    /// open monitor's title and layer.
    fn plan(&self, now: (u64, u32)) -> Plan {
        let mut plan = Plan::default();
        // Each route's regions with something to draw, found in one pass over the stages.
        let mut parts: HashMap<RouteId, Vec<StagePart<'_>>> = HashMap::new();
        for stage in &self.stages {
            let on = self.cues_on(stage.id, now);
            let picture = self.picture(stage.id);
            if let Some(m) = self.monitors.get(&stage.id).filter(|m| !m.closed)
                && self.platform.video()
                && self.app_connected
            {
                let layer = layer_of(stage, picture, on.clone(), None, self.masks.get(stage.id));
                for w in &m.windows {
                    let open = MonitorOpen {
                        float: w.float,
                        above: w.above,
                        frame: w.frame,
                    };
                    plan.watched
                        .push(((stage.id, w.id), m.title.clone(), layer.clone(), open));
                }
            }
            // Off, a stage with nothing to show draws nothing: the desktop shows there.
            let idle = is_idle(stage, picture) && on.is_empty();
            for (index, region) in stage.regions.iter().enumerate() {
                // An idle stage draws only the regions showing a grid.
                if idle && region.grid.is_none() {
                    continue;
                }
                parts
                    .entry(region.route)
                    .or_default()
                    .push((index, stage, picture, on.clone()));
            }
        }
        for route in &self.routes {
            let screen = (self.displays.iter())
                .find(|d| Some(&d.id) == route.display.as_ref())
                .map(|d| match route.partial {
                    Some(p) => {
                        let [l, t, r, b] = p.rect(d.width, d.height);
                        let (w, h) = (f64::from(d.width.max(1)), f64::from(d.height.max(1)));
                        (
                            (r - l, b - t),
                            [
                                f64::from(l) / w,
                                f64::from(t) / h,
                                f64::from(r) / w,
                                f64::from(b) / h,
                            ],
                        )
                    }
                    None => ((d.width, d.height), WHOLE_DISPLAY),
                });
            let mut layers: Vec<Drawn> = Vec::new();
            for (index, stage, picture, on) in parts.remove(&route.id).unwrap_or_default() {
                if let Some(region) = stage.regions.get(index) {
                    let mask = self.masks.get(stage.id);
                    let mut layer =
                        layer_of(stage, picture, on, Some((region, route, screen)), mask);
                    layer.warp = self.meshes.get(&(stage.id, index)).cloned();
                    layer.guest = layer.grid.is_none()
                        && is_idle(stage, picture)
                        && layer.cues.iter().all(|c| c.guest);
                    layers.push(((stage.stack, index), route.id, layer));
                }
            }
            let guide = route.guide.as_ref().map(|g| Guide {
                route: route.id,
                name: g.name.clone(),
                colour: g.colour.0,
                place: Placement {
                    region: [0, 0, route.width, route.height],
                    route: (route.width, route.height),
                    rotation: route.rotation,
                    scaling: route.scaling,
                    mirror: route.rear,
                    screen: screen.map(|(size, _)| size),
                    part: screen.map_or(WHOLE_DISPLAY, |(_, part)| part),
                },
            });
            let state = match &route.display {
                _ if !self.platform.video() => RouteState::Failed {
                    reason: "this computer's openLab has no video output".into(),
                },
                None => RouteState::NoDisplay,
                Some(id) if !self.displays.iter().any(|d| &d.id == id) => {
                    RouteState::DisplayMissing {
                        display: id.clone(),
                    }
                }
                Some(_) if layers.is_empty() && guide.is_none() => RouteState::Hidden,
                // No app: nothing is shown, whatever plays (the cues play on unseen).
                Some(_) if !self.app_connected => RouteState::Hidden,
                Some(id) => {
                    // A route showing only its guides still has its display's window up.
                    let guides_only = layers.is_empty();
                    plan.on.entry(id.clone()).or_default().extend(layers);
                    if let Some(guide) = guide {
                        plan.guides.entry(id.clone()).or_default().push(guide);
                    }
                    if guides_only {
                        RouteState::GuidesOnly {
                            display: id.clone(),
                        }
                    } else {
                        RouteState::Shown {
                            display: id.clone(),
                        }
                    }
                }
            };
            plan.states.push((route.id, state));
        }
        for on in plan.on.values_mut() {
            on.sort_by_key(|(order, ..)| *order);
        }
        plan
    }

    /// Shows, hides or redraws each route and reports each state that changed. Every region
    /// shown on one display is drawn in one window, bottom first by its stage's `stack`, then
    /// by region order.
    fn apply(&mut self, out: &mut Vec<FromStage>) {
        self.redraw_due = false;
        let now = self.now();
        self.prune(now);
        self.pace(now, out);
        self.relieve(Instant::now(), now, out);
        let Plan {
            mut states,
            on,
            mut guides,
            watched,
        } = self.plan(now);
        // A question of the app's, or a hung engine: the operator's display's window stands back.
        let back = (self.stand_back || self.silent)
            .then(|| self.platform.menu_bar_display())
            .flatten();
        self.platform.stand_back(back.as_deref());
        // A window closed since starts a new stretch.
        let presented = &self.presented;
        self.skipping.retain(|d, _| presented.contains(d));
        let instant = Instant::now();
        let mut on: BTreeMap<String, (BTreeSet<RouteId>, Vec<Layer>)> = (on.into_iter())
            .map(|(id, drawn)| {
                let routes = drawn.iter().map(|(_, r, _)| *r).collect();
                (id, (routes, drawn.into_iter().map(|(.., l)| l).collect()))
            })
            .collect();
        // In one order, whatever came first: displays by their id, then the monitors.
        let shown: Vec<(&Display, &[Layer])> = (on.iter())
            .filter_map(|(id, (_, layers))| {
                let display = self.displays.iter().find(|d| d.id == *id)?;
                Some((display, layers.as_slice()))
            })
            .collect();
        let mut monitors: Vec<(MonitorKey, &Layer)> =
            watched.iter().map(|(key, _, l, _)| (*key, l)).collect();
        monitors.sort_by_key(|(key, _)| *key);
        self.platform.prepare(&shown, &monitors);
        for display in self.displays.clone() {
            let Some((mut routes, layers)) = on.remove(&display.id) else {
                self.starved.remove(&display.id);
                if self.presented.remove(&display.id) {
                    self.platform.close(&display.id);
                }
                continue;
            };
            let guides = guides.remove(&display.id).unwrap_or_default();
            routes.extend(guides.iter().map(|g| g.route));
            let tried = self.starved.get(&display.id).copied();
            let presented = match tried {
                // Starved of drawables, not due a try: still failed, nothing presented.
                Some(t) if instant.saturating_duration_since(t) < SKIP_RETRY => {
                    Err(starved_reason())
                }
                _ => match self.platform.present(&display, &layers, &guides) {
                    Ok(Presented::Drawn) => {
                        self.skipping.remove(&display.id);
                        self.starved.remove(&display.id);
                        Ok(())
                    }
                    // A try that finds none fails it again at once (already said), until the
                    // next try; the window the try opened closes again.
                    Ok(Presented::Skipped) if tried.is_some() => {
                        self.starved.insert(display.id.clone(), instant);
                        self.platform.close(&display.id);
                        Err(starved_reason())
                    }
                    Ok(Presented::Skipped) => self.skipped(&display.id, out),
                    Err(reason) => {
                        self.starved.remove(&display.id);
                        Err(reason)
                    }
                },
            };
            match presented {
                Ok(()) => {
                    self.presented.insert(display.id.clone());
                }
                Err(reason) => {
                    self.skipping.remove(&display.id);
                    // Only the routes on this display fail.
                    for (id, state) in &mut states {
                        if routes.contains(id) {
                            *state = RouteState::Failed {
                                reason: reason.clone(),
                            };
                        }
                    }
                    if self.presented.remove(&display.id) {
                        self.platform.close(&display.id);
                    }
                }
            }
        }
        // Displays that went away take their windows with them.
        let gone: Vec<String> = self
            .presented
            .iter()
            .filter(|id| !self.displays.iter().any(|d| &&d.id == id))
            .cloned()
            .collect();
        for id in gone {
            self.presented.remove(&id);
            self.platform.close(&id);
        }
        // After every display: a monitor never holds an output up.
        let since = |t: Instant| instant.saturating_duration_since(t);
        let rests = self.slow_monitors
            && (self.monitors_drawn).is_some_and(|drawn| since(drawn) < SLOW_MONITORS);
        // What changed is drawn by the poll that finds them due.
        self.redraw_due |= rests && !watched.is_empty();
        let watched = if rests { Vec::new() } else { watched };
        if !watched.is_empty() {
            self.monitors_drawn = Some(instant);
        }
        for (key, title, layer, open) in watched {
            if let Err(why) = self.platform.present_monitor(key, &title, &layer, &open) {
                out.push(FromStage::Log {
                    level: LinkLevel::Warn,
                    message: short(format!("the monitor of a stage could not be drawn: {why}")),
                });
                self.close_window(key, out);
            }
        }
        self.report_failures(out);
        self.states
            .retain(|id, _| states.iter().any(|(s, _)| s == id));
        for (route, state) in states {
            if self.states.get(&route) != Some(&state) {
                self.states.insert(route, state.clone());
                out.push(FromStage::RouteStatus { route, state });
            }
        }
    }

    fn picture(&self, stage: StageId) -> Picture {
        self.pictures.get(&stage).copied().unwrap_or(Picture::Black)
    }

    /// The probe points with the test card's barcode cells first, and the answer split back.
    #[cfg(feature = "test-support")]
    fn read(
        &mut self,
        size: (u32, u32),
        layers: &[Layer],
        guides: &[Guide],
        points: &[[f32; 2]],
    ) -> Result<Read, String> {
        self.read_in(size, layers, guides, points, [0.0, 0.0, 1.0, 1.0])
    }

    /// [`Self::read`] with the test card's barcode read inside `card` (left, top, right,
    /// bottom: fractions of the target), where a stage fitted to a target of another shape is.
    #[cfg(feature = "test-support")]
    fn read_in(
        &mut self,
        size: (u32, u32),
        layers: &[Layer],
        guides: &[Guide],
        points: &[[f32; 2]],
        [left, top, right, bottom]: [f32; 4],
    ) -> Result<Read, String> {
        let mut all: Vec<[f32; 2]> = crate::card::barcode_points()
            .iter()
            .map(|[x, y]| [left + x * (right - left), top + y * (bottom - top)])
            .collect();
        all.extend_from_slice(points);
        // Drawn again, at the same clock, when the draw failed: a CI virtual machine's
        // paravirtual GPU reported a hang on one probe's command buffer mid-run, the machine's
        // fault and not what the stage shows. Said in the answer's log line.
        let mut redrawn = None;
        let mut tries = 1;
        let colours = loop {
            match self.platform.probe(size, layers, guides, &all) {
                Ok(colours) => break colours,
                Err(why) if tries < PROBE_TRIES => {
                    tries += 1;
                    redrawn.get_or_insert(why);
                }
                Err(why) => return Err(why),
            }
        };
        let (code, asked) = colours.split_at(colours.len().min(crate::card::CELLS));
        Ok(Read {
            frame: crate::card::read_frame(code),
            colours: asked.to_vec(),
            code: code.to_vec(),
            redrawn,
        })
    }

    /// One stage's own picture, at its own size.
    #[cfg(feature = "test-support")]
    fn probe_stage(
        &mut self,
        id: StageId,
        points: &[[f32; 2]],
        out: &mut Vec<FromStage>,
    ) -> FromStage {
        let now = self.now();
        let layer = self.stages.iter().find(|s| s.id == id).map(|s| {
            layer_of(
                s,
                self.picture(id),
                self.cues_on(id, now),
                None,
                self.masks.get(id),
            )
        });
        let cues = (
            layer.as_ref().map_or(0, |l| l.cues.len()),
            self.pics.values().filter(|p| p.stage == id).count(),
        );
        let read = match layer {
            Some(l) => self.read((l.width, l.height), std::slice::from_ref(&l), &[], points),
            None => Err("no such stage".into()),
        };
        let (frame, colours) = probe_answer(read, cues, now, out);
        FromStage::Probed {
            stage: id,
            frame,
            colours,
        }
    }

    /// What the stage's monitor window shows at a content size of `size`: the stage fitted,
    /// black bars elsewhere. No colours when it has no monitor window open.
    #[cfg(feature = "test-support")]
    fn probe_monitor(
        &mut self,
        id: StageId,
        size: (u32, u32),
        points: &[[f32; 2]],
        out: &mut Vec<FromStage>,
    ) -> FromStage {
        let open = self.platform.video() && self.monitors.get(&id).is_some_and(|m| !m.closed);
        let now = self.now();
        let layer = self
            .stages
            .iter()
            .find(|s| s.id == id)
            .filter(|_| open)
            .map(|s| {
                layer_of(
                    s,
                    self.picture(id),
                    self.cues_on(id, now),
                    None,
                    self.masks.get(id),
                )
            });
        let Some(layer) = layer else {
            return FromStage::MonitorProbed {
                stage: id,
                frame: None,
                colours: Vec::new(),
            };
        };
        let cues = (
            layer.cues.len(),
            self.pics.values().filter(|p| p.stage == id).count(),
        );
        let card = layer.place.dest(size).map(|v| v as f32);
        let read = self.read_in(size, std::slice::from_ref(&layer), &[], points, card);
        let (frame, colours) = probe_answer(read, cues, now, out);
        FromStage::MonitorProbed {
            stage: id,
            frame,
            colours,
        }
    }

    /// What display `display` shows: every region shown on it, stacked, at its pixel size.
    #[cfg(feature = "test-support")]
    fn probe_display(
        &mut self,
        display: String,
        points: &[[f32; 2]],
        out: &mut Vec<FromStage>,
    ) -> FromStage {
        let now = self.now();
        let mut plan = self.plan(now);
        let drawn = plan.on.remove(&display).unwrap_or_default();
        // Only what is up there: a failed (or starved) route shows nothing.
        let up = |route: &RouteId| {
            matches!(
                self.states.get(route),
                Some(RouteState::Shown { .. } | RouteState::GuidesOnly { .. })
            )
        };
        let layers: Vec<Layer> = drawn
            .into_iter()
            .filter(|(_, route, _)| up(route))
            .map(|(.., l)| l)
            .collect();
        let guides: Vec<Guide> = (plan.guides.remove(&display).unwrap_or_default())
            .into_iter()
            .filter(|g| up(&g.route))
            .collect();
        let due: usize = layers.iter().map(|l| l.cues.len()).sum();
        let cues = (due, due);
        let size = self
            .displays
            .iter()
            .find(|d| d.id == display)
            .map(|d| (d.width, d.height));
        let read = match size {
            Some(size) => self.read(size, &layers, &guides, points),
            None => Err("no such display".into()),
        };
        let (frame, colours) = probe_answer(read, cues, now, out);
        FromStage::DisplayProbed {
            display,
            frame,
            colours,
        }
    }
}

/// A region of a stage with something to draw: its index, its stage, the stage's picture and
/// its cues' pictures.
type StagePart<'a> = (usize, &'a StageOutput, Picture, Vec<CuePicture>);

/// One layer a display draws: its order (stage stack, region index) and its route.
type Drawn = ((u32, usize), RouteId, Layer);

/// Where a route is shown: the pixel size of its part of the display and the part's place on
/// the display (`Placement::part`).
type Screen = ((u32, u32), [f64; 4]);

/// One region of a stage on its route, on a display of the size given (if known).
type Part<'a> = (
    &'a openlab_core::stage_link::RegionOutput,
    &'a RouteOutput,
    Option<Screen>,
);

/// What every output would show (`Host::plan`).
#[derive(Default)]
struct Plan {
    states: Vec<(RouteId, RouteState)>,
    /// By display: its layers with their order (stage stack, region index), and its routes.
    on: BTreeMap<String, Vec<Drawn>>,
    /// By display: the guides drawn over its layers, in route order.
    guides: BTreeMap<String, Vec<Guide>>,
    /// Each open monitor window with its title, its stage's whole layer and how it opens.
    watched: Vec<(MonitorKey, String, Layer, MonitorOpen)>,
}

/// Test support: what a probe drew: the test card's frame read from its barcode cells, if
/// they make one, the colours at the points asked, and the cells' own colours.
#[cfg(feature = "test-support")]
struct Read {
    frame: Option<u16>,
    colours: Vec<[u8; 4]>,
    code: Vec<[u8; 4]>,
    /// Why an earlier try failed, when the probe had to be drawn again.
    redrawn: Option<String>,
}

/// Test support: how many times a probe is drawn when the draw fails, before the failure is
/// answered.
#[cfg(feature = "test-support")]
const PROBE_TRIES: u32 = 3;

/// Test support: a probe's frame and colours. A probe that could not be drawn, or that read no
/// frame with cue pictures loaded (`loaded`, of which `due` were drawn at the clock), is said
/// in the show log with the barcode cells' colours, so a test that finds nothing on a stage
/// shows why (a GPU failure, no frame decoded at that clock: black cells, or a frame drawn
/// that is not a whole test card: other colours).
#[cfg(feature = "test-support")]
fn probe_answer(
    read: Result<Read, String>,
    (due, loaded): (usize, usize),
    (clock, rate): (u64, u32),
    out: &mut Vec<FromStage>,
) -> (Option<u16>, Vec<[u8; 4]>) {
    if let Ok(Read {
        redrawn: Some(why), ..
    }) = &read
    {
        out.push(FromStage::Log {
            level: LinkLevel::Warn,
            message: short(format!("probe drawn again: {why}")),
        });
    }
    match read {
        Ok(Read {
            frame: None,
            colours,
            code,
            ..
        }) if loaded > 0 => {
            let cells: Vec<String> = code
                .iter()
                .map(|[r, g, b, _]| format!("{r:02x}{g:02x}{b:02x}"))
                .collect();
            out.push(FromStage::Log {
                level: LinkLevel::Info,
                message: short(format!(
                    "probe at sample {clock} ({rate} Hz): {loaded} picture(s) loaded, {due} due, \
                     no frame read; cells {}",
                    cells.join(" ")
                )),
            });
            (None, colours)
        }
        Ok(Read { frame, colours, .. }) => (frame, colours),
        Err(why) => {
            out.push(FromStage::Log {
                level: LinkLevel::Warn,
                message: short(format!("probe not drawn: {why}")),
            });
            (None, Vec::new())
        }
    }
}

/// Whether `stage`, showing `picture` behind its cues, draws nothing but for them.
fn is_idle(stage: &StageOutput, picture: Picture) -> bool {
    !stage.keep_black && picture == Picture::Black
}

/// `stage`'s layer: one of its regions on its route, or (`None`) the whole stage fitted.
fn layer_of(
    stage: &StageOutput,
    picture: Picture,
    cues: Vec<CuePicture>,
    part: Option<Part<'_>>,
    mask: Option<&crate::mask::Mask>,
) -> Layer {
    let place = match part {
        Some((region, route, screen)) => Placement {
            region: [region.x, region.y, region.width, region.height],
            route: (route.width, route.height),
            rotation: route.rotation,
            scaling: route.scaling,
            mirror: route.rear,
            screen: screen.map(|(size, _)| size),
            part: screen.map_or(WHOLE_DISPLAY, |(_, part)| part),
        },
        None => Placement::whole(stage.width, stage.height),
    };
    Layer {
        stage: stage.id,
        width: stage.width,
        height: stage.height,
        picture,
        cues,
        place,
        grid: part.and_then(|(region, ..)| region.grid),
        blend: part.and_then(|(region, ..)| layer_blend(stage, region)),
        mask: mask.cloned(),
        warp: None,
        guest: false,
    }
}

/// `region`'s blend with the other regions of `stage`; `None` when it has none.
fn layer_blend(
    stage: &StageOutput,
    region: &openlab_core::stage_link::RegionOutput,
) -> Option<LayerBlend> {
    if region.blend == [0; 4] {
        return None;
    }
    let own = stage.regions.iter().position(|r| std::ptr::eq(r, region))?;
    let rects = (stage.regions.iter())
        .map(|r| {
            let [l, t] = [f64::from(r.x), f64::from(r.y)];
            BlendRect {
                edges: [l, t, l + f64::from(r.width), t + f64::from(r.height)],
                widths: r.blend.map(f64::from),
                auto: r.blend_auto,
            }
        })
        .collect();
    Some(LayerBlend {
        rects,
        own,
        gamma: f64::from(stage.blend_gamma) / 1000.0,
    })
}

/// The triangles of every warped region of `stages`, by stage and region index. A warp that
/// cannot be drawn (`RegionWarp::warp`) is taken off its region, which is drawn unwarped, with a
/// warning in the show log.
fn warp_meshes(
    stages: &mut [StageOutput],
    out: &mut Vec<FromStage>,
) -> HashMap<(StageId, usize), Arc<[WarpVertex]>> {
    let mut meshes = HashMap::new();
    for stage in stages {
        for (index, region) in stage.regions.iter_mut().enumerate() {
            let Some(link) = &region.warp else { continue };
            match link.warp() {
                Ok(warp) => {
                    let triangles = warp.triangles(link.kind);
                    if !triangles.is_empty() {
                        meshes.insert((stage.id, index), triangles.into());
                    }
                }
                Err(why) => {
                    out.push(FromStage::Log {
                        level: LinkLevel::Warn,
                        message: short(format!(
                            "stage {} region {}: drawn unwarped: {why}",
                            stage.id.0,
                            index + 1
                        )),
                    });
                    region.warp = None;
                }
            }
        }
    }
    meshes
}

/// A reason as the link takes it: one line, at most its text limit.
fn short(reason: String) -> String {
    let one: String = reason
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut cut = one.trim().to_owned();
    while cut.len() > openlab_core::stage_link::MAX_TEXT_BYTES {
        cut.pop();
    }
    if cut.is_empty() {
        "the picture failed".into()
    } else {
        cut
    }
}

/// How often the loop looks at pictures between messages.
pub const POLL_EVERY: std::time::Duration = std::time::Duration::from_millis(16);

/// Why a display's stages failed when it gave no drawable for [`SKIP_LIMIT`].
fn starved_reason() -> String {
    format!(
        "the system gave no picture to draw into for {} s",
        SKIP_LIMIT.as_secs()
    )
}

/// What the reader thread hands the loop: a message, a warning about a line it skipped, or the
/// end of input.
#[expect(
    clippy::large_enum_variant,
    reason = "one a line, moved straight to the loop"
)]
enum Incoming {
    Message(ToStage),
    Skipped(String),
    End,
}

/// Reads lines from `input` on a thread of its own and handles each with `handle` until the
/// input ends, a `quit`, or (test support) a `hang`, writing what it returns to `output`.
/// Between messages (every [`POLL_EVERY`]) `handle` is called with no message, so a picture's open or decode that ends
/// or fails is reported without a message from the engine. A line that is too long or invalid
/// is answered with a `log` warning and skipped. Returns when the engine is gone (end of input
/// or a failed write), so the stage host never outlives its engine; after a `hang` nothing more
/// is answered until then.
pub fn serve(
    input: impl BufRead + Send + 'static,
    output: &mut impl Write,
    mut handle: impl FnMut(Option<ToStage>, &mut Vec<FromStage>) -> Flow,
) -> Flow {
    // Bounded: a loop that falls behind stops the reader, and the engine sees its pipe fill.
    let (tx, rx) = std::sync::mpsc::sync_channel::<Incoming>(1024);
    let reader = std::thread::Builder::new()
        .name("openlab-stage-reader".into())
        .spawn(move || read_into(input, &tx));
    if reader.is_err() {
        return Flow::Quit;
    }
    let mut answers = Vec::new();
    loop {
        let flow = match rx.recv_timeout(POLL_EVERY) {
            Ok(incoming) => burst(incoming, &rx, &mut handle, &mut answers),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Flow::Quit,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => handle(None, &mut answers),
        };
        if write_all(output, &mut answers).is_err() {
            return Flow::Quit;
        }
        match flow {
            Flow::Continue => {}
            Flow::Quit => return flow,
            #[cfg(feature = "test-support")]
            Flow::Hang => {
                while !matches!(rx.recv(), Ok(Incoming::End) | Err(_)) {}
                return flow;
            }
        }
    }
}

/// The most lines one burst handles before it draws.
const MAX_BURST: usize = 256;

/// Handles `first` and the lines already read after it (one GO's plays and stops come
/// together), then draws once (`handle` with no message): a burst is one frame, so pictures
/// started and stopped together change on the same frame, and none is presented between them.
fn burst(
    first: Incoming,
    rx: &std::sync::mpsc::Receiver<Incoming>,
    handle: &mut impl FnMut(Option<ToStage>, &mut Vec<FromStage>) -> Flow,
    answers: &mut Vec<FromStage>,
) -> Flow {
    let mut next = Some(first);
    let mut read = 0;
    while let Some(incoming) = next.take() {
        let flow = match incoming {
            Incoming::Message(message) => handle(Some(message), answers),
            Incoming::Skipped(warning) => {
                answers.push(FromStage::Log {
                    level: LinkLevel::Warn,
                    message: warning,
                });
                Flow::Continue
            }
            Incoming::End => return Flow::Quit,
        };
        if flow != Flow::Continue {
            return flow;
        }
        read += 1;
        if read < MAX_BURST {
            // Disconnected reads as empty: the next wait finds it.
            next = rx.try_recv().ok();
        }
    }
    handle(None, answers)
}

/// The reader thread: each line of `input` as a message, until it ends.
fn read_into(mut input: impl BufRead, tx: &std::sync::mpsc::SyncSender<Incoming>) {
    let mut line = Vec::new();
    loop {
        line.clear();
        let incoming = match read_line(&mut input, &mut line) {
            Ok(Line::End) | Err(_) => {
                let _ = tx.send(Incoming::End);
                return;
            }
            Ok(Line::TooLong(bytes)) => {
                Incoming::Skipped(format!("ignored a line of {bytes} bytes from the engine"))
            }
            Ok(Line::Read) => match decode_to_stage(&line) {
                Ok(message) => Incoming::Message(message),
                Err(e) => Incoming::Skipped(format!("ignored a message from the engine: {e}")),
            },
        };
        if tx.send(incoming).is_err() {
            return;
        }
    }
}

/// Writes and empties `answers`.
pub fn write_all(output: &mut impl Write, answers: &mut Vec<FromStage>) -> std::io::Result<()> {
    for answer in answers.drain(..) {
        if let Ok(text) = encode(&answer) {
            output.write_all(text.as_bytes())?;
        }
    }
    output.flush()
}

/// Also used by the platforms' tests, to drive a host down to their decoders.
#[cfg(test)]
pub(crate) mod tests {
    /// #889: a region's grid is cut to the region, outlines it and draws the stage's centre
    /// lines and a line every 128 pixels from them; a stage over 4096 pixels spaces them wider
    /// so no side takes more than 32; a region the lines miss still has its outline.
    #[test]
    fn a_grid_is_cut_to_its_region_and_keeps_to_a_bounded_number_of_bars() {
        let bars = grid_bars((3840, 1080), [0, 0, 1920, 1080]);
        let inside = bars.iter().all(|b| {
            b.iter()
                .all(|p| (0.0..=1920.0).contains(&p[0]) && (0.0..=1080.0).contains(&p[1]))
        });
        assert!(inside, "{bars:?}");
        let vertical = bars.iter().filter(|b| b[2][1] - b[0][1] == 1080.0).count();
        assert!(vertical >= 15, "{vertical}");
        let huge = grid_bars((16384, 16384), [0, 0, 16384, 16384]);
        assert!(huge.len() <= 4 + 2 * 34, "{}", huge.len());
        let tiny = grid_bars((1920, 1080), [10, 10, 1, 1]);
        assert!(!tiny.is_empty() && tiny.len() <= 6, "{tiny:?}");
        assert!(grid_bars((1920, 1080), [0, 0, 0, 0]).is_empty());
    }

    use super::*;
    use openlab_core::stage_link::MAX_LINE_BYTES;

    /// A platform with displays given by the test and no drawing.
    pub(crate) struct Fake {
        displays: Vec<Display>,
        /// Each display's layers as last presented, bottom first.
        shown: HashMap<String, Vec<StageId>>,
        /// Where each of those layers was placed.
        places: HashMap<String, Vec<Placement>>,
        /// Whether each of those layers was there for auditions alone.
        theirs: HashMap<String, Vec<bool>>,
        /// What it was last told is about to be drawn: displays, then monitors.
        prepared: (Vec<String>, Vec<MonitorKey>),
        /// The auditioned pictures opened.
        guests: Vec<u64>,
        /// How many triangles each of those layers was warped by (0: unwarped).
        warps: HashMap<String, Vec<usize>>,
        /// Each display's guides as last presented.
        guides: HashMap<String, Vec<Guide>>,
        /// Each display's pictures as last presented, over all its layers.
        pictures_drawn: HashMap<String, Vec<u64>>,
        /// The display with the menu bar.
        menu_bar: Option<String>,
        /// The display whose window stands back, as last told.
        stood_back: Option<String>,
        fail: bool,
        /// It can draw no effects.
        no_effects: bool,
        /// Times what draws effects was asked for, and what became of it, not yet taken.
        builds: u32,
        effects: Vec<EffectsEvent>,
        /// So many probes fail to draw (as a GPU fault would) before they draw again.
        fail_probes: u32,
        /// Each frame is skipped (no drawable), the window staying up.
        skip: bool,
        /// What the graphics card did, not yet taken.
        card: CardTimes,
        /// Presents asked for, drawn or not.
        presents: u32,
        /// Windows taken down.
        closes: u32,
        live: bool,
        events: Vec<PictureEvent>,
        /// Each monitor window up: its title and the stage drawn in it last, with its cues.
        monitors: HashMap<StageId, (String, Layer)>,
        /// Monitor windows the operator closed, not yet taken.
        user_closed: Vec<StageId>,
        /// Monitor windows up, by key, as they were opened.
        windows: BTreeMap<MonitorKey, MonitorOpen>,
        /// Whether each monitor window was last told to be above other windows.
        levels: HashMap<MonitorKey, bool>,
        /// The usable area of each screen the platform reports.
        screens: Vec<Frame>,
        /// Whether the operator's app is the front application.
        operator_in_front: bool,
        /// Monitor windows brought to the front.
        raised: Vec<StageId>,
        fail_monitors: bool,
        /// The operator's app as last told.
        operator: Option<u32>,
        /// Polls that asked the platform to keep the keys with the operator's app.
        keeps: u32,
        /// Whether a show runs, as last told, and whether the system refuses what that asks for.
        show_on: bool,
        refuses_show_on: bool,
        /// Each display's clock as the platform reads it ([`Refresh::Engine`] when not set).
        refresh: HashMap<String, Refresh>,
        /// The displays pictures were last said to be paced by, the fastest first, and whether
        /// its refreshes were to draw the frames.
        paced_by: Vec<String>,
        drives: bool,
    }

    impl Platform for Fake {
        fn graphics_memory(&self) -> Option<u64> {
            Some(1 << 30)
        }
        fn draws_effects(&self) -> bool {
            !self.no_effects
        }
        fn build_effects(&mut self) -> Result<(), String> {
            self.builds += 1;
            Ok(())
        }
        fn take_effects_events(&mut self) -> Vec<EffectsEvent> {
            std::mem::take(&mut self.effects)
        }
        fn take_card_times(&mut self) -> CardTimes {
            std::mem::take(&mut self.card)
        }
        fn display_clock(&mut self, display: &str) -> Refresh {
            self.refresh
                .get(display)
                .copied()
                .unwrap_or(Refresh::Engine)
        }
        fn pace_by(&mut self, displays: &[&str], drives: bool) {
            self.paced_by = displays.iter().map(|d| (*d).to_owned()).collect();
            self.drives = drives;
        }
        fn video(&self) -> bool {
            true
        }
        fn displays(&mut self) -> Vec<Display> {
            self.displays.clone()
        }
        fn present(
            &mut self,
            d: &Display,
            layers: &[Layer],
            guides: &[Guide],
        ) -> Result<Presented, String> {
            self.presents += 1;
            if self.fail {
                return Err("no GPU".into());
            }
            if self.skip {
                // The window is up (opened if it was not), its last frame kept.
                self.shown.entry(d.id.clone()).or_default();
                return Ok(Presented::Skipped);
            }
            self.shown
                .insert(d.id.clone(), layers.iter().map(|l| l.stage).collect());
            self.places
                .insert(d.id.clone(), layers.iter().map(|l| l.place).collect());
            (self.theirs).insert(d.id.clone(), layers.iter().map(|l| l.guest).collect());
            let warps = layers
                .iter()
                .map(|l| l.warp.as_ref().map_or(0, |w| w.len()));
            self.warps.insert(d.id.clone(), warps.collect());
            self.guides.insert(d.id.clone(), guides.to_vec());
            let pictures = layers.iter().flat_map(|l| l.cues.iter().map(|c| c.picture));
            self.pictures_drawn.insert(d.id.clone(), pictures.collect());
            Ok(Presented::Drawn)
        }
        fn close(&mut self, display: &str) {
            self.closes += 1;
            self.shown.remove(display);
            self.guides.remove(display);
            self.pictures_drawn.remove(display);
        }
        #[cfg(feature = "test-support")]
        fn probe(
            &mut self,
            _: (u32, u32),
            _: &[Layer],
            _: &[Guide],
            p: &[[f32; 2]],
        ) -> Result<Vec<[u8; 4]>, String> {
            if self.fail {
                return Err("no GPU".into());
            }
            if self.fail_probes > 0 {
                self.fail_probes -= 1;
                return Err("the GPU failed the probe".into());
            }
            Ok(vec![[0, 0, 0, 255]; p.len()])
        }
        fn live(&self) -> bool {
            self.live
        }
        fn prepare(
            &mut self,
            displays: &[(&Display, &[Layer])],
            monitors: &[(MonitorKey, &Layer)],
        ) {
            self.prepared = (
                displays.iter().map(|(d, _)| d.id.clone()).collect(),
                monitors.iter().map(|(key, _)| *key).collect(),
            );
        }
        fn open_picture(
            &mut self,
            picture: u64,
            file: &str,
            _: bool,
            _: f64,
            guest: bool,
        ) -> Result<(), String> {
            self.guests.extend(guest.then_some(picture));
            if file == "bad" {
                Err("cannot open\nthis".into())
            } else {
                self.events.push(PictureEvent::Opened(picture, None));
                Ok(())
            }
        }
        fn take_picture_events(&mut self) -> Vec<PictureEvent> {
            std::mem::take(&mut self.events)
        }
        fn present_monitor(
            &mut self,
            key: MonitorKey,
            title: &str,
            layer: &Layer,
            open: &MonitorOpen,
        ) -> Result<(), String> {
            if self.fail_monitors {
                return Err("no drawable".into());
            }
            self.monitors
                .insert(layer.stage, (title.to_owned(), layer.clone()));
            self.windows.entry(key).or_insert(*open);
            Ok(())
        }
        fn raise_monitor(&mut self, key: MonitorKey) {
            self.raised.push(key.0);
        }
        fn close_monitor(&mut self, key: MonitorKey) {
            self.windows.remove(&key);
            self.levels.remove(&key);
            if !self.windows.keys().any(|k| k.0 == key.0) {
                self.monitors.remove(&key.0);
            }
        }
        fn set_monitor_above(&mut self, key: MonitorKey, above: bool) {
            self.levels.insert(key, above);
        }
        fn operator_front(&self) -> bool {
            self.operator_in_front
        }
        fn screen_areas(&self) -> Vec<Frame> {
            self.screens.clone()
        }
        fn set_monitor_float(&mut self, _key: MonitorKey, _float: bool) {}
        fn set_monitor_frame(&mut self, _key: MonitorKey, _frame: Frame) {}
        fn menu_bar_display(&self) -> Option<String> {
            self.menu_bar.clone()
        }
        fn stand_back(&mut self, display: Option<&str>) {
            self.stood_back = display.map(str::to_owned);
        }
        fn set_operator(&mut self, pid: Option<u32>) {
            self.operator = pid;
        }
        fn set_show_on(&mut self, on: bool) -> Result<(), String> {
            self.show_on = on;
            if self.refuses_show_on {
                return Err("not here".into());
            }
            Ok(())
        }
        fn keep_keys_with_operator(&mut self) {
            self.keeps += 1;
        }
        fn take_monitor_events(&mut self) -> Vec<MonitorEvent> {
            let mut events = Vec::new();
            for stage in std::mem::take(&mut self.user_closed) {
                let keys: Vec<MonitorKey> = self
                    .windows
                    .keys()
                    .filter(|k| k.0 == stage)
                    .copied()
                    .collect();
                for key in keys {
                    self.windows.remove(&key);
                    events.push(MonitorEvent::Closed(key));
                }
                self.monitors.remove(&stage);
            }
            events
        }
    }

    /// What stage `n` draws for its cues, by picture: position and opacity.
    fn cues(host: &mut Host<Fake>, n: u8) -> Vec<(u64, f64, f32)> {
        drawn(host, n)
            .into_iter()
            .map(|c| (c.picture, c.position, c.opacity))
            .collect()
    }

    pub(crate) fn drawn(host: &mut Host<Fake>, n: u8) -> Vec<CuePicture> {
        let now = host.now();
        host.cues_on(id(n), now)
    }

    fn plain_play(picture: u64, at: u64, offset: f64) -> ToStage {
        ToStage::Play {
            picture,
            at,
            place: (at, 0),
            offset,
            action: offset,
            // One long pass from the offset: it runs on as the clock moves.
            plan: vec![PlanPass {
                speed: 1.0,
                from: offset,
                length: 3600.0,
                plays: 1,
            }],
            into: 0.0,
            fades: PictureFades::NONE,
            paced: false,
            glide: None,
        }
    }

    pub(crate) fn send(host: &mut Host<Fake>, m: ToStage) -> Vec<FromStage> {
        let mut out = Vec::new();
        host.handle(m, &mut out);
        out
    }

    pub(crate) fn clock(host: &mut Host<Fake>, sample: u64) {
        send(host, ToStage::Clock { sample, rate: 1000 });
    }

    pub(crate) fn load(host: &mut Host<Fake>, picture: u64, n: u8) -> Vec<FromStage> {
        send(
            host,
            ToStage::Load {
                look: Default::default(),
                picture,
                stage: id(n),
                file: "clip.mov".into(),
                still: false,
                offset: 0.0,
                geometry: VideoGeometry::default(),
                text: None,
                guest: false,
                shed: false,
            },
        )
    }

    fn on_layer(layer: u16) -> VideoGeometry {
        VideoGeometry {
            layer,
            ..VideoGeometry::default()
        }
    }

    fn play(host: &mut Host<Fake>, picture: u64, at: u64) {
        send(host, plain_play(picture, at, 0.0));
    }

    /// A play of picture `picture` on the video clock from sample `at`, `into` seconds into
    /// its one long pass.
    fn paced_play(picture: u64, at: u64, into: f64) -> ToStage {
        ToStage::Play {
            picture,
            at,
            place: (at, 0),
            offset: into,
            action: into,
            plan: vec![PlanPass {
                speed: 1.0,
                from: 0.0,
                length: 3600.0,
                plays: 1,
            }],
            into,
            fades: PictureFades::NONE,
            paced: true,
            glide: None,
        }
    }

    /// A host with display D (its clock at 50 s) and stage 1 on `display`, picture 7 playing on
    /// it on the video clock from sample 1000.
    fn paced_host(display: Option<&str>) -> Host<Fake> {
        let mut h = host(&["D"]);
        h.platform.refresh.insert(
            "D".into(),
            Refresh::At {
                time: 50.0,
                lead: 0.0,
            },
        );
        let version = LINK_VERSION;
        send(
            &mut h,
            ToStage::Hello {
                version,
                effects: true,
            },
        );
        send(&mut h, stages_msg(vec![stage(1, display, false)]));
        clock(&mut h, 1000);
        load(&mut h, 7, 1);
        send(&mut h, paced_play(7, 1000, 0.0));
        h
    }

    /// Display `d`'s clock reads `seconds`; the clock is `sample` (1000 a second); a frame is
    /// drawn. What the stage host said, and where picture 7 is.
    fn refresh(h: &mut Host<Fake>, d: &str, seconds: f64, sample: u64) -> (Vec<FromStage>, f64) {
        h.platform.refresh.insert(
            d.into(),
            Refresh::At {
                time: seconds,
                lead: 0.0,
            },
        );
        clock(h, sample);
        let mut out = Vec::new();
        h.redraw(&mut out);
        let at = drawn(h, 1).first().map_or(f64::NAN, |c| c.position);
        (out, at)
    }

    fn paced_news(out: &[FromStage]) -> Vec<FromStage> {
        out.iter()
            .filter(|m| matches!(m, FromStage::Paced { .. } | FromStage::PaceLost { .. }))
            .cloned()
            .collect()
    }

    /// A movie on the video clock (QLab 5 manual p. 211) moves on by its display's clock from
    /// where the engine's clock had it at the first refresh after the play, at each refresh; once that is half a
    /// millisecond from the engine's clock (followed over `PACE_SMOOTHING` of the display's
    /// clock: a step that long is taken whole) the engine is told where it is (and of which
    /// play), and the play the engine sends back from that report goes on unbroken.
    #[test]
    fn a_paced_picture_moves_on_by_its_displays_clock_and_tells_the_engine_where() {
        let mut h = paced_host(Some("D"));
        let (out, at) = refresh(&mut h, "D", 50.0, 1000);
        assert_eq!((paced_news(&out), at), (vec![], 0.0));
        // In step with the engine's clock: nothing told.
        let (out, at) = refresh(&mut h, "D", 52.0, 3000);
        assert_eq!(paced_news(&out), vec![]);
        assert!((at - 2.0).abs() < 1e-9, "{at}");
        // Between refreshes on by the engine's clock from the last one.
        let (_, at) = refresh(&mut h, "D", 52.0, 3005);
        assert!((at - 2.005).abs() < 1e-9, "{at}");
        // The display a little fast, two milliseconds ahead: told.
        let (out, at) = refresh(&mut h, "D", 54.0, 4998);
        assert!((at - 4.0).abs() < 1e-9, "{at}");
        assert_eq!(
            paced_news(&out),
            vec![FromStage::Paced {
                picture: 7,
                from: 1000,
                at: 4998,
                into: 4.0
            }]
        );
        // The engine follows from the reported sample: the picture does not move.
        send(&mut h, paced_play(7, 4998, 4.0));
        let (out, at) = refresh(&mut h, "D", 54.0, 5003);
        assert_eq!(paced_news(&out), vec![]);
        assert!((at - 4.005).abs() < 1e-9, "{at}");
        let (out, at) = refresh(&mut h, "D", 56.0, 6998);
        assert_eq!(paced_news(&out), vec![]);
        assert!((at - 6.0).abs() < 1e-9, "{at}");
        // A step shorter than the smoothing is followed in part: half of a 2 ms step over
        // half of it.
        let (out, at) = refresh(&mut h, "D", 57.0, 7996);
        assert!((at - 7.0).abs() < 1e-9, "{at}");
        assert!(
            matches!(paced_news(&out).as_slice(), [FromStage::Paced { from: 4998, at: 7996, into, .. }]
                if (into - 6.999).abs() < 1e-9),
            "{out:?}"
        );
        // A play from elsewhere (a seek) starts again from the engine's place on its sample.
        send(&mut h, paced_play(7, 8100, 10.0));
        let (_, at) = refresh(&mut h, "D", 57.1, 8100);
        assert!((at - 10.0).abs() < 1e-9, "{at}");
        let (_, at) = refresh(&mut h, "D", 59.1, 10100);
        assert!((at - 12.0).abs() < 1e-9, "{at}");
    }

    /// A stage host behind the engine tells a second report before it reads the engine's play
    /// following the first (which the engine then drops as of a play it replaced): that play
    /// still moves the picture on unbroken from the first report, and what the picture moved
    /// since (the second's) is told again of the new play at once. So is a plan sent again from
    /// the play's own sample in between (a devamp), which keeps what was told.
    #[test]
    fn a_play_following_an_earlier_report_than_the_last_goes_on_unbroken_and_the_rest_is_told_again()
     {
        let mut h = paced_host(Some("D"));
        refresh(&mut h, "D", 50.0, 1000);
        refresh(&mut h, "D", 52.0, 3000);
        let (out, _) = refresh(&mut h, "D", 54.0, 4998);
        assert!(
            matches!(
                paced_news(&out).as_slice(),
                [FromStage::Paced {
                    from: 1000,
                    at: 4998,
                    ..
                }]
            ),
            "{out:?}"
        );
        // The plan sent again from the play's sample, as a devamp does.
        send(&mut h, paced_play(7, 1000, 0.0));
        let (out, at) = refresh(&mut h, "D", 58.0, 8996);
        assert!((at - 8.0).abs() < 1e-9, "{at}");
        assert!(
            matches!(
                paced_news(&out).as_slice(),
                [FromStage::Paced {
                    from: 1000,
                    at: 8996,
                    ..
                }]
            ),
            "{out:?}"
        );
        // Only now the engine's play following the first report: where the picture is (the
        // second report's place) is told of it as it is taken.
        let out = send(&mut h, paced_play(7, 4998, 4.0));
        assert!(
            matches!(paced_news(&out).as_slice(), [FromStage::Paced { from: 4998, at: 8996, into, .. }]
                if (into - 8.0).abs() < 1e-9),
            "{out:?}"
        );
        let (out, at) = refresh(&mut h, "D", 58.0, 9000);
        assert!((at - 8.004).abs() < 1e-9, "unbroken: {at}");
        assert_eq!(paced_news(&out), vec![]);
    }

    /// A paced picture whose display gives no refresh clock, or is unplugged, or stops
    /// refreshing, or whose clock jumps, goes on by the engine's clock from where it is, said once with why; a stage
    /// on no display, or a play not paced, plays by the engine's clock and says nothing.
    #[test]
    fn a_paced_picture_that_loses_its_displays_clock_follows_the_engines_and_says_so_once() {
        for how in ["no clock", "unplugged", "stopped", "jumped"] {
            let mut h = paced_host(Some("D"));
            refresh(&mut h, "D", 50.0, 1000);
            // Anchored at the first refresh after the play, on the engine's clock.
            refresh(&mut h, "D", 50.1, 1100);
            refresh(&mut h, "D", 50.2, 1199);
            let mut out = Vec::new();
            match how {
                "no clock" => {
                    h.platform.refresh.insert("D".into(), Refresh::None);
                    clock(&mut h, 1250);
                }
                "unplugged" => {
                    h.platform.displays.clear();
                    h.displays_changed(&mut out);
                    clock(&mut h, 1250);
                }
                "jumped" => {
                    // Five seconds on in one refresh: never taken, the picture on by the
                    // engine's clock from the refresh before.
                    h.platform.refresh.insert(
                        "D".into(),
                        Refresh::At {
                            time: 55.2,
                            lead: 0.0,
                        },
                    );
                    clock(&mut h, 1250);
                }
                _ => {
                    // Stuck on the refresh of 50.2 s while the engine's clock runs on.
                    clock(&mut h, 1350);
                }
            }
            h.redraw(&mut out);
            let lost = paced_news(&out);
            let reason = match how {
                "no clock" => "its display gives no refresh clock",
                "unplugged" => "its display is gone",
                "jumped" => "its display's clock jumped or ran too far from the audio clock",
                _ => "its display stopped refreshing",
            };
            // Where its display's clock had it: 0.2 s at the refresh of sample 1199, and on by
            // the engine's clock since (the unplugged one at once, as the display goes).
            let (at, into) = match how {
                "no clock" | "jumped" => (1250, 0.251),
                "unplugged" => (1199, 0.2),
                _ => (1350, 0.351),
            };
            assert_eq!(
                lost,
                vec![FromStage::PaceLost {
                    picture: 7,
                    from: 1000,
                    at,
                    into,
                    reason: reason.into()
                }],
                "{how}"
            );
            // From there on the engine's clock, said once.
            clock(&mut h, at + 500);
            let mut out = Vec::new();
            h.redraw(&mut out);
            assert_eq!(paced_news(&out), vec![], "{how}");
            let now = drawn(&mut h, 1)[0].position;
            assert!((now - (into + 0.5)).abs() < 1e-9, "{how}: {now}");
        }
        // No display for the stage: the engine's clock, nothing said.
        let mut h = paced_host(None);
        h.platform.refresh.insert(
            "D".into(),
            Refresh::At {
                time: 50.0,
                lead: 0.0,
            },
        );
        clock(&mut h, 1700);
        let mut out = Vec::new();
        h.redraw(&mut out);
        assert_eq!(paced_news(&out), vec![]);
        assert!((drawn(&mut h, 1)[0].position - 0.7).abs() < 1e-9);
    }

    /// Display `d`'s refresh at `seconds` of its clock is shown `lead` seconds after `sample`
    /// (negative: it was shown that long before); a frame is drawn on `sample`. What the stage
    /// host said, and picture 7 as drawn.
    fn refresh_ahead(
        h: &mut Host<Fake>,
        d: &str,
        (seconds, lead): (f64, f64),
        sample: u64,
    ) -> (Vec<FromStage>, CuePicture) {
        let time = seconds;
        h.platform
            .refresh
            .insert(d.into(), Refresh::At { time, lead });
        clock(h, sample);
        let mut out = Vec::new();
        h.redraw(&mut out);
        let drawn = drawn(h, 1);
        (out, drawn[0])
    }

    /// A refresh read late (the frame timer's poll, up to a timer period after it) anchors a
    /// paced picture at the refresh, not at the read: a display in step with the engine leaves
    /// the picture on the engine's clock, and nothing is told.
    #[test]
    fn a_paced_pictures_refresh_read_late_anchors_it_at_the_refresh_not_the_read() {
        let mut h = paced_host(Some("D"));
        refresh_ahead(&mut h, "D", (50.0, 0.0), 1000);
        for (seconds, lead, sample) in [
            (50.1, -0.015, 1115),
            (50.2, -0.012, 1212),
            (52.0, -0.001, 3001),
            (54.0, -0.016, 5016),
        ] {
            let (out, drawn) = refresh_ahead(&mut h, "D", (seconds, lead), sample);
            assert_eq!(paced_news(&out), vec![], "{seconds}");
            let engine = (sample - 1000) as f64 / 1000.0;
            assert!((drawn.position - engine).abs() < 1e-9, "{drawn:?}");
            assert!(!drawn.at_refresh, "a refresh already shown");
        }
    }

    /// On a real display a frame is asked for the refresh it will be shown at: a frame asked for
    /// now is drawn at the next draw, at the refresh after the one the display said, so a paced
    /// picture is asked where its display's clock has it then, and it moves on exactly one
    /// refresh a frame whenever in the refresh the main thread happens to draw.
    #[test]
    fn a_paced_picture_drawn_ahead_of_its_refreshes_moves_on_one_refresh_a_frame() {
        let mut h = paced_host(Some("D"));
        h.platform.displays[0].fps = 50;
        h.displays_changed(&mut Vec::new());
        refresh_ahead(&mut h, "D", (50.0, 0.0), 1000);
        // 50 Hz, in step with the engine: refresh k is shown on sample 1000 + 20k, drawn
        // between 2 and 17 ms ahead of it.
        for k in 1..40u32 {
            let ahead: u32 = [17, 2, 9, 14, 5][k as usize % 5];
            let shown = 1000 + 20 * u64::from(k);
            let refresh = (50.0 + 0.02 * f64::from(k), f64::from(ahead) / 1000.0);
            let (out, drawn) = refresh_ahead(&mut h, "D", refresh, shown - u64::from(ahead));
            assert_eq!(paced_news(&out), vec![], "{k}");
            // Anchored at the second refresh after the play, and before that on the engine's
            // clock at the refresh: no step at the anchor. Asked for where it is at the refresh
            // after, as the decoder's answer is drawn at the next draw.
            assert!(drawn.at_refresh, "{k}");
            let at = 0.02 * f64::from(k + 1);
            assert!((drawn.position - at).abs() < 1e-9, "{k}: {drawn:?}");
        }
    }

    /// The platform is told which displays pace pictures, the fastest first, and none once no
    /// picture is paced, so it can stop their clocks. The fastest's refreshes draw the frames
    /// only while no picture is up on a faster display (a picture on the audio clock on a
    /// 120 Hz display beside one paced by a 60 Hz display keeps the timer's cadence).
    #[test]
    fn the_displays_pacing_pictures_are_said_fastest_first_and_drive_only_when_none_is_faster() {
        let mut h = host(&["D", "E"]);
        h.platform.displays[1].fps = 120;
        let version = LINK_VERSION;
        send(
            &mut h,
            ToStage::Hello {
                version,
                effects: true,
            },
        );
        send(
            &mut h,
            stages_msg(vec![stage(1, Some("D"), false), stage(2, Some("E"), false)]),
        );
        clock(&mut h, 1000);
        load(&mut h, 7, 1);
        load(&mut h, 8, 2);
        let said = |h: &mut Host<Fake>, m: ToStage| {
            send(h, m);
            let mut out = Vec::new();
            h.redraw(&mut out);
            (h.platform.paced_by.clone(), h.platform.drives)
        };
        let ids = |v: &[&str]| v.iter().map(|d| (*d).to_owned()).collect::<Vec<_>>();
        // Picture 8 only loaded on the faster display: not up.
        assert_eq!(said(&mut h, paced_play(7, 1000, 0.0)), (ids(&["D"]), true));
        assert_eq!(said(&mut h, plain_play(8, 1000, 0.0)), (ids(&["D"]), false));
        assert_eq!(
            said(&mut h, paced_play(8, 1000, 0.0)),
            (ids(&["E", "D"]), true)
        );
        let pause = ToStage::Pause {
            picture: 8,
            at: 1000,
            offset: 0.0,
            action: 0.0,
        };
        // Paused, it is still up on the faster display.
        assert_eq!(said(&mut h, pause), (ids(&["D"]), false));
        assert_eq!(said(&mut h, plain_play(7, 1000, 0.0)), (vec![], false));
    }

    fn logs(out: &[FromStage]) -> Vec<(LinkLevel, String)> {
        out.iter()
            .filter_map(|m| match m {
                FromStage::Log { level, message } => Some((*level, message.clone())),
                _ => None,
            })
            .collect()
    }

    /// A probe that reads no frame with a picture loaded, or that cannot be drawn, says so in
    /// the log, so a test that finds nothing on its stage shows why; one whose draw failed is
    /// drawn again (twice at most) and says so too.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_probe_that_reads_nothing_says_why() {
        let mut h = host(&["D"]);
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        let probe = ToStage::Probe {
            stage: id(1),
            points: vec![[0.5, 0.5]],
        };
        assert_eq!(logs(&send(&mut h, probe.clone())), vec![], "nothing loaded");
        clock(&mut h, 1000);
        load(&mut h, 7, 1);
        let said = logs(&send(&mut h, probe.clone()));
        // With the barcode cells' colours: here all black, nothing drawn.
        let black = ["000000"; crate::card::CELLS].join(" ");
        assert!(
            matches!(said.as_slice(), [(LinkLevel::Info, m)]
                if m.contains("1 picture(s) loaded, 0 due") && m.ends_with(&format!("cells {black}"))),
            "{said:?}"
        );
        h.platform_mut().fail = true;
        let out = send(&mut h, probe.clone());
        assert!(
            matches!(logs(&out).as_slice(), [(LinkLevel::Warn, m)] if m == "probe not drawn: no GPU"),
            "{out:?}"
        );
        assert!(
            out.iter()
                .any(|m| matches!(m, FromStage::Probed { frame: None, .. })),
            "still answered: {out:?}"
        );
        // A draw the GPU fails is drawn again, at the same clock, and said; past the tries it
        // is not drawn.
        h.platform_mut().fail = false;
        h.platform_mut().fail_probes = PROBE_TRIES - 1;
        let out = send(&mut h, probe.clone());
        assert!(
            matches!(logs(&out).first(), Some((LinkLevel::Warn, m))
                if m == "probe drawn again: the GPU failed the probe"),
            "{out:?}"
        );
        assert!(
            out.iter()
                .any(|m| matches!(m, FromStage::Probed { colours, .. } if colours.len() == 1)),
            "drawn: {out:?}"
        );
        h.platform_mut().fail_probes = PROBE_TRIES;
        let out = send(&mut h, probe);
        assert!(
            matches!(logs(&out).as_slice(), [(LinkLevel::Warn, m)]
                if m == "probe not drawn: the GPU failed the probe"),
            "{out:?}"
        );
    }

    /// A picture that fails as a probe draws it (its decoder failed while the probe waited for
    /// its frame) is reported before the probe's answer, so the engine knows why the probe found
    /// nothing once it has that answer.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_picture_that_fails_as_a_probe_draws_it_is_reported_before_the_answer() {
        let mut h = host(&["D"]);
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        clock(&mut h, 1000);
        load(&mut h, 7, 1);
        send(&mut h, plain_play(7, 1000, 0.0));
        h.platform_mut().events.push(PictureEvent::Failed(
            7,
            "the movie could not be read".into(),
        ));
        let out = send(
            &mut h,
            ToStage::Probe {
                stage: id(1),
                points: vec![[0.5, 0.5]],
            },
        );
        let failed = out
            .iter()
            .position(|m| matches!(m, FromStage::PictureFailed { picture: 7, .. }));
        let probed = out
            .iter()
            .position(|m| matches!(m, FromStage::Probed { .. }));
        assert!(
            matches!((failed, probed), (Some(f), Some(p)) if f < p),
            "{out:?}"
        );
    }

    /// A movie opened again after its reader failed is one warning line for the show log and
    /// plays on: no failure is reported and it is still drawn.
    #[test]
    fn a_movie_opened_again_is_one_log_line_and_stays_drawn() {
        let mut h = host(&["D"]);
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        clock(&mut h, 1000);
        load(&mut h, 7, 1);
        send(&mut h, plain_play(7, 1000, 0.0));
        h.platform_mut().events.push(PictureEvent::Reopened(
            7,
            "reading clip.mov failed (Cannot Decode); opened it again at 1.20 s".into(),
        ));
        let mut out = Vec::new();
        h.poll(&mut out);
        assert_eq!(
            logs(&out),
            vec![(
                LinkLevel::Warn,
                "reading clip.mov failed (Cannot Decode); opened it again at 1.20 s".into()
            )]
        );
        assert!(
            !out.iter()
                .any(|m| matches!(m, FromStage::PictureFailed { .. })),
            "{out:?}"
        );
        clock(&mut h, 2000);
        assert_eq!(cues(&mut h, 1).len(), 1, "still drawn");
    }

    /// A picture is drawn from its play's sample, its position following the clock; a pause
    /// holds it (after its own sample); a stop fades it out and it goes.
    #[test]
    fn a_picture_follows_the_clock_holds_when_paused_and_fades_out_when_stopped() {
        let mut h = host(&["D"]);
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        clock(&mut h, 1000);
        load(&mut h, 7, 1);
        assert_eq!(cues(&mut h, 1), vec![], "loaded is not drawn");
        send(&mut h, plain_play(7, 1500, 2.0));
        assert_eq!(cues(&mut h, 1), vec![], "not before its sample");
        clock(&mut h, 2000);
        assert_eq!(cues(&mut h, 1), vec![(7, 2.5, 1.0)]);
        send(
            &mut h,
            ToStage::Pause {
                picture: 7,
                at: 2500,
                offset: 3.0,
                action: 3.0,
            },
        );
        clock(&mut h, 2400);
        assert_eq!(
            cues(&mut h, 1),
            vec![(7, 2.9, 1.0)],
            "plays on until the pause's sample"
        );
        clock(&mut h, 4000);
        assert_eq!(cues(&mut h, 1), vec![(7, 3.0, 1.0)]);
        send(&mut h, plain_play(7, 4000, 3.0));
        send(
            &mut h,
            ToStage::Stop {
                picture: 7,
                at: 4000,
                fade: 1000,
                cut: None,
            },
        );
        clock(&mut h, 4500);
        assert_eq!(cues(&mut h, 1), vec![(7, 3.5, 0.5)]);
        clock(&mut h, 5000);
        send(
            &mut h,
            ToStage::Clock {
                sample: 5000,
                rate: 1000,
            },
        );
        h.redraw(&mut Vec::new());
        assert!(!h.playing(), "gone once its fade is over");

        // A stop cut short (its cue's action ends mid-fade): it fades as the stop says until
        // the cut, then it is gone.
        load(&mut h, 8, 1);
        send(&mut h, plain_play(8, 5000, 0.0));
        send(
            &mut h,
            ToStage::Stop {
                picture: 8,
                at: 5000,
                fade: 1000,
                cut: Some(5600),
            },
        );
        clock(&mut h, 5500);
        assert_eq!(cues(&mut h, 1), vec![(8, 0.5, 0.5)], "fading, not cut yet");
        clock(&mut h, 5600);
        assert_eq!(cues(&mut h, 1), vec![], "gone on the cut");
        h.redraw(&mut Vec::new());
        assert!(!h.playing(), "dropped on the cut");
        // A cut already passed when the stop comes: gone at once.
        load(&mut h, 9, 1);
        send(&mut h, plain_play(9, 5600, 0.0));
        let stop = ToStage::Stop {
            picture: 9,
            at: 5600,
            fade: 1000,
            cut: Some(5600),
        };
        send(&mut h, stop);
        assert!(!h.playing(), "gone at once");
    }

    /// A hushed picture fades out for good but plays on: neither what is sent meanwhile nor its stop
    /// shows it again or fades it anew, and it goes when its stop is over.
    #[test]
    fn a_hushed_picture_plays_on_unseen_until_its_stop_is_over() {
        let mut h = host(&["D"]);
        let hush = |at, fade| ToStage::Hush {
            picture: 7,
            at,
            fade,
        };
        let opacity = |h: &mut Host<Fake>, at| {
            clock(h, at);
            let seen = cues(h, 1);
            assert_eq!(seen.len(), 1, "still there at {at}");
            seen[0].2
        };
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        clock(&mut h, 1000);
        load(&mut h, 7, 1);
        send(&mut h, plain_play(7, 1000, 0.0));
        send(&mut h, hush(1000, 1000));
        assert_eq!(opacity(&mut h, 1500), 0.5);
        let stop = |at, fade| ToStage::Stop {
            picture: 7,
            at,
            fade,
            cut: None,
        };
        send(&mut h, plain_play(7, 1500, 9.0));
        send(&mut h, stop(1600, 1000));
        send(&mut h, hush(1600, 5000));
        assert_eq!(opacity(&mut h, 1750), 0.25);
        send(&mut h, hush(1750, 0));
        assert_eq!(opacity(&mut h, 1750), 0.0);
        assert_eq!(opacity(&mut h, 2500), 0.0);
        clock(&mut h, 2600);
        h.redraw(&mut Vec::new());
        assert!(!h.playing(), "gone once its stop is over");

        // One hushed before it plays is never seen.
        load(&mut h, 7, 1);
        send(&mut h, hush(2600, 0));
        send(&mut h, plain_play(7, 2700, 0.0));
        assert_eq!(opacity(&mut h, 2800), 0.0);
    }

    /// A movie's plan (VID-07): the picture follows its passes (a trimmed range played twice),
    /// says where the next pass starts as a seam nears, and holds just before the plan's end
    /// once it is over; its integrated fades scale its opacity by its action time.
    #[test]
    fn a_picture_follows_its_plan_through_a_loop_fades_and_holds_at_its_end() {
        let mut h = host(&["D"]);
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        clock(&mut h, 0);
        load(&mut h, 7, 1);
        let linear = |duration| openlab_core::FadeSpec {
            duration,
            curve: openlab_core::FadeCurve::Linear,
        };
        send(
            &mut h,
            ToStage::Play {
                picture: 7,
                at: 0,
                place: (0, 0),
                offset: 1.0,
                action: 0.0,
                plan: vec![PlanPass {
                    speed: 1.0,
                    from: 1.0,
                    length: 2.0,
                    plays: 2,
                }],
                into: 0.0,
                fades: PictureFades {
                    fade_in: linear(1.0),
                    fade_out: linear(1.0),
                    end: Some(4.0),
                    file: None,
                },
                paced: false,
                glide: None,
            },
        );
        let at = |h: &mut Host<Fake>, sample| {
            clock(h, sample);
            drawn(h, 1).first().copied().unwrap()
        };
        let p = at(&mut h, 500);
        assert_eq!((p.position, p.opacity, p.held), (1.5, 0.5, false));
        assert_eq!(p.upcoming(), None, "the seam is far");
        let p = at(&mut h, 1990);
        assert!((p.position - 2.99).abs() < 1e-9);
        assert_eq!(p.upcoming(), Some(1.0), "the loop's start, primed ahead");
        // A frame shown a refresh later is in the next pass.
        assert!((p.position_after(0.02) - 1.01).abs() < 1e-9);
        assert_eq!(p.pass_after(0.02), p.pass + 1);
        let p = at(&mut h, 2500);
        assert_eq!((p.position, p.opacity), (1.5, 1.0));
        assert_eq!(p.upcoming(), None, "the last pass jumps nowhere");
        let p = at(&mut h, 3500);
        assert_eq!(p.opacity, 0.5, "fading out to the end");
        // A frame shown a refresh later than the plan's end is the one it will hold there,
        // in the same pass: nothing past the range is asked for.
        let p = at(&mut h, 3990);
        let ahead = p.position_after(0.02);
        assert!(ahead > p.position && ahead < 3.0, "{ahead}");
        assert_eq!(p.pass_after(0.02), p.pass);
        let p = at(&mut h, 9000);
        assert!(p.held && p.position < 3.0 && p.position > 2.999);
        assert_eq!(p.position_after(0.5), p.position, "held");
        assert_eq!(p.opacity, 0.0, "held where its fade ended");
        // A pause holds its action time's fade.
        send(
            &mut h,
            ToStage::Pause {
                picture: 7,
                at: 9000,
                offset: 1.5,
                action: 0.25,
            },
        );
        let p = at(&mut h, 9500);
        assert_eq!((p.position, p.opacity), (1.5, 0.25));
    }

    /// A Fade cue's rate glide (AUD-13): the picture's own time is turned into its plan's, so
    /// it moves on at 1, faster along the glide and at the rate it ends on after, and says its
    /// speed and the clock's time left in the pass as the glide has them.
    #[test]
    fn a_glided_play_moves_through_its_plan_at_the_rate_the_glide_has() {
        let mut h = host(&["D"]);
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        clock(&mut h, 0);
        load(&mut h, 7, 1);
        let mut play = plain_play(7, 0, 0.0);
        if let ToStage::Play { glide, .. } = &mut play {
            // From 1 s of its own time, 1 to 2 over 2 s, straight.
            *glide = Some(openlab_core::Glide {
                own: 1.0,
                plan: 1.0,
                from: 1.0,
                to: 2.0,
                lasts: 2.0,
                curve: openlab_core::RampCurve::LINEAR,
            });
        }
        send(&mut h, play);
        let at = |h: &mut Host<Fake>, sample| {
            clock(h, sample);
            drawn(h, 1)[0]
        };
        let p = at(&mut h, 500);
        assert!((p.position - 0.5).abs() < 1e-9 && (p.speed - 1.0).abs() < 1e-9);
        let p = at(&mut h, 2000);
        assert!((p.position - 2.25).abs() < 1e-6, "{}", p.position);
        assert!((p.speed - 1.5).abs() < 1e-3, "{}", p.speed);
        // 1 + 3 by the glide's end, then 2 a second.
        let p = at(&mut h, 4000);
        assert!((p.position - 6.0).abs() < 1e-6, "{}", p.position);
        assert!((p.speed - 2.0).abs() < 1e-9);
        assert!((p.left - (3600.0 - 6.0) / 2.0).abs() < 1e-6, "{}", p.left);
        // A pause holds where the engine says; a play without the glide runs at 1 again.
        send(&mut h, plain_play(7, 4000, 6.0));
        let p = at(&mut h, 5000);
        assert!((p.position - 7.0).abs() < 1e-9, "{}", p.position);
    }

    /// A play with no plan holds at its offset: whatever sends one, a movie never runs on into
    /// its file past the range it was given; one `into` its plan follows the plan from there.
    #[test]
    fn a_play_without_a_plan_holds_and_one_into_its_plan_starts_there() {
        let mut h = host(&["D"]);
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        clock(&mut h, 0);
        load(&mut h, 7, 1);
        let mut empty = plain_play(7, 0, 1.16);
        if let ToStage::Play { plan, .. } = &mut empty {
            plan.clear();
        }
        send(&mut h, empty);
        clock(&mut h, 3000);
        assert_eq!(cues(&mut h, 1), vec![(7, 1.16, 1.0)], "held, not run on");
        send(
            &mut h,
            ToStage::Play {
                picture: 7,
                at: 3000,
                place: (3000, 0),
                offset: 1.5,
                action: 2.5,
                plan: vec![PlanPass {
                    speed: 1.0,
                    from: 1.0,
                    length: 1.0,
                    plays: 3,
                }],
                into: 2.5,
                fades: PictureFades::NONE,
                paced: false,
                glide: None,
            },
        );
        clock(&mut h, 3200);
        let p = drawn(&mut h, 1)[0];
        assert!((p.position - 1.7).abs() < 1e-9, "{}", p.position);
        assert_eq!(p.pass, 2, "its third pass");
        clock(&mut h, 9000);
        let p = drawn(&mut h, 1)[0];
        assert!(p.held && p.position < 2.0 && p.position > 1.999);
    }

    /// On real displays the clock runs on between the engine's messages, but no further than
    /// `CLOCK_HOLD` past the last: an engine clock that stops stops the picture.
    #[test]
    fn the_clock_runs_on_between_messages_only_a_little() {
        let mut h = host(&["D"]);
        h.platform.live = true;
        send(
            &mut h,
            ToStage::Clock {
                sample: 1000,
                rate: 48_000,
            },
        );
        let after = |ms| Some(std::time::Duration::from_millis(ms));
        assert_eq!(h.now_after(after(10)).0, 1000 + 480);
        assert_eq!(
            h.now_after(after(60_000)).0,
            1000 + 48 * 30,
            "a minute later: held at the cap"
        );
    }

    /// The engine holds its clock (the heard sample fell back after a latency rise) while the
    /// stage host ran on past it: the next clock, behind where it ran to, holds the picture
    /// there until it catches up, never steps back, so a picture drawn meanwhile stays drawn.
    #[test]
    fn a_clock_told_behind_where_it_ran_on_to_holds_and_never_steps_back() {
        let mut h = host(&["D"]);
        h.platform.live = true;
        let tell = |h: &mut Host<Fake>, sample| {
            send(
                h,
                ToStage::Clock {
                    sample,
                    rate: 48_000,
                },
            );
        };
        tell(&mut h, 1000);
        // As if told 60 ms ago: it ran on to the cap.
        let ago = std::time::Duration::from_millis(60);
        if let Some(c) = h.clock.as_mut() {
            c.told = c.told.checked_sub(ago).unwrap();
        }
        let ran = 1000 + 48 * 30;
        assert_eq!(h.now().0, ran);
        tell(&mut h, 1000 + 48 * 10);
        let zero = Some(std::time::Duration::ZERO);
        assert_eq!(h.now_after(zero).0, ran, "held where it ran to");
        let after = Some(std::time::Duration::from_millis(25));
        assert_eq!(h.now_after(after).0, 1000 + 48 * 35, "on again once past");
    }

    /// The same clock told twice (two plays in one engine block) keeps running from when it
    /// was first told: the second does not take it back to that sample.
    #[test]
    fn the_same_clock_told_again_does_not_take_the_clock_back() {
        let mut h = host(&["D"]);
        h.platform.live = true;
        let tell = |h: &mut Host<Fake>| {
            send(
                h,
                ToStage::Clock {
                    sample: 1000,
                    rate: 48_000,
                },
            );
        };
        tell(&mut h);
        let first = h.clock.map(|c| c.told);
        tell(&mut h);
        assert_eq!(h.clock.map(|c| c.told), first, "runs on from the first");
    }

    /// One GO's lines read together (the clock, a play and a stop) are handled before anything
    /// is drawn, then drawn once: the new picture and the old one's going land on one frame,
    /// and no frame is presented between them.
    #[test]
    fn lines_read_together_are_drawn_on_one_frame() {
        let mut h = greeted(&["D"]);
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        clock(&mut h, 0);
        load(&mut h, 1, 1);
        load(&mut h, 2, 1);
        send(&mut h, plain_play(1, 0, 0.0));
        let before = h.platform.presents;
        let (tx, rx) = std::sync::mpsc::sync_channel(8);
        let lines = [
            plain_play(2, 100, 0.0),
            ToStage::Stop {
                picture: 1,
                at: 100,
                fade: 0,
                cut: None,
            },
        ];
        for line in lines {
            tx.send(Incoming::Message(line)).unwrap();
        }
        let first = Incoming::Message(ToStage::Clock {
            sample: 100,
            rate: 1000,
        });
        let mut out = Vec::new();
        let flow = burst(first, &rx, &mut |m, out| h.step(m, out), &mut out);
        assert_eq!(flow, Flow::Continue);
        assert_eq!(
            h.platform.presents,
            before + 1,
            "one frame for the three lines"
        );
        let on: Vec<u64> = cues(&mut h, 1).iter().map(|c| c.0).collect();
        assert_eq!(on, vec![2], "the new picture, the old one gone");
    }

    /// Two pictures on one stage: the later-started is drawn last (on top), whatever their ids.
    #[test]
    fn the_later_started_picture_is_drawn_on_top() {
        let mut h = host(&["D"]);
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        clock(&mut h, 0);
        load(&mut h, 9, 1);
        load(&mut h, 3, 1);
        send(&mut h, plain_play(9, 0, 0.0));
        send(&mut h, plain_play(3, 100, 0.0));
        clock(&mut h, 200);
        let order: Vec<u64> = cues(&mut h, 1).iter().map(|c| c.0).collect();
        assert_eq!(order, vec![9, 3]);
        // One whose cue was started between them, its file open only now.
        load(&mut h, 5, 1);
        let mut late = plain_play(5, 200, 0.0);
        if let ToStage::Play { place, .. } = &mut late {
            *place = (50, 7);
        }
        send(&mut h, late);
        let order: Vec<u64> = cues(&mut h, 1).iter().map(|c| c.0).collect();
        assert_eq!(order, vec![9, 5, 3]);
    }

    /// A higher layer is drawn on top whatever the start order; on one layer the later-started
    /// is on top (QLab 5 manual p. 213). A layer changed while both play restacks them at once.
    #[test]
    fn a_higher_layer_is_on_top_whatever_the_start_order() {
        let mut h = host(&["D"]);
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        clock(&mut h, 0);
        load(&mut h, 1, 1);
        load(&mut h, 2, 1);
        load(&mut h, 3, 1);
        let geometry = |h: &mut Host<Fake>, picture, layer| {
            send(
                h,
                ToStage::Geometry {
                    look: Default::default(),
                    picture,
                    geometry: on_layer(layer),
                },
            );
        };
        geometry(&mut h, 1, 10);
        geometry(&mut h, 2, 5);
        geometry(&mut h, 3, 5);
        play(&mut h, 1, 0);
        play(&mut h, 2, 10);
        play(&mut h, 3, 20);
        clock(&mut h, 100);
        let order = |h: &mut Host<Fake>| -> Vec<u64> { cues(h, 1).iter().map(|c| c.0).collect() };
        assert_eq!(order(&mut h), vec![2, 3, 1]);
        geometry(&mut h, 2, 11);
        assert_eq!(order(&mut h), vec![3, 1, 2]);
        // An unknown picture's geometry is ignored.
        geometry(&mut h, 99, 0);
        assert_eq!(order(&mut h), vec![3, 1, 2]);
    }

    /// `hello` says that effects are drawn where this computer can and the engine did not ask to
    /// leave them out. What draws them is built only then, on the poll after that went out. What
    /// became of it is told once, a picture's failure only while it is there, and stages drawn
    /// before are drawn again.
    #[test]
    fn effects_are_built_after_a_hello_that_offers_them_and_what_became_of_them_is_told() {
        let hello = |h: &mut Host<Fake>, effects| {
            let version = LINK_VERSION;
            let said = send(h, ToStage::Hello { version, effects });
            assert_eq!(h.platform.builds, 0, "not before hello is out");
            h.step(None, &mut Vec::new());
            let offered = said.iter().find_map(|m| match m {
                FromStage::Hello { effects, .. } => Some(*effects),
                _ => None,
            });
            (offered.unwrap(), h.platform.builds)
        };
        let mut cannot = host(&["D"]);
        cannot.platform.no_effects = true;
        assert_eq!(hello(&mut cannot, true), (false, 0), "it can draw none");
        let asked = hello(&mut host(&["D"]), false);
        assert_eq!(asked, (false, 0), "asked to leave out");
        let mut h = host(&["D"]);
        assert_eq!(hello(&mut h, true), (true, 1));
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        load(&mut h, 1, 1);
        play(&mut h, 1, 0);
        clock(&mut h, 100);
        h.step(None, &mut Vec::new());
        let mut told = |events: Vec<EffectsEvent>| {
            h.platform.effects = events;
            let presents = h.platform.presents;
            let mut out = Vec::new();
            assert_eq!(h.poll(&mut out), h.platform.presents > presents);
            let said: Vec<_> = (out.into_iter())
                .filter_map(|m| match m {
                    FromStage::EffectsStatus {
                        picture,
                        state,
                        reason,
                    } => Some((picture, state, reason.is_some())),
                    _ => None,
                })
                .collect();
            (said, h.platform.presents > presents)
        };
        let drawn = (None, EffectsState::Drawn, false);
        assert_eq!(told(vec![(None, Ok(()))]), (vec![drawn], true));
        assert_eq!(told(vec![(None, Ok(()))]), (vec![], true));
        let failed = |p| (p, Err("no memory".to_owned()));
        let one = (Some(1), EffectsState::Unavailable, true);
        assert_eq!(told(vec![failed(Some(1)), failed(Some(9))]).0, vec![one]);
        let none = (None, EffectsState::Unavailable, true);
        assert_eq!(told(vec![failed(None)]), (vec![none], true));
        assert_eq!(h.platform.builds, 1);
    }

    /// A building that does not end holds nothing up. Each picture it keeps plain is told once,
    /// when it has taken long; one that asks for no effects, or was not played, never.
    #[test]
    fn a_building_that_does_not_end_is_told_once_of_each_picture_it_keeps_plain() {
        let mut h = host(&["D"]);
        let (version, effects) = (LINK_VERSION, true);
        send(&mut h, ToStage::Hello { version, effects });
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        clock(&mut h, 0);
        for (picture, seen) in [(1, true), (2, false), (3, true)] {
            load_look(
                &mut h,
                picture,
                if seen {
                    look(&[(1, "invert")])
                } else {
                    look(&[])
                },
            );
        }
        play(&mut h, 1, 0);
        play(&mut h, 2, 0);
        clock(&mut h, 100);
        let start = h.epoch;
        let told = |h: &mut Host<Fake>, after| {
            let mut out = Vec::new();
            h.take_effects(start + after, &mut out);
            (out.into_iter())
                .map(|m| match m {
                    FromStage::EffectsStatus { picture, state, .. } => (picture, state),
                    other => panic!("{other:?}"),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(told(&mut h, std::time::Duration::ZERO), []);
        assert_eq!(told(&mut h, BUILD_LATE / 2), []);
        let of = |p| (Some(p), EffectsState::Unavailable);
        assert_eq!(told(&mut h, BUILD_LATE), [of(1)]);
        assert_eq!(told(&mut h, BUILD_LATE * 2), []);
        play(&mut h, 3, 100);
        assert_eq!(told(&mut h, BUILD_LATE * 2), [of(3)]);
        assert_eq!(drawn(&mut h, 1).len(), 3, "all shown");
        h.platform.effects = vec![(None, Ok(()))];
        load_look(&mut h, 4, look(&[(1, "invert")]));
        play(&mut h, 4, 100);
        let end = (None, EffectsState::Drawn);
        assert_eq!(told(&mut h, BUILD_LATE * 3), [end]);
        assert_eq!(told(&mut h, BUILD_LATE * 4), []);
    }

    /// [`frames`] for a second.
    fn a_second(h: &mut Host<Fake>, at: &mut Instant, share: f64) -> Vec<u64> {
        frames(h, at, share, 60)
    }

    /// Draws so many frames from `at` on that need `share` of the graphics card on each display:
    /// the pictures it tells of meanwhile.
    fn frames(h: &mut Host<Fake>, at: &mut Instant, share: f64, count: u32) -> Vec<u64> {
        let (frame, mut out) = (1.0 / 60.0, Vec::new());
        for _ in 0..count {
            let start = at.duration_since(h.epoch).as_secs_f64() + 1.0;
            let draw = |d: &Display| crate::load::DrawTime {
                target: target_key(&d.id),
                age: std::time::Duration::from_secs_f64(frame),
                start,
                end: start + share * frame,
            };
            // One after the other on the card.
            let done = (h.displays.iter().map(draw).enumerate())
                .map(|(n, d)| crate::load::DrawTime {
                    start: d.start + n as f64 * share * frame,
                    end: d.end + n as f64 * share * frame,
                    ..d
                })
                .collect();
            h.platform.card = CardTimes {
                done,
                waiting: Vec::new(),
            };
            *at += std::time::Duration::from_secs_f64(frame);
            let clock = h.now();
            h.relieve(*at, clock, &mut out);
        }
        (out.into_iter())
            .map(|m| match m {
                FromStage::EffectsStatus {
                    picture: Some(p),
                    state: EffectsState::Overloaded,
                    reason: None,
                } => p,
                other => panic!("{other:?}"),
            })
            .collect()
    }

    /// Stages 1 and 2 on displays of their own, on one graphics card, with cues of these looks
    /// on stage 1 that play, what draws effects being built.
    fn on_one_card(looks: &[PictureLook]) -> Host<Fake> {
        let mut h = greeted(&["D1", "D2"]);
        let on = |n: u8, d| {
            let mut s = stage(n, Some(d), true);
            s.out.stack = u32::from(n);
            s
        };
        send(&mut h, stages_msg(vec![on(1, "D1"), on(2, "D2")]));
        clock(&mut h, 0);
        for (picture, look) in (1..).zip(looks) {
            load_look(&mut h, picture, look.clone());
            play(&mut h, picture, picture);
        }
        clock(&mut h, 100);
        h.platform.effects = vec![(None, Ok(()))];
        h.step(None, &mut Vec::new());
        h
    }

    /// Two cues share a graphics card that two displays are too much for: the lowest goes without
    /// its effects first, told once, and stays so to the end of its run however fast the card is
    /// then and whatever is edited; it plays on where it was. Played again it has them.
    #[test]
    fn a_card_that_cannot_keep_up_takes_the_lowest_cues_effects_for_its_run() {
        let blurred = || {
            let mut look = look(&[(1, "blur"), (2, "key")]);
            let id = EffectId(uuid::Uuid::from_u128(1));
            (look.picture_effects).set_number(id, EffectKind::Blur, "radius", 20.0);
            look
        };
        let mut h = on_one_card(&[blurred(), blurred()]);
        let mut at = h.epoch;
        let whole = Chain::from(&blurred());
        assert!(whole.has_areas());
        assert_eq!(a_second(&mut h, &mut at, 0.4), [0u64; 0]);
        let before = drawn(&mut h, 1);
        // Too much on both together, not on either; without one blur it is enough.
        assert_eq!(frames(&mut h, &mut at, 0.6, 20), [1]);
        assert_eq!(a_second(&mut h, &mut at, 0.4), [0u64; 0]);
        let after = drawn(&mut h, 1);
        let looks = |on: &[CuePicture]| on.iter().map(|c| c.look).collect::<Vec<_>>();
        assert_eq!(looks(&after), [whole.shed(Shed::Areas), whole]);
        let still = |c: &CuePicture| CuePicture {
            look: Chain::default(),
            ..*c
        };
        assert_eq!(
            before.iter().map(still).collect::<Vec<_>>(),
            after.iter().map(still).collect::<Vec<_>>()
        );
        send(
            &mut h,
            ToStage::Geometry {
                picture: 1,
                geometry: VideoGeometry::default(),
                look: blurred(),
            },
        );
        assert_eq!(a_second(&mut h, &mut at, 0.1), [0u64; 0]);
        assert_eq!(looks(&drawn(&mut h, 1))[0], whole.shed(Shed::Areas));
        // Its next run, and one that a stage host before this one said it of.
        load_look(&mut h, 1, blurred());
        play(&mut h, 1, 100);
        assert_eq!(looks(&drawn(&mut h, 1))[1], whole);
        let mut again = loaded(3, blurred());
        if let ToStage::Load { shed, .. } = &mut again {
            *shed = true;
        }
        send(&mut h, again);
        play(&mut h, 3, 100);
        assert_eq!(looks(&drawn(&mut h, 1))[2], whole.shed(Shed::Areas));
        // Far too much: the other two go together, and only they are told.
        assert_eq!(a_second(&mut h, &mut at, 2.0), [2, 1]);
        assert_eq!(a_second(&mut h, &mut at, 2.0), [0u64; 0]);
    }

    /// Draws display D1 for `seconds` from `from` on, each draw needing `needs` of the card.
    /// `asked` hears that it cannot keep up with auditions, and does what the engine would.
    /// Returns when what was said: that, or as `Err` the picture that lost effects.
    fn beside_the_show(
        h: &mut Host<Fake>,
        (from, seconds): (f64, f64),
        needs: impl Fn(&Host<Fake>) -> f64,
        mut asked: impl FnMut(&mut Host<Fake>, Crowd),
    ) -> Vec<(f64, Result<Crowd, u64>)> {
        let frame = 1.0 / 60.0;
        let (epoch, mut said) = (h.epoch, Vec::new());
        for n in 1..=(seconds / frame) as u32 {
            let at = f64::from(n) * frame;
            let start = from + at + 1.0;
            h.platform.card = CardTimes {
                done: vec![crate::load::DrawTime {
                    target: target_key("D1"),
                    age: std::time::Duration::from_secs_f64(frame),
                    start,
                    end: start + needs(h) * frame,
                }],
                waiting: Vec::new(),
            };
            let (clock, mut out) = (h.now(), Vec::new());
            let now = epoch + std::time::Duration::from_secs_f64(from + at);
            h.relieve(now, clock, &mut out);
            for message in out {
                said.push((
                    at,
                    match message {
                        FromStage::Crowded { crowd } => {
                            asked(h, crowd);
                            Ok(crowd)
                        }
                        FromStage::EffectsStatus {
                            picture: Some(p), ..
                        } => Err(p),
                        other => panic!("{other:?}"),
                    },
                ));
            }
        }
        said
    }

    /// Display D1 has shown nothing new for so many milliseconds as a scene begins.
    fn skips_since(h: &mut Host<Fake>, ms: u64) {
        let began = h.epoch.checked_sub(std::time::Duration::from_millis(ms));
        h.skipping
            .insert("D1".into(), began.expect("an earlier instant"));
    }

    fn a_blur() -> PictureLook {
        let mut look = look(&[(1, "blur")]);
        let id = EffectId(uuid::Uuid::from_u128(1));
        (look.picture_effects).set_number(id, EffectKind::Blur, "radius", 20.0);
        look
    }

    fn blurred_show() -> Host<Fake> {
        on_one_card(&[a_blur()])
    }

    /// Whether picture `n` is up with its blur.
    fn has_blur(h: &Host<Fake>, n: u64) -> bool {
        (h.pics.get(&n)).is_some_and(|p| p.chain.shed(p.shed).has_areas())
    }

    /// An audition in a window of the other stage host takes the card past its limit beside a cue
    /// of the show with a blur, which needs 60 % of it: the show keeps the blur whatever the
    /// audition does, and the engine has ended that about as soon as the blur went before.
    #[test]
    fn an_audition_in_a_window_too_much_for_the_card_costs_the_show_nothing() {
        let mut h = blurred_show();
        assert_eq!(beside_the_show(&mut h, (0.0, 1.0), |_| 0.6, |_, _| ()), []);
        send(&mut h, ToStage::Auditions { beside: true });
        let needs = |h: &Host<Fake>| if h.beside { 0.95 } else { 0.6 };
        let end = |h: &mut Host<Fake>, crowd| {
            if crowd == Crowd::Long {
                send(h, ToStage::Auditions { beside: false });
            }
        };
        let said = beside_the_show(&mut h, (1.0, 3.0), needs, end);
        let steps: Vec<_> = said.iter().map(|(_, s)| *s).collect();
        assert_eq!(
            steps,
            [Ok(Crowd::Short), Ok(Crowd::Short), Ok(Crowd::Long)],
            "{said:?}"
        );
        assert!(said[2].0 < 0.28, "{said:?}");
        assert!(has_blur(&h, 1));
        // The next one is told of again, from the first step on.
        send(&mut h, ToStage::Auditions { beside: true });
        assert_eq!(beside_the_show(&mut h, (4.0, 3.0), needs, end).len(), 3);
        assert!(has_blur(&h, 1));
    }

    /// The same of an audition on the show's own stage: its blur goes, which is enough; or it ends.
    #[test]
    fn an_audition_on_the_shows_stage_too_much_for_the_card_costs_the_show_nothing() {
        for enough in [true, false] {
            let mut h = blurred_show();
            let mut tried = loaded(7, a_blur());
            if let ToStage::Load { guest, .. } = &mut tried {
                *guest = true;
            }
            send(&mut h, tried);
            play(&mut h, 7, 100);
            assert!(has_blur(&h, 7));
            let needs = |h: &Host<Fake>| match h.pics.contains_key(&7) {
                true if has_blur(h, 7) || !enough => 1.2,
                _ => 0.6,
            };
            let mut asks = 0;
            let give_way = |h: &mut Host<Fake>, crowd| {
                asks += 1;
                if asks == 1 {
                    send(h, ToStage::ShedEffects { picture: 7 });
                    assert!(!has_blur(h, 7) && has_blur(h, 1));
                } else if crowd == Crowd::Long {
                    send(h, ToStage::Unload { picture: 7 });
                }
            };
            let said = beside_the_show(&mut h, (0.0, 4.0), needs, give_way);
            assert!(said.iter().all(|(_, s)| s.is_ok()), "{said:?}");
            assert_eq!(said.len(), if enough { 1 } else { 3 }, "{said:?}");
            assert_eq!(h.pics.contains_key(&7), enough);
            assert!(has_blur(&h, 1));
        }
    }

    /// Too much for the card without them too: once the auditions are over the show loses what it
    /// always did, measured afresh. One that starts then costs it nothing more.
    #[test]
    fn a_show_too_heavy_by_itself_loses_effects_only_with_no_audition_left() {
        let mut h = on_one_card(&[a_blur(), a_blur()]);
        send(&mut h, ToStage::Auditions { beside: true });
        let blurs = |h: &Host<Fake>| [1, 2].map(|n| has_blur(h, n));
        let needs = |h: &Host<Fake>| {
            let of_show = if blurs(h) == [true; 2] { 1.0 } else { 0.6 };
            of_show + if h.beside { 0.4 } else { 0.0 }
        };
        let end = |h: &mut Host<Fake>, crowd| {
            assert!(blurs(h)[1]);
            if crowd == Crowd::Long {
                send(h, ToStage::Auditions { beside: false });
            }
        };
        let said = beside_the_show(&mut h, (0.0, 3.0), needs, end);
        assert_eq!(said.len(), 4, "{said:?}");
        let (over, shed) = (said[2], said[3]);
        assert_eq!((over.1, shed.1), (Ok(Crowd::Long), Err(1)));
        assert!((0.25..0.4).contains(&(shed.0 - over.0)), "{said:?}");
        send(&mut h, ToStage::Auditions { beside: true });
        let said = beside_the_show(&mut h, (3.0, 3.0), needs, end);
        assert!(said.iter().all(|(_, s)| s.is_ok()), "{said:?}");
        assert_eq!(blurs(&h), [false, true]);
    }

    /// A display that shows nothing new for a second is said at once; with an engine that does
    /// nothing and no draw finished for another second it does not fail: the show's effects go, as without auditions.
    #[test]
    fn auditions_that_do_not_end_never_fail_a_display() {
        let ms = std::time::Duration::from_millis;
        let mut h = blurred_show();
        send(&mut h, ToStage::Auditions { beside: true });
        h.platform.skip = true;
        h.step(None, &mut Vec::new());
        let later = |h: &mut Host<Fake>, by| {
            for began in h.skipping.values_mut() {
                *began = began.checked_sub(ms(by)).expect("an earlier instant");
            }
            h.platform.card.waiting = vec![(target_key("D1"), ms(2000))];
            let mut out = Vec::new();
            h.step(None, &mut out);
            out
        };
        let crowd = Crowd::Starved;
        assert_eq!(later(&mut h, 1100), [FromStage::Crowded { crowd }]);
        assert!(has_blur(&h, 1));
        assert_eq!(later(&mut h, 500), []);
        assert_eq!(later(&mut h, 600).len(), 1);
        assert!(!has_blur(&h, 1) && h.starved.is_empty());
    }

    /// An engine that ends none however often it is asked keeps the show waiting for less than a
    /// second: its effects then go as without auditions, so its frames come again.
    #[test]
    fn a_show_waits_for_auditions_that_do_not_end_only_so_long() {
        let mut h = blurred_show();
        send(&mut h, ToStage::Auditions { beside: true });
        let said = beside_the_show(&mut h, (0.0, 3.0), |_| 1.6, |_, _| ());
        let shed = said.iter().find(|(_, s)| *s == Err(1));
        assert!(shed.is_some_and(|(at, _)| *at < 0.8), "{said:?}");
    }

    /// An audition that follows another before a frame is drawn is asked from the first step on,
    /// whatever the last was asked, and the show loses nothing for it; in a window and on the
    /// show's stage.
    #[test]
    fn a_new_audition_is_asked_afresh_though_no_frame_was_drawn_between() {
        for window in [true, false] {
            let mut h = blurred_show();
            let begin = |h: &mut Host<Fake>, n: u64| {
                if window {
                    return drop(send(h, ToStage::Auditions { beside: true }));
                }
                let mut tried = loaded(n, look(&[]));
                if let ToStage::Load { guest, .. } = &mut tried {
                    *guest = true;
                }
                send(h, tried);
                play(h, n, 100);
            };
            let end = |h: &mut Host<Fake>, n| {
                let gone = match window {
                    true => ToStage::Auditions { beside: false },
                    false => ToStage::Unload { picture: n },
                };
                send(h, gone);
            };
            begin(&mut h, 7);
            // The first starves the display, and ends for it.
            skips_since(&mut h, 900);
            let mut over = false;
            let starve = |h: &mut Host<Fake>, crowd| {
                if crowd == Crowd::Starved && !std::mem::replace(&mut over, true) {
                    end(h, 7);
                    begin(h, 8);
                    h.skipping.clear();
                }
            };
            let said = beside_the_show(&mut h, (0.0, 0.2), |_| 0.95, starve);
            assert_eq!(said.last().unwrap().1, Ok(Crowd::Starved), "{said:?}");
            let needs = |h: &Host<Fake>| match h.beside || h.pics.contains_key(&8) {
                true => 0.95,
                false => 0.6,
            };
            let ends = |h: &mut Host<Fake>, crowd| {
                if crowd == Crowd::Long {
                    end(h, 8);
                }
            };
            let said = beside_the_show(&mut h, (0.2, 2.0), needs, ends);
            let steps: Vec<_> = said.iter().map(|(_, s)| *s).collect();
            let short = Ok(Crowd::Short);
            assert_eq!(steps, [short, short, Ok(Crowd::Long)], "{window}");
            assert!(has_blur(&h, 1));
        }
    }

    /// However often auditions are asked to give way, a display that shows nothing new meanwhile is
    /// said after a second.
    #[test]
    fn asking_auditions_to_give_way_hides_no_starved_display() {
        let mut h = blurred_show();
        send(&mut h, ToStage::Auditions { beside: true });
        skips_since(&mut h, 900);
        let said = beside_the_show(&mut h, (0.0, 0.2), |_| 0.95, |_, _| ());
        let steps: Vec<_> = said.iter().map(|(_, s)| *s).collect();
        assert_eq!(steps, [Ok(Crowd::Short), Ok(Crowd::Starved)], "{said:?}");
    }

    /// Told to, monitor windows are drawn ten times a second at most, and what changed meanwhile
    /// is drawn with the next.
    #[test]
    fn slow_monitor_windows_are_drawn_ten_times_a_second() {
        let mut h = greeted(&[]);
        let title = |h: &Host<Fake>| h.platform.monitors[&id(1)].0.clone();
        let named = |name: &str| {
            let mut s = watched(1, None);
            s.out.monitor = Some(name.to_owned());
            stages_msg(vec![s])
        };
        send(&mut h, named("one"));
        send(&mut h, ToStage::MonitorRate { slow: true });
        // Just now, as of whatever time it is.
        h.monitors_drawn = Some(h.epoch + std::time::Duration::from_secs(3600));
        send(&mut h, named("two"));
        assert_eq!(title(&h), "one");
        assert!(h.redraw_due);
        h.monitors_drawn = None;
        h.step(None, &mut Vec::new());
        assert_eq!(title(&h), "two");
        send(&mut h, ToStage::MonitorRate { slow: false });
        send(&mut h, named("three"));
        assert_eq!(title(&h), "three");
    }

    /// Of two displays the second sleeps (it takes no frame, its draws are done): neither a slow
    /// frame of the first, nor the time its own last frames took, is a card that cannot keep up.
    #[test]
    fn a_sleeping_display_takes_no_effects_with_it() {
        let mut heavy = look(&[(1, "blur")]);
        let id = EffectId(uuid::Uuid::from_u128(1));
        (heavy.picture_effects).set_number(id, EffectKind::Blur, "radius", 20.0);
        for (what, first, second) in [
            ("shed by one slow frame", 0.12, 0.004),
            ("shed with an idle card", 0.004, 0.12),
        ] {
            let mut h = on_one_card(&[heavy.clone()]);
            let mut at = h.epoch;
            assert_eq!(a_second(&mut h, &mut at, 0.2), [0u64; 0]);
            let draw = |d: &str, start, took| crate::load::DrawTime {
                target: target_key(d),
                age: std::time::Duration::from_millis(150),
                start,
                end: start + took,
            };
            h.platform.card.done = vec![draw("D1", 50.0, first), draw("D2", 51.0, second)];
            let (clock, mut out) = (h.now(), Vec::new());
            h.relieve(at, clock, &mut out);
            h.skipping.insert("D2".into(), at);
            for _ in 0..4 {
                at += std::time::Duration::from_millis(500);
                h.relieve(at, clock, &mut out);
            }
            assert_eq!(out, [], "{what}");
        }
    }

    /// What no effect costs, or what is not seen, is not left out.
    #[test]
    fn effects_that_cost_nothing_are_not_taken() {
        let mut faded = on_one_card(&[look(&[(1, "invert")])]);
        let mut at = faded.epoch;
        if let Some(p) = faded.pics.get_mut(&1) {
            p.geometry.opacity = 0.0;
        }
        assert_eq!(a_second(&mut faded, &mut at, 2.0), [0u64; 0]);
        let mut unbuilt = on_one_card(&[look(&[(1, "invert")])]);
        unbuilt.effects_told = None;
        assert_eq!(a_second(&mut unbuilt, &mut at, 2.0), [0u64; 0]);
        let mut keyed = on_one_card(&[look(&[(1, "key")]), look(&[])]);
        assert_eq!(a_second(&mut keyed, &mut at, 2.0), [0u64; 0]);
    }

    /// A display that can show nothing new for the weight of its cues' effects never fails for
    /// that: they are gone after a second, and it has its whole limit again to come back.
    #[test]
    fn heavy_effects_go_before_their_display_fails() {
        let mut heavy = look(&[(1, "invert")]);
        heavy.blend_mode = openlab_core::BlendMode::Add;
        let mut h = on_one_card(&[heavy]);
        let ms = std::time::Duration::from_millis;
        h.platform.skip = true;
        h.step(None, &mut Vec::new());
        // So much later, the card busy with one draw for `busy`.
        let later = |h: &mut Host<Fake>, by, busy: Option<u64>| {
            for began in h.skipping.values_mut() {
                *began = began.checked_sub(ms(by)).expect("an earlier instant");
            }
            h.platform.card.waiting = Vec::from_iter(busy.map(|age| (target_key("D1"), ms(age))));
            let mut out = Vec::new();
            h.step(None, &mut out);
            out
        };
        assert_eq!(later(&mut h, 500, Some(500)), []);
        // Not the card's doing.
        assert_eq!(later(&mut h, 1000, None), []);
        let told = FromStage::EffectsStatus {
            picture: Some(1),
            state: EffectsState::Overloaded,
            reason: None,
        };
        assert_eq!(later(&mut h, 1000, Some(2500)), [told]);
        let left = drawn(&mut h, 1)[0].look;
        assert_eq!(left, Chain::from(&look(&[(1, "invert")])), "it darkens");
        assert_eq!(later(&mut h, 2000, Some(4500)), []);
        assert_eq!(h.skipping.len(), 2, "both up yet");
        h.platform.skip = false;
        h.step(None, &mut Vec::new());
        assert!(h.skipping.is_empty() && h.starved.is_empty());
    }

    /// Effects of these ids and kinds, switched on, at their defaults.
    fn look(effects: &[(u128, &str)]) -> PictureLook {
        let list: Vec<_> = (effects.iter())
            .map(|(id, kind)| {
                let id = uuid::Uuid::from_u128(*id);
                serde_json::json!({ "id": id, "kind": kind, "on": true, "params": {} })
            })
            .collect();
        serde_json::from_value(serde_json::json!({ "picture_effects": list })).unwrap()
    }

    fn load_look(h: &mut Host<Fake>, picture: u64, look: PictureLook) {
        send(h, loaded(picture, look));
    }

    fn loaded(picture: u64, look: PictureLook) -> ToStage {
        ToStage::Load {
            look,
            picture,
            stage: id(1),
            file: "clip.mov".into(),
            still: false,
            offset: 0.0,
            geometry: VideoGeometry::default(),
            text: None,
            guest: false,
            shed: false,
        }
    }

    /// `look` with one of its numbers at `value`, as it is drawn.
    fn at(look: &PictureLook, effect: u128, kind: EffectKind, key: &str, value: f64) -> Chain {
        let mut look = look.clone();
        let effect = EffectId(uuid::Uuid::from_u128(effect));
        (look.picture_effects).set_number(effect, kind, key, value);
        Chain::from(&look)
    }

    fn effect_ramp(
        effect: u128,
        (kind, param): (EffectKind, &str),
        (from, to): (f64, f64),
        (at, frames): (u64, u64),
    ) -> ToStage {
        ToStage::EffectRamp {
            picture: 1,
            effect: EffectId(uuid::Uuid::from_u128(effect)),
            kind,
            param: param.to_owned(),
            ramp: PictureRamp {
                frames,
                from,
                ..PictureRamp::held(to, at)
            },
        }
    }

    const STOPS: (EffectKind, &str) = (EffectKind::Exposure, "stops");

    /// A Fade cue's ramp of an effect's number is drawn over the cue's own, by the clock as one
    /// of opacity is: through a pause, a resume and a seek. One dated ahead takes over on its
    /// sample. One that names no number of the picture's own effects moves nothing.
    #[test]
    fn an_effects_ramp_moves_its_number_by_the_clock() {
        let mut h = host(&["D"]);
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        clock(&mut h, 0);
        let own = look(&[(1, "exposure"), (2, "tint")]);
        load_look(&mut h, 1, own.clone());
        play(&mut h, 1, 0);
        let bad = [
            effect_ramp(9, STOPS, (4.0, 4.0), (0, 0)),
            effect_ramp(2, STOPS, (4.0, 4.0), (0, 0)),
            effect_ramp(1, (EffectKind::Gamma, "power"), (4.0, 4.0), (0, 0)),
            effect_ramp(1, (EffectKind::Exposure, "power"), (4.0, 4.0), (0, 0)),
            effect_ramp(2, (EffectKind::Tint, "mode"), (1.0, 1.0), (0, 0)),
            effect_ramp(1, (EffectKind::Eq, "band_1.freq"), (4.0, 4.0), (0, 0)),
        ];
        for ramp in bad {
            send(&mut h, ramp);
        }
        assert_eq!(drawn(&mut h, 1)[0].look, Chain::from(&own));
        assert!(h.pics.values().all(|p| p.effect_ramps.is_empty()));

        send(&mut h, effect_ramp(1, STOPS, (0.0, 4.0), (1000, 2000)));
        send(
            &mut h,
            ramp_msg(1, PictureParam::Opacity, 1.0, 0.0, 1000, 2000),
        );
        let both = |h: &mut Host<Fake>, sample: u64, part: f64| {
            clock(h, sample);
            let cue = drawn(h, 1)[0];
            let want = at(&own, 1, EffectKind::Exposure, "stops", 4.0 * part);
            assert_eq!(cue.look, want, "sample {sample}");
            assert_eq!(cue.geometry.opacity, 1.0 - part, "sample {sample}");
        };
        both(&mut h, 500, 0.0);
        both(&mut h, 1500, 0.25);
        let (offset, action) = (1.5, 1.5);
        let pause = ToStage::Pause {
            picture: 1,
            at: 1500,
            offset,
            action,
        };
        send(&mut h, pause);
        both(&mut h, 2000, 0.5);
        send(&mut h, plain_play(1, 2000, 40.0));
        both(&mut h, 2500, 0.75);
        both(&mut h, 9000, 1.0);

        // Dated ahead: the one in force goes on until its sample.
        send(&mut h, effect_ramp(1, STOPS, (-2.0, -2.0), (9500, 0)));
        both(&mut h, 9400, 1.0);
        clock(&mut h, 9500);
        let after = at(&own, 1, EffectKind::Exposure, "stops", -2.0);
        assert_eq!(drawn(&mut h, 1)[0].look, after);
        // A flood of them holds no more than a few; a value past the range stops at its end.
        for n in 0..100 {
            send(&mut h, effect_ramp(1, STOPS, (99.0, 99.0), (10_000 + n, 0)));
        }
        let kept: Vec<usize> = (h.pics[&1].effect_ramps.values()).map(Vec::len).collect();
        assert_eq!(kept, [MAX_RAMPS]);
        clock(&mut h, 20_000);
        let most = at(&own, 1, EffectKind::Exposure, "stops", 8.0);
        assert_eq!(drawn(&mut h, 1)[0].look, most);
    }

    /// An edit of the numbers or switches keeps the ramps of a picture's effects running over
    /// them; another list (an effect more, less, of another kind, moved or in another's place)
    /// ends them, and only them.
    #[test]
    fn a_picture_keeps_its_effects_ramps_only_while_it_has_the_same_effects() {
        let own = look(&[(1, "exposure"), (2, "gamma")]);
        let mut switched = own.clone();
        let gamma = EffectId(uuid::Uuid::from_u128(2));
        (switched.picture_effects).set_number(gamma, EffectKind::Gamma, "power", 3.0);
        switched.blend_mode = openlab_core::BlendMode::Screen;
        let others = [
            look(&[(1, "exposure")]),
            look(&[(1, "exposure"), (2, "gamma"), (3, "invert")]),
            look(&[(2, "gamma"), (1, "exposure")]),
            look(&[(1, "exposure"), (3, "gamma")]),
            look(&[(1, "exposure"), (2, "invert")]),
        ];
        let kept = (switched.clone(), true);
        for (edited, keeps) in [kept].into_iter().chain(others.map(|l| (l, false))) {
            let mut h = host(&["D"]);
            send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
            clock(&mut h, 0);
            load_look(&mut h, 1, own.clone());
            play(&mut h, 1, 0);
            send(&mut h, effect_ramp(1, STOPS, (3.0, 3.0), (0, 0)));
            send(&mut h, ramp_msg(1, PictureParam::Opacity, 0.5, 0.5, 0, 0));
            clock(&mut h, 100);
            let geometry = VideoGeometry::default();
            let look = edited.clone();
            send(
                &mut h,
                ToStage::Geometry {
                    picture: 1,
                    geometry,
                    look,
                },
            );
            let cue = drawn(&mut h, 1)[0];
            let want = if keeps {
                at(&edited, 1, EffectKind::Exposure, "stops", 3.0)
            } else {
                Chain::from(&edited)
            };
            assert_eq!(cue.look, want, "{edited:?}");
            assert_eq!(cue.geometry.opacity, 0.5, "{edited:?}");
        }
    }

    /// The blend mode and effects a picture was opened with, and those an edit gives it, are
    /// what its stage draws.
    #[test]
    fn a_pictures_look_and_its_edits_reach_its_stage() {
        use openlab_core::PictureLook;
        let mut h = host(&["D"]);
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        let look = |mode| PictureLook {
            blend_mode: mode,
            ..Default::default()
        };
        let (multiply, screen) = (
            look(openlab_core::BlendMode::Multiply),
            look(openlab_core::BlendMode::Screen),
        );
        send(
            &mut h,
            ToStage::Load {
                look: multiply.clone(),
                picture: 1,
                stage: id(1),
                file: "clip.mov".into(),
                still: false,
                offset: 0.0,
                geometry: VideoGeometry::default(),
                text: None,
                guest: false,
                shed: false,
            },
        );
        play(&mut h, 1, 0);
        clock(&mut h, 100);
        let drawn = |h: &mut Host<Fake>| drawn(h, 1)[0].look;
        assert_eq!(drawn(&mut h), Chain::from(&multiply));
        send(
            &mut h,
            ToStage::Geometry {
                look: screen.clone(),
                picture: 1,
                geometry: VideoGeometry::default(),
            },
        );
        assert_eq!(drawn(&mut h), Chain::from(&screen));
        assert_ne!(Chain::from(&multiply), Chain::from(&screen));
    }

    /// A geometry change reaches the picture as it plays: its position in the file runs on.
    #[test]
    fn a_geometry_change_keeps_the_picture_running() {
        let mut h = host(&["D"]);
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        clock(&mut h, 0);
        load(&mut h, 1, 1);
        play(&mut h, 1, 0);
        clock(&mut h, 500);
        let g = VideoGeometry {
            opacity: 0.5,
            fill_stage: false,
            ..VideoGeometry::default()
        };
        send(
            &mut h,
            ToStage::Geometry {
                look: Default::default(),
                picture: 1,
                geometry: g,
            },
        );
        clock(&mut h, 1000);
        let now = h.now();
        let drawn = h.cues_on(id(1), now);
        assert_eq!(drawn.len(), 1);
        assert_eq!(drawn[0].geometry, g);
        assert_eq!(drawn[0].position, 1.0);
    }

    fn ramp_msg(
        picture: u64,
        param: PictureParam,
        from: f64,
        to: f64,
        at: u64,
        frames: u64,
    ) -> ToStage {
        ToStage::Ramp {
            picture,
            param,
            ramp: PictureRamp {
                from,
                to,
                at,
                frames,
                curve: openlab_core::RampCurve::from(openlab_core::FadeCurve::Linear),
                turn: None,
                path: None,
            },
        }
    }

    /// A Fade's turn (VID-05): the picture's orientation is the turn's base turned by the
    /// ramp's angle about the turn's axis, from its own sample; a turn dated ahead keeps the one
    /// in force drawn until then.
    #[test]
    fn a_turn_ramp_turns_the_picture_about_its_axis_from_its_base() {
        use openlab_core::{Axis, Orientation, Turn};
        let mut h = host(&["D"]);
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        clock(&mut h, 0);
        load(&mut h, 1, 1);
        play(&mut h, 1, 0);
        let base = Orientation::about_axis(Axis::X, 30.0);
        let turn = |base, axis| {
            let mut m = ramp_msg(1, PictureParam::Rotation, 0.0, 180.0, 1000, 2000);
            if let ToStage::Ramp { ramp, .. } = &mut m {
                ramp.turn = Some(Turn { base, axis });
            }
            m
        };
        send(&mut h, turn(base, Axis::Y.vector()));
        let drawn = |h: &mut Host<Fake>| drawn(h, 1)[0];
        clock(&mut h, 500);
        assert!(
            drawn(&mut h).geometry.orientation.near(base, 1e-9),
            "its base before"
        );
        clock(&mut h, 2000);
        let want = base.then(Orientation::about_axis(Axis::Y, 90.0));
        assert!(drawn(&mut h).geometry.orientation.near(want, 1e-9));
        // A new turn dated ahead: the first still turns until its sample.
        send(&mut h, turn(Orientation::UPRIGHT, Axis::Z.vector()));
        clock(&mut h, 9000);
        assert!(
            drawn(&mut h)
                .geometry
                .orientation
                .near(Orientation::about_axis(Axis::Z, 180.0), 1e-9)
        );
    }

    /// A Fade cue's ramp (VID-05) is drawn over the picture's own geometry along its curve from
    /// its sample; the other values stay the picture's own, an edit of its geometry included.
    #[test]
    fn a_ramp_moves_one_value_of_a_playing_picture_along_its_curve() {
        let mut h = host(&["D"]);
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        clock(&mut h, 0);
        load(&mut h, 1, 1);
        play(&mut h, 1, 0);
        send(
            &mut h,
            ramp_msg(1, PictureParam::Opacity, 1.0, 0.0, 1000, 2000),
        );
        let drawn = |h: &mut Host<Fake>| drawn(h, 1)[0];
        clock(&mut h, 500);
        assert_eq!(drawn(&mut h).geometry.opacity, 1.0, "not before its sample");
        clock(&mut h, 2000);
        let d = drawn(&mut h);
        assert_eq!(d.geometry.opacity, 0.5);
        assert_eq!(d.position, 2.0, "the movie runs on");
        // An edit of another value is drawn; the faded one keeps its ramp.
        send(
            &mut h,
            ToStage::Geometry {
                look: Default::default(),
                picture: 1,
                geometry: VideoGeometry {
                    opacity: 0.9,
                    orientation: openlab_core::Orientation::about_axis(openlab_core::Axis::Z, 30.0),
                    fill_stage: false,
                    ..VideoGeometry::default()
                },
            },
        );
        clock(&mut h, 2500);
        let d = drawn(&mut h);
        assert_eq!(d.geometry.opacity, 0.25);
        assert_eq!(
            d.geometry.orientation,
            openlab_core::Orientation::about_axis(openlab_core::Axis::Z, 30.0)
        );
        clock(&mut h, 9000);
        assert_eq!(drawn(&mut h).geometry.opacity, 0.0, "held at its end");
        // An unknown picture's ramp is ignored.
        send(&mut h, ramp_msg(99, PictureParam::Opacity, 1.0, 0.0, 0, 0));
    }

    /// A playlist's crossfade multiplies whatever else its opacity does: from before its first play,
    /// each `cross` from its own sample on, a Fade cue's ramp and a stop beside it.
    #[test]
    fn a_crossfade_multiplies_what_else_a_pictures_opacity_does() {
        let mut h = host(&["D"]);
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        clock(&mut h, 0);
        load(&mut h, 1, 1);
        let ramp = |from, to, at, frames| PictureRamp {
            from,
            frames,
            ..PictureRamp::held(to, at)
        };
        let cross = |at, rise, fall| ToStage::Cross {
            picture: 1,
            at,
            rise: Box::new(rise),
            fall: Box::new(fall),
        };
        let full = PictureRamp::held(1.0, 0);
        send(
            &mut h,
            cross(1000, ramp(0.0, 1.0, 1000, 2000), full.clone()),
        );
        play(&mut h, 1, 1000);
        send(
            &mut h,
            ramp_msg(1, PictureParam::Opacity, 1.0, 0.0, 1000, 4000),
        );
        let opacity = |h: &mut Host<Fake>, at| {
            clock(h, at);
            let d = drawn(h, 1)[0];
            (d.opacity, d.geometry.opacity)
        };
        assert_eq!(opacity(&mut h, 1000), (0.0, 1.0), "its first frame");
        assert_eq!(opacity(&mut h, 2000), (0.5, 0.75));
        // Cut short and falling from sample 2500: until then it rises on.
        let held = PictureRamp::held(0.75, 2500);
        send(&mut h, cross(2500, held, ramp(1.0, 0.0, 2500, 1000)));
        assert_eq!(opacity(&mut h, 2400).0, 0.7);
        assert_eq!(opacity(&mut h, 3000).0, 0.375);
        // Its stop fades what is left, and it goes with that.
        send(
            &mut h,
            ToStage::Stop {
                picture: 1,
                at: 3000,
                fade: 1000,
                cut: None,
            },
        );
        assert_eq!(opacity(&mut h, 3250), (0.75 * 0.25 * 0.75, 0.4375));
        clock(&mut h, 4000);
        h.redraw(&mut Vec::new());
        assert!(!h.playing());
        // One of an unknown picture is ignored; a burst dated ahead keeps a bounded list.
        send(&mut h, cross(0, full.clone(), full.clone()));
        load(&mut h, 1, 1);
        for n in 0..100 {
            send(&mut h, cross(10_000 + n, full.clone(), full.clone()));
        }
        assert_eq!(h.pics[&1].crosses.len(), MAX_RAMPS);
    }

    /// A later ramp dated ahead of the clock (a takeover inside the lookahead) leaves the one in
    /// force drawn until its own sample, so the picture never jumps ahead.
    #[test]
    fn a_ramp_dated_ahead_takes_over_only_from_its_sample() {
        let mut h = host(&["D"]);
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        clock(&mut h, 0);
        load(&mut h, 1, 1);
        play(&mut h, 1, 0);
        send(
            &mut h,
            ramp_msg(1, PictureParam::TranslationX, 0.0, 400.0, 0, 4000),
        );
        clock(&mut h, 1000);
        send(
            &mut h,
            ramp_msg(1, PictureParam::TranslationX, 150.0, -100.0, 1500, 1000),
        );
        clock(&mut h, 1200);
        assert_eq!(drawn(&mut h, 1)[0].geometry.translation.x, 120.0);
        clock(&mut h, 2000);
        assert_eq!(drawn(&mut h, 1)[0].geometry.translation.x, 25.0);
        // A burst of ramps all dated ahead keeps a bounded list.
        for n in 0..100 {
            send(
                &mut h,
                ramp_msg(1, PictureParam::ScaleX, 1.0, 2.0, 10_000 + n, 10),
            );
        }
        let kept = h.pics.get(&1).map(|p| p.ramps[&PictureParam::ScaleX].len());
        assert_eq!(kept, Some(MAX_RAMPS));
    }

    /// A picture whose file cannot be opened, whose stage is not there, or whose stage is
    /// removed while it plays is reported failed, with a one-line reason.
    #[test]
    fn a_picture_that_cannot_be_shown_is_reported_failed() {
        let mut h = host(&["D"]);
        send(&mut h, stages_msg(vec![stage(1, Some("D"), false)]));
        let failed = |out: &[FromStage]| -> Vec<(u64, String)> {
            out.iter()
                .filter_map(|m| match m {
                    FromStage::PictureFailed { picture, reason } => {
                        Some((*picture, reason.clone()))
                    }
                    _ => None,
                })
                .collect()
        };
        let out = send(
            &mut h,
            ToStage::Load {
                look: Default::default(),
                picture: 1,
                stage: id(1),
                file: "bad".into(),
                still: true,
                offset: 0.0,
                geometry: VideoGeometry::default(),
                text: None,
                guest: false,
                shed: false,
            },
        );
        assert_eq!(failed(&out), vec![(1, "cannot open this".to_owned())]);
        assert_eq!(failed(&load(&mut h, 2, 9)).len(), 1, "no such stage");
        load(&mut h, 3, 1);
        send(&mut h, plain_play(3, 0, 0.0));
        let out = send(&mut h, stages_msg(vec![]));
        assert_eq!(failed(&out), vec![(3, "its stage was removed".to_owned())]);
        assert!(!h.playing());
    }

    /// #770: a picture whose decoder fails while it plays leaves its display at once, with
    /// nothing else to tell the stage host: the next frame-loop tick draws the display without
    /// it (black on a stage keeping black), or takes the stage down (hidden) when it does not.
    /// Never its last frame left in the window.
    #[test]
    fn a_picture_that_fails_while_playing_leaves_the_display_at_once() {
        for keep_black in [true, false] {
            let mut h = host(&["D"]);
            let version = LINK_VERSION;
            send(
                &mut h,
                ToStage::Hello {
                    version,
                    effects: true,
                },
            );
            send(&mut h, stages_msg(vec![stage(1, Some("D"), keep_black)]));
            load(&mut h, 3, 1);
            play(&mut h, 3, 0);
            clock(&mut h, 100);
            h.step(None, &mut Vec::new());
            assert_eq!(h.platform.pictures_drawn.get("D"), Some(&vec![3]));
            h.platform.events.push(PictureEvent::Failed(
                3,
                "the movie could not be read".into(),
            ));
            // The frame loop's tick: nothing playing is left.
            let mut out = Vec::new();
            h.step(None, &mut out);
            assert!(
                out.iter()
                    .any(|m| matches!(m, FromStage::PictureFailed { picture: 3, .. })),
                "{out:?}"
            );
            if keep_black {
                assert_eq!(
                    h.platform.pictures_drawn.get("D"),
                    Some(&vec![]),
                    "drawn black"
                );
            } else {
                assert_eq!(h.platform.shown.get("D"), None, "taken down");
                assert!(
                    states(&out).contains(&(id(1), RouteState::Hidden)),
                    "{out:?}"
                );
            }
        }
    }

    /// #789: a display that gives no drawable for `SKIP_LIMIT` fails its stages and its window
    /// closes, so the engine and operator are told; short of the limit it is still a skip. The
    /// stretch's start is moved back by hand, as the silence test moves `heard`.
    #[test]
    fn a_display_skipping_frames_past_the_limit_fails_its_stages() {
        let mut h = host(&["D1"]);
        let mut out = Vec::new();
        let version = LINK_VERSION;
        send(
            &mut h,
            ToStage::Hello {
                version,
                effects: true,
            },
        );
        send(&mut h, stages_msg(vec![stage(1, Some("D1"), true)]));
        h.platform.skip = true;
        h.displays_changed(&mut out);
        let move_back = |h: &mut Host<Fake>, by: std::time::Duration| {
            let began = h.skipping.get_mut("D1").expect("a stretch of skips");
            *began = began.checked_sub(by).expect("an earlier instant");
        };
        // Short of the limit (a second to spare): still skipped, the stage still shown.
        move_back(&mut h, SKIP_LIMIT - std::time::Duration::from_secs(1));
        out.clear();
        h.displays_changed(&mut out);
        assert_eq!(states(&out), vec![]);
        assert!(h.platform.shown.contains_key("D1"));
        // Past it: failed with the reason, the window closed.
        move_back(&mut h, std::time::Duration::from_secs(1));
        h.displays_changed(&mut out);
        assert_eq!(
            states(&out),
            vec![(
                id(1),
                RouteState::Failed {
                    reason: "the system gave no picture to draw into for 3 s".into()
                }
            )]
        );
        assert!(!h.platform.shown.contains_key("D1"), "the window stayed up");
        // Drawables again: the next frame opens the window and shows the stage.
        h.platform.skip = false;
        out.clear();
        h.displays_changed(&mut out);
        assert_eq!(
            states(&out),
            vec![(
                id(1),
                RouteState::Shown {
                    display: "D1".into()
                }
            )]
        );
        assert!(h.platform.shown.contains_key("D1"));
    }

    /// A keep-black stage on display D1, which gives no drawable from now on, failed past
    /// `SKIP_LIMIT` by the next step (the stretch's start moved back by hand), with what it
    /// said.
    fn starved_host() -> (Host<Fake>, Vec<FromStage>) {
        let mut h = host(&["D1"]);
        let mut out = Vec::new();
        let version = LINK_VERSION;
        send(
            &mut h,
            ToStage::Hello {
                version,
                effects: true,
            },
        );
        send(&mut h, stages_msg(vec![stage(1, Some("D1"), true)]));
        h.platform.skip = true;
        h.displays_changed(&mut out);
        let began = h.skipping.get_mut("D1").expect("a stretch of skips");
        *began = began.checked_sub(SKIP_LIMIT).expect("an earlier instant");
        h.step(None, &mut out);
        assert_eq!(
            states(&out),
            vec![(
                id(1),
                RouteState::Failed {
                    reason: "the system gave no picture to draw into for 3 s".into()
                }
            )]
        );
        assert!(!h.platform.shown.contains_key("D1"), "the window stayed up");
        (h, out)
    }

    /// Display D1's last try after starving is moved back by `SKIP_RETRY`: the next poll tries.
    fn retry_due(h: &mut Host<Fake>) {
        if let Some(tried) = h.starved.get_mut("D1") {
            *tried = tried.checked_sub(SKIP_RETRY).expect("an earlier instant");
        }
    }

    fn warnings(out: &[FromStage]) -> usize {
        out.iter()
            .filter(|m| {
                matches!(
                    m,
                    FromStage::Log {
                        level: LinkLevel::Warn,
                        ..
                    }
                )
            })
            .count()
    }

    /// #790 flow: a keep-black stage with nothing playing whose display stopped giving
    /// drawables past the limit, then gives them again: with no message from the engine, the
    /// stage shows black again by itself at the next try, `SKIP_RETRY` after it failed.
    #[test]
    fn a_keep_black_stage_failed_for_lack_of_drawables_shows_black_again_by_itself() {
        let (mut h, _) = starved_host();
        h.platform.skip = false;
        let mut out = Vec::new();
        h.step(None, &mut out);
        assert_eq!(states(&out), vec![], "tried again before its time");
        assert!(!h.platform.shown.contains_key("D1"));
        retry_due(&mut h);
        h.step(None, &mut out);
        assert_eq!(
            states(&out),
            vec![(
                id(1),
                RouteState::Shown {
                    display: "D1".into()
                }
            )]
        );
        assert_eq!(h.platform.pictures_drawn.get("D1"), Some(&vec![]), "black");
        assert!(h.starved.is_empty());
    }

    /// #790 flow: while the display still gives no drawable, it is tried again only every
    /// `SKIP_RETRY`, not every frame, though a picture plays on its stage and the engine keeps
    /// talking; a try that finds none leaves the stage failed without a word: the failure
    /// logged one line.
    #[test]
    fn a_retry_after_lack_of_drawables_is_paced_and_logs_one_line_per_failure() {
        let (mut h, mut out) = starved_host();
        load(&mut h, 3, 1);
        play(&mut h, 3, 0);
        let presents = h.platform.presents;
        for k in 1..=50 {
            clock(&mut h, 100 * k);
            h.step(None, &mut out);
        }
        assert_eq!(h.platform.presents, presents, "presented within the pace");
        let said = out.len();
        retry_due(&mut h);
        h.step(None, &mut out);
        assert_eq!(h.platform.presents, presents + 1, "one try when due");
        for k in 51..=100 {
            clock(&mut h, 100 * k);
            h.step(None, &mut out);
        }
        assert_eq!(
            h.platform.presents,
            presents + 1,
            "one try, then paced again"
        );
        assert_eq!(
            states(&out[said..]),
            vec![],
            "the failed try said something"
        );
        assert!(!h.platform.shown.contains_key("D1"), "the window reopened");
        assert_eq!(warnings(&out), 1, "{out:?}");
    }

    /// #789: the frame that should take a failed picture down is skipped (no drawable): the
    /// next frame-loop tick draws again, though nothing plays, so its last frame never stays up.
    #[test]
    fn a_skipped_frame_after_a_picture_fails_is_drawn_again_at_the_next_tick() {
        let mut h = host(&["D"]);
        let version = LINK_VERSION;
        send(
            &mut h,
            ToStage::Hello {
                version,
                effects: true,
            },
        );
        send(&mut h, stages_msg(vec![stage(1, Some("D"), true)]));
        load(&mut h, 3, 1);
        play(&mut h, 3, 0);
        clock(&mut h, 100);
        h.step(None, &mut Vec::new());
        assert_eq!(h.platform.pictures_drawn.get("D"), Some(&vec![3]));
        h.platform.skip = true;
        h.platform.events.push(PictureEvent::Failed(
            3,
            "the movie could not be read".into(),
        ));
        h.step(None, &mut Vec::new());
        assert_eq!(
            h.platform.pictures_drawn.get("D"),
            Some(&vec![3]),
            "skipped"
        );
        h.platform.skip = false;
        h.step(None, &mut Vec::new());
        assert_eq!(
            h.platform.pictures_drawn.get("D"),
            Some(&vec![]),
            "the failed picture's last frame stayed up"
        );
    }

    /// A host with displays M (the menu bar's) and D, a stage keeping black on each.
    fn menu_bar_host() -> Host<Fake> {
        let mut h = host(&["M", "D"]);
        h.platform.menu_bar = Some("M".into());
        let version = LINK_VERSION;
        send(
            &mut h,
            ToStage::Hello {
                version,
                effects: true,
            },
        );
        send(
            &mut h,
            stages_msg(vec![stage(1, Some("M"), true), stage(2, Some("D"), true)]),
        );
        h
    }

    /// #708: the app's question up (`stand_back`) → the window on the display with the menu bar
    /// stands back, drawing what it drew, its stage still shown; the question answered → it
    /// covers again. Other displays never stand back.
    #[test]
    fn the_menu_bars_window_stands_back_while_the_app_asks_and_covers_again_after() {
        let mut h = menu_bar_host();
        assert_eq!(h.platform.stood_back, None);
        let out = send(&mut h, ToStage::StandBack { on: true, seq: 1 });
        assert_eq!(h.platform.stood_back.as_deref(), Some("M"));
        assert_eq!(h.platform.shown.get("M"), Some(&vec![id(1)]), "still drawn");
        assert_eq!(h.platform.shown.get("D"), Some(&vec![id(2)]));
        assert!(states(&out).is_empty(), "no stage changed: {out:?}");
        assert_eq!(
            out.last(),
            Some(&FromStage::StoodBack { seq: 1 }),
            "{out:?}"
        );
        let out = send(&mut h, ToStage::StandBack { on: false, seq: 2 });
        assert_eq!(h.platform.stood_back, None);
        // #795 S7: answered last, once the window covers again (the app's black waits for it).
        assert_eq!(
            out.last(),
            Some(&FromStage::StoodBack { seq: 2 }),
            "{out:?}"
        );
        // The same again changes nothing but is answered all the same.
        let out = send(&mut h, ToStage::StandBack { on: false, seq: 3 });
        assert_eq!(out, vec![FromStage::StoodBack { seq: 3 }]);
    }

    /// A show runs: the system is asked not to slow the stages down. One that refuses is said in the log and
    /// changes nothing else.
    #[test]
    fn while_a_show_runs_the_system_is_asked_not_to_slow_the_stages_down() {
        let mut h = menu_bar_host();
        assert!(send(&mut h, ToStage::ShowOn { on: true }).is_empty());
        assert!(h.platform.show_on);
        assert!(send(&mut h, ToStage::ShowOn { on: false }).is_empty());
        assert!(!h.platform.show_on);
        h.platform.refuses_show_on = true;
        let out = send(&mut h, ToStage::ShowOn { on: true });
        assert!(
            matches!(&out[..], [FromStage::Log { level: LinkLevel::Warn, message }] if message.contains("not here")),
            "{out:?}"
        );
        assert_eq!(h.platform.shown.get("M"), Some(&vec![id(1)]), "still drawn");
    }

    /// The platform is told of everything about to be drawn, in one order whatever came first: a
    /// display that shows something now and each monitor, and no longer one that shows nothing.
    #[test]
    fn the_platform_is_told_of_all_that_is_on_show_in_one_order() {
        let mut h = greeted(&["B", "A"]);
        let watched = |n, display| {
            let mut s = stage(n, Some(display), true);
            s.out.monitor = Some("stage".into());
            s
        };
        send(&mut h, stages_msg(vec![watched(2, "B"), watched(1, "A")]));
        let monitors = vec![(id(1), 0), (id(2), 0)];
        let on = |ids: &[&str]| ids.iter().map(|d| d.to_string()).collect::<Vec<_>>();
        assert_eq!(h.platform.prepared, (on(&["A", "B"]), monitors));
        send(&mut h, stages_msg(vec![watched(2, "B")]));
        assert_eq!(h.platform.prepared, (on(&["B"]), vec![(id(2), 0)]));
        send(&mut h, stages_msg(vec![]));
        assert_eq!(h.platform.prepared, (on(&[]), vec![]));
    }

    /// An audition on a stage that would draw nothing without it: the layer is there for it alone,
    /// and is the show's as soon as a cue of the show plays on the stage, while the stage keeps
    /// black or while a region's grid shows. Its picture is opened as an audition's.
    #[test]
    fn a_layer_is_an_auditions_while_nothing_else_draws_its_stage() {
        for (keep_black, grid, cue) in [
            (false, false, false),
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            let mut h = greeted(&["D"]);
            let mut on = stage(1, Some("D"), keep_black);
            on.out.regions[0].grid = grid.then_some(GridShade::Dark);
            send(&mut h, stages_msg(vec![on]));
            send(
                &mut h,
                ToStage::Load {
                    look: Default::default(),
                    picture: 3,
                    stage: id(1),
                    file: "clip.mov".into(),
                    still: false,
                    offset: 0.0,
                    geometry: VideoGeometry::default(),
                    text: None,
                    guest: true,
                    shed: false,
                },
            );
            play(&mut h, 3, 0);
            if cue {
                load(&mut h, 4, 1);
                play(&mut h, 4, 0);
            }
            clock(&mut h, 100);
            h.step(None, &mut Vec::new());
            assert_eq!(h.platform.guests, [3]);
            let theirs = !keep_black && !grid && !cue;
            assert_eq!(h.platform.theirs.get("D"), Some(&vec![theirs]));
        }
    }

    /// #795: the app gone (force-quit) → every stage window comes down, its stage hidden, said
    /// once in the log, whatever plays (the picture runs on unseen, its monitor not drawn); the app
    /// back → every window up again with what it shows. The app's process is the one a click on a
    /// stage brings forward, and every poll keeps the keys with it.
    #[test]
    fn the_app_gone_takes_every_stage_window_down_until_it_is_back() {
        let mut h = menu_bar_host();
        send(
            &mut h,
            ToStage::App {
                connected: true,
                pid: Some(77),
            },
        );
        assert_eq!(h.platform.operator, Some(77));
        load(&mut h, 3, 2);
        play(&mut h, 3, 0);
        clock(&mut h, 10);
        h.step(None, &mut Vec::new());
        assert_eq!(h.platform.pictures_drawn.get("D"), Some(&vec![3]));
        let polls = h.platform.keeps;
        h.step(None, &mut Vec::new());
        assert!(h.platform.keeps > polls, "every poll keeps the keys away");
        let out = send(
            &mut h,
            ToStage::App {
                connected: false,
                pid: None,
            },
        );
        assert!(
            h.platform.shown.is_empty(),
            "no window up: {:?}",
            h.platform.shown
        );
        assert_eq!(h.platform.operator, None);
        assert_eq!(
            states(&out),
            vec![(id(1), RouteState::Hidden), (id(2), RouteState::Hidden)]
        );
        assert!(matches!(&logs(&out)[..], [(LinkLevel::Info, m)] if m.contains("app is gone")));
        // Frames go on (the picture plays on, unseen): still nothing up.
        clock(&mut h, 20);
        h.step(None, &mut Vec::new());
        assert!(h.platform.shown.is_empty());
        assert_eq!(drawn(&mut h, 2).len(), 1, "its picture still runs");
        // The same word again changes nothing and says nothing.
        let again = send(
            &mut h,
            ToStage::App {
                connected: false,
                pid: None,
            },
        );
        assert!(again.is_empty(), "{again:?}");
        let out = send(
            &mut h,
            ToStage::App {
                connected: true,
                pid: Some(78),
            },
        );
        assert_eq!(h.platform.shown.get("M"), Some(&vec![id(1)]));
        assert_eq!(h.platform.pictures_drawn.get("D"), Some(&vec![3]));
        assert_eq!(h.platform.operator, Some(78));
        assert_eq!(states(&out).len(), 2, "both shown again: {out:?}");
    }

    /// #708: a hung engine (nothing heard for `ENGINE_SILENCE`) stands the window on the display
    /// with the menu bar (the operator's) back, and nothing else: what it draws and every stage's
    /// state are unchanged, why goes to the log once. Any word from the engine covers again.
    #[test]
    fn a_silent_engine_stands_only_the_menu_bars_window_back_until_it_speaks() {
        let mut h = menu_bar_host();
        // Times from when the engine was last heard.
        let heard = h.heard;
        let mut out = Vec::new();
        h.check_silence(heard + ENGINE_SILENCE / 2, &mut out);
        assert!(out.is_empty() && h.platform.stood_back.is_none(), "not yet");
        h.check_silence(heard + ENGINE_SILENCE, &mut out);
        assert_eq!(
            h.platform.stood_back.as_deref(),
            Some("M"),
            "the operator's display"
        );
        assert_eq!(h.platform.shown.get("M"), Some(&vec![id(1)]), "still drawn");
        assert_eq!(
            h.platform.shown.get("D"),
            Some(&vec![id(2)]),
            "the audience's kept"
        );
        assert!(states(&out).is_empty(), "{out:?}");
        assert!(matches!(&logs(&out)[..], [(LinkLevel::Warn, m)] if m.contains("menu bar")));
        // Said once; still back at the next frame-loop tick.
        out.clear();
        h.check_silence(heard + ENGINE_SILENCE * 2, &mut out);
        h.step(None, &mut out);
        assert!(logs(&out).is_empty());
        assert_eq!(h.platform.stood_back.as_deref(), Some("M"));
        // The engine speaks (a ping): it covers again.
        send(&mut h, ToStage::Ping { seq: 1 });
        assert_eq!(h.platform.stood_back, None);
    }

    pub(crate) fn id(n: u8) -> StageId {
        StageId(uuid::Uuid::from_u128(n.into()))
    }

    fn display(id: &str) -> Display {
        Display {
            id: id.into(),
            name: "Projector".into(),
            width: 1920,
            height: 1080,
            fps: 60,
            main: false,
        }
    }

    pub(crate) fn route_id(n: u8) -> RouteId {
        RouteId(uuid::Uuid::from_u128(n.into()))
    }

    /// A stage of the tests: stage `n` with one region covering it on route `n`, which is on
    /// `display`.
    #[derive(Clone)]
    pub(crate) struct TestStage {
        pub(crate) out: StageOutput,
        pub(crate) display: Option<String>,
    }

    pub(crate) fn stage(n: u8, display: Option<&str>, keep_black: bool) -> TestStage {
        TestStage {
            out: StageOutput {
                blend_gamma: openlab_core::stage_link::gamma_millis(
                    openlab_core::BlendGamma::default(),
                ),
                mask: None,
                id: id(n),
                width: 1920,
                height: 1080,
                regions: vec![openlab_core::stage_link::RegionOutput {
                    blend: [0; 4],
                    blend_auto: false,
                    route: route_id(n),
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                    grid: None,
                    warp: None,
                }],
                keep_black,
                stack: u32::from(n),
                monitor: None,
                monitor_layout: None,
            },
            display: display.map(Into::into),
        }
    }

    /// The stage set of `stages`, each with its own route (same number) on its display.
    pub(crate) fn stages_msg(stages: Vec<TestStage>) -> ToStage {
        let routes = stages
            .iter()
            .flat_map(|s| {
                s.out
                    .regions
                    .iter()
                    .map(move |r| (r.route, s.display.clone()))
            })
            .map(|(id, display)| RouteOutput {
                id,
                width: 1920,
                height: 1080,
                rotation: 0,
                scaling: RouteScaling::Fill,
                rear: false,
                display,
                partial: None,
                guide: None,
            })
            .collect();
        ToStage::Stages {
            stages: stages.into_iter().map(|s| s.out).collect(),
            routes,
        }
    }

    pub(crate) fn host(displays: &[&str]) -> Host<Fake> {
        Host::new(Fake {
            displays: displays.iter().map(|d| display(d)).collect(),
            shown: HashMap::new(),
            places: HashMap::new(),
            theirs: HashMap::new(),
            prepared: Default::default(),
            guests: Vec::new(),
            warps: HashMap::new(),
            guides: HashMap::new(),
            pictures_drawn: HashMap::new(),
            menu_bar: None,
            stood_back: None,
            fail: false,
            no_effects: false,
            builds: 0,
            effects: Vec::new(),
            fail_probes: 0,
            skip: false,
            card: CardTimes::default(),
            presents: 0,
            closes: 0,
            live: false,
            events: Vec::new(),
            monitors: HashMap::new(),
            user_closed: Vec::new(),
            windows: BTreeMap::new(),
            levels: HashMap::new(),
            screens: Vec::new(),
            operator_in_front: true,
            raised: Vec::new(),
            fail_monitors: false,
            operator: None,
            keeps: 0,
            show_on: false,
            refuses_show_on: false,
            refresh: HashMap::new(),
            paced_by: Vec::new(),
            drives: false,
        })
    }

    /// The route states reported, each named by the stage of the same number (each test stage
    /// has its own route).
    fn states(out: &[FromStage]) -> Vec<(StageId, RouteState)> {
        out.iter()
            .filter_map(|m| match m {
                FromStage::RouteStatus { route, state } => Some((StageId(route.0), state.clone())),
                _ => None,
            })
            .collect()
    }

    /// VID-01, VID-12: a stage with keep-black on and its display connected is shown; one with
    /// no display or a missing one is not shown and says why; keep-black off hides it.
    #[test]
    fn each_stage_is_shown_on_its_display_or_says_why_not() {
        let mut h = host(&["D1"]);
        let mut out = Vec::new();
        h.handle(
            ToStage::Hello {
                version: LINK_VERSION,
                effects: true,
            },
            &mut out,
        );
        assert!(matches!(
            out[0],
            FromStage::Hello {
                video: true,
                memory: Some(0x4000_0000),
                ..
            }
        ));
        // The only display is the main one.
        assert_eq!(
            out[1],
            FromStage::Displays {
                displays: vec![Display {
                    main: true,
                    ..display("D1")
                }]
            }
        );
        out.clear();
        let stages = vec![
            stage(1, Some("D1"), true),
            stage(2, None, true),
            stage(3, Some("D9"), true),
            stage(4, Some("D1"), false),
        ];
        h.handle(stages_msg(stages.clone()), &mut out);
        assert_eq!(
            states(&out),
            vec![
                (
                    id(1),
                    RouteState::Shown {
                        display: "D1".into()
                    }
                ),
                (id(2), RouteState::NoDisplay),
                (
                    id(3),
                    RouteState::DisplayMissing {
                        display: "D9".into()
                    }
                ),
                (id(4), RouteState::Hidden),
            ]
        );
        assert_eq!(h.platform.shown["D1"], [id(1)]);
        // The same set again is reported again (the engine waits for each set's states) and
        // changes no window.
        out.clear();
        h.handle(stages_msg(stages), &mut out);
        assert_eq!(states(&out).len(), 4);
        assert_eq!(h.platform.shown["D1"], [id(1)]);
        // A display change reports only what changed.
        out.clear();
        h.displays_changed(&mut out);
        assert!(out.is_empty(), "{out:?}");
    }

    /// Stages on one display are drawn in one window, bottom first by their stack rank.
    #[test]
    fn stages_sharing_a_display_are_presented_bottom_first() {
        let mut h = host(&["D1"]);
        let mut out = Vec::new();
        h.handle(
            ToStage::Hello {
                version: LINK_VERSION,
                effects: true,
            },
            &mut out,
        );
        let mut top = stage(1, Some("D1"), true);
        top.out.stack = 9;
        let bottom = stage(2, Some("D1"), true);
        h.handle(stages_msg(vec![top, bottom]), &mut out);
        assert_eq!(h.platform.shown["D1"], [id(2), id(1)]);
        h.handle(stages_msg(vec![]), &mut out);
        assert!(
            h.platform.shown.is_empty(),
            "the window goes with its last stage"
        );
    }

    /// A display unplugged takes its stage down and reports it; plugged back, the stage
    /// returns.
    #[test]
    fn a_display_that_goes_and_comes_back_takes_its_stage_with_it() {
        let mut h = host(&["D1"]);
        let mut out = Vec::new();
        h.handle(
            ToStage::Hello {
                version: LINK_VERSION,
                effects: true,
            },
            &mut out,
        );
        h.handle(stages_msg(vec![stage(1, Some("D1"), true)]), &mut out);
        out.clear();
        h.platform.displays.clear();
        h.displays_changed(&mut out);
        assert_eq!(out[0], FromStage::Displays { displays: vec![] });
        assert_eq!(
            states(&out),
            vec![(
                id(1),
                RouteState::DisplayMissing {
                    display: "D1".into()
                }
            )]
        );
        assert!(h.platform.shown.is_empty());
        out.clear();
        h.platform.displays.push(display("D1"));
        h.displays_changed(&mut out);
        assert_eq!(
            states(&out),
            vec![(
                id(1),
                RouteState::Shown {
                    display: "D1".into()
                }
            )]
        );
    }

    /// A display change that leaves the list as it was (the menu bar moved to another display)
    /// still presents every shown stage again, so a window standing back does so on the display
    /// that has the menu bar now, at once.
    #[test]
    fn a_display_change_with_the_same_displays_presents_the_shown_stages_again() {
        let mut h = host(&["D1", "D2"]);
        let mut out = Vec::new();
        h.handle(
            ToStage::Hello {
                version: LINK_VERSION,
                effects: true,
            },
            &mut out,
        );
        h.handle(
            stages_msg(vec![stage(1, Some("D1"), true), stage(2, Some("D2"), true)]),
            &mut out,
        );
        h.platform.shown.clear();
        out.clear();
        h.displays_changed(&mut out);
        assert_eq!(h.platform.shown["D1"], [id(1)]);
        assert_eq!(h.platform.shown["D2"], [id(2)]);
        assert!(out.is_empty(), "nothing changed to report: {out:?}");
    }

    #[test]
    fn a_stage_that_cannot_be_drawn_fails_with_the_reason_and_a_removed_stage_goes() {
        let mut h = host(&["D1"]);
        h.platform.fail = true;
        let mut out = Vec::new();
        h.handle(
            ToStage::Hello {
                version: LINK_VERSION,
                effects: true,
            },
            &mut out,
        );
        out.clear();
        h.handle(stages_msg(vec![stage(1, Some("D1"), true)]), &mut out);
        assert_eq!(
            states(&out),
            vec![(
                id(1),
                RouteState::Failed {
                    reason: "no GPU".into()
                }
            )]
        );
        h.platform.fail = false;
        h.handle(stages_msg(vec![stage(1, Some("D1"), true)]), &mut out);
        assert_eq!(h.platform.shown.len(), 1);
        h.handle(stages_msg(vec![]), &mut out);
        assert!(h.platform.shown.is_empty());
    }

    /// #789 flow: a frame for which the display gives no drawable is skipped: the window stays
    /// up, nothing is marked failed, one warning per stretch of skipped frames; a real failure
    /// still fails the stage.
    #[test]
    fn a_frame_with_no_drawable_is_skipped_and_the_window_stays_up() {
        let mut h = host(&["D1"]);
        let mut out = Vec::new();
        h.handle(
            ToStage::Hello {
                version: LINK_VERSION,
                effects: true,
            },
            &mut out,
        );
        h.handle(stages_msg(vec![stage(1, Some("D1"), true)]), &mut out);
        let shown = RouteState::Shown {
            display: "D1".into(),
        };
        assert_eq!(states(&out), vec![(id(1), shown.clone())]);
        let warnings = |out: &[FromStage]| {
            logs(out)
                .into_iter()
                .filter(|(level, _)| *level == LinkLevel::Warn)
                .count()
        };
        for stretch in 0..2 {
            out.clear();
            h.platform.skip = true;
            for _ in 0..5 {
                h.displays_changed(&mut out);
            }
            assert_eq!(states(&out), vec![], "stretch {stretch}: a state changed");
            assert!(h.platform.shown.contains_key("D1"), "the window was closed");
            assert_eq!(warnings(&out), 1, "stretch {stretch}: {out:?}");
            h.platform.skip = false;
            h.displays_changed(&mut out);
            assert_eq!(states(&out), vec![]);
            assert_eq!(warnings(&out), 1);
        }
        // A window closed mid-stretch: skipped frames in the next one warn again.
        h.platform.skip = true;
        h.displays_changed(&mut out);
        h.handle(stages_msg(vec![]), &mut out);
        out.clear();
        h.handle(stages_msg(vec![stage(1, Some("D1"), true)]), &mut out);
        assert_eq!(warnings(&out), 1, "{out:?}");
        h.platform.skip = false;
        h.platform.fail = true;
        out.clear();
        h.displays_changed(&mut out);
        assert_eq!(
            states(&out),
            vec![(
                id(1),
                RouteState::Failed {
                    reason: "no GPU".into()
                }
            )]
        );
        assert!(!h.platform.shown.contains_key("D1"));
    }

    /// A machine with no display still lists its displays right after `hello`: the engine's
    /// new workspaces wait for that list, and must not wait until a projector is plugged in.
    #[test]
    fn an_empty_display_list_follows_hello() {
        let mut h = host(&[]);
        let mut out = Vec::new();
        h.handle(
            ToStage::Hello {
                version: LINK_VERSION,
                effects: true,
            },
            &mut out,
        );
        assert!(matches!(out[0], FromStage::Hello { .. }), "{out:?}");
        assert_eq!(
            out[1],
            FromStage::Displays {
                displays: Vec::new()
            }
        );
        // Only a change is listed after that.
        out.clear();
        h.displays_changed(&mut out);
        assert!(out.is_empty(), "{out:?}");
    }

    #[test]
    fn another_link_version_is_answered_then_the_host_quits() {
        let mut h = host(&[]);
        let mut out = Vec::new();
        assert_eq!(
            h.handle(
                ToStage::Hello {
                    version: 99,
                    effects: true
                },
                &mut out
            ),
            Flow::Quit
        );
        assert!(matches!(
            out[0],
            FromStage::Hello {
                version: LINK_VERSION,
                ..
            }
        ));
    }

    /// The loop answers pings, skips bad and over-long lines with a warning, and ends when its
    /// input ends (the engine is gone), so the stage host is never orphaned.
    #[test]
    fn the_loop_skips_bad_lines_and_ends_with_its_input() {
        let mut input = Vec::new();
        input.extend_from_slice(b"{\"type\":\"ping\",\"seq\":1}\n");
        input.extend_from_slice(b"garbage\n");
        input.extend(std::iter::repeat_n(b'x', MAX_LINE_BYTES + 10));
        input.extend_from_slice(b"\n{\"type\":\"ping\",\"seq\":2}");
        let mut output = Vec::new();
        let mut h = host(&[]);
        let flow = serve(std::io::Cursor::new(input), &mut output, |m, out| {
            h.step(m, out)
        });
        assert_eq!(flow, Flow::Quit);
        let text = String::from_utf8(output).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4, "{text}");
        assert!(lines[0].contains("pong"));
        assert!(lines[1].contains("ignored a message"));
        assert!(lines[2].contains(&format!("{} bytes", MAX_LINE_BYTES + 10)));
        assert!(lines[3].contains("\"seq\":2"));
    }

    #[test]
    fn a_quit_takes_every_window_down_and_ends_the_loop() {
        let mut h = host(&["D1"]);
        let mut out = Vec::new();
        h.handle(
            ToStage::Hello {
                version: LINK_VERSION,
                effects: true,
            },
            &mut out,
        );
        h.handle(stages_msg(vec![stage(1, Some("D1"), true)]), &mut out);
        assert_eq!(h.handle(ToStage::Quit, &mut out), Flow::Quit);
        assert!(h.platform.shown.is_empty());
    }

    /// A host that has said hello, so it knows its displays.
    fn greeted(displays: &[&str]) -> Host<Fake> {
        let mut h = host(displays);
        send(
            &mut h,
            ToStage::Hello {
                version: LINK_VERSION,
                effects: true,
            },
        );
        h
    }

    fn watched(n: u8, display: Option<&str>) -> TestStage {
        let mut s = stage(n, display, false);
        s.out.monitor = Some(format!("Stage {n}"));
        s
    }

    fn monitor_closed(out: &[FromStage]) -> Vec<StageId> {
        out.iter()
            .filter_map(|m| match m {
                FromStage::MonitorClosed { stage } => Some(*stage),
                _ => None,
            })
            .collect()
    }

    /// #648 flows: a monitor shows its stage whether the stage is shown on a display, hidden
    /// between cues or has no display at all, with what its cues draw; it goes when the engine
    /// stops asking for it, and with a quit.
    #[test]
    fn a_monitor_draws_its_stage_shown_or_not_and_goes_with_its_stage_set() {
        let mut h = greeted(&["D1"]);
        let mut out = Vec::new();
        send(
            &mut h,
            stages_msg(vec![
                watched(1, Some("D1")),
                watched(2, None),
                stage(3, None, true),
            ]),
        );
        assert_eq!(h.platform.monitors.len(), 2);
        assert_eq!(h.platform.monitors[&id(1)].0, "Stage 1");
        assert_eq!(h.platform.monitors[&id(2)].1.stage, id(2));
        assert_eq!(h.states.get(&route_id(2)), Some(&RouteState::NoDisplay));
        assert_eq!(h.states.get(&route_id(1)), Some(&RouteState::Hidden));
        // A cue on the stage with no display: the monitor draws it all the same.
        load(&mut h, 7, 2);
        play(&mut h, 7, 0);
        clock(&mut h, 4800);
        let drawn = &h.platform.monitors[&id(2)].1.cues;
        assert_eq!(drawn.iter().map(|c| c.picture).collect::<Vec<_>>(), [7]);
        // Renamed: the title follows; dropped from the set: the window goes.
        let mut renamed = watched(1, Some("D1"));
        renamed.out.monitor = Some("Front".into());
        h.handle(stages_msg(vec![renamed, stage(2, None, false)]), &mut out);
        assert_eq!(h.platform.monitors[&id(1)].0, "Front");
        assert!(!h.platform.monitors.contains_key(&id(2)));
        assert!(
            monitor_closed(&out).is_empty(),
            "the engine's own close is not echoed"
        );
        assert_eq!(h.handle(ToStage::Quit, &mut out), Flow::Quit);
        assert!(h.platform.monitors.is_empty());
    }

    /// The operator closes a monitor window: the engine is told once; a stage set sent before
    /// the engine heard of it does not open it again; a raise does.
    #[test]
    fn a_monitor_the_operator_closes_stays_closed_until_raised() {
        let mut h = greeted(&["D1"]);
        send(&mut h, stages_msg(vec![watched(1, Some("D1"))]));
        h.platform.user_closed.push(id(1));
        let mut out = Vec::new();
        h.step(None, &mut out);
        assert_eq!(monitor_closed(&out), [id(1)]);
        let out = send(&mut h, stages_msg(vec![watched(1, Some("D1"))]));
        assert!(monitor_closed(&out).is_empty());
        assert!(h.platform.monitors.is_empty(), "stays closed");
        let mut out = Vec::new();
        h.step(None, &mut out);
        assert!(monitor_closed(&out).is_empty(), "said once");
        send(&mut h, ToStage::RaiseMonitor { stage: id(1) });
        assert!(h.platform.monitors.contains_key(&id(1)), "opened again");
        assert_eq!(h.platform.raised, [id(1)]);
        // A raise for a stage with no monitor asked for does nothing.
        send(&mut h, ToStage::RaiseMonitor { stage: id(9) });
        assert!(!h.platform.monitors.contains_key(&id(9)));
    }

    /// A monitor that cannot be drawn closes with one warning, and the stages' output is
    /// untouched.
    #[test]
    fn a_monitor_that_cannot_be_drawn_closes_with_a_warning_and_the_stage_stays_up() {
        let mut h = greeted(&["D1"]);
        h.platform.fail_monitors = true;
        let out = send(
            &mut h,
            stages_msg(vec![{
                let mut w = watched(1, Some("D1"));
                w.out.keep_black = true;
                w
            }]),
        );
        assert_eq!(monitor_closed(&out), [id(1)]);
        assert!(
            logs(&out)
                .iter()
                .any(|(l, m)| *l == LinkLevel::Warn && m.contains("monitor"))
        );
        assert_eq!(
            states(&out),
            vec![(
                id(1),
                RouteState::Shown {
                    display: "D1".into()
                }
            )]
        );
        let out = send(&mut h, ToStage::Ping { seq: 1 });
        assert!(monitor_closed(&out).is_empty());
    }

    fn ui(h: &mut Host<Fake>, n: u8, window: u32, action: openlab_core::stage_link::MonitorUi) {
        send(
            h,
            ToStage::MonitorUi {
                stage: id(n),
                window,
                action,
            },
        );
    }

    /// The stage's monitor windows as the host holds them.
    fn windows_of(h: &mut Host<Fake>, n: u8) -> Vec<openlab_core::stage_link::MonitorWindow> {
        let out = send(h, ToStage::ProbeMonitorWindows { stage: id(n) });
        out.into_iter()
            .find_map(|m| match m {
                FromStage::MonitorWindows { windows, .. } => Some(windows),
                _ => None,
            })
            .unwrap_or_default()
    }

    fn layouts(out: &[FromStage]) -> Vec<MonitorLayout> {
        out.iter()
            .filter_map(|m| match m {
                FromStage::MonitorLayout { layout, .. } => Some(*layout),
                _ => None,
            })
            .collect()
    }

    /// #757 flows: Float keeps a monitor above other windows only while the operator's app is the
    /// front application (never over another application's windows), and the monitor keeps
    /// its Float box through the front application changing.
    #[test]
    fn a_floating_monitor_is_above_only_while_the_operators_app_is_in_front() {
        use openlab_core::stage_link::MonitorUi;
        let mut h = greeted(&["D1"]);
        send(&mut h, stages_msg(vec![watched(1, Some("D1"))]));
        let key = (id(1), 0);
        assert!(!windows_of(&mut h, 1)[0].float);
        assert!(!windows_of(&mut h, 1)[0].above);
        assert_eq!(h.platform.levels.get(&key), None, "among the windows");
        ui(&mut h, 1, 0, MonitorUi::Float { on: true });
        let w = windows_of(&mut h, 1)[0];
        assert!(w.float && w.above);
        assert_eq!(h.platform.levels.get(&key), Some(&true));
        // Another application comes to the front: lowered, the box still ticked.
        send(&mut h, ToStage::OperatorFront { front: false });
        let w = windows_of(&mut h, 1)[0];
        assert!(w.float && !w.above);
        assert_eq!(h.platform.levels.get(&key), Some(&false));
        // The platform's own word (a poll) is read when no test word is given.
        h.front = None;
        h.platform.operator_in_front = true;
        let mut out = Vec::new();
        h.step(None, &mut out);
        assert!(windows_of(&mut h, 1)[0].above);
        h.platform.operator_in_front = false;
        h.step(None, &mut out);
        assert!(!windows_of(&mut h, 1)[0].above);
        h.platform.operator_in_front = true;
        h.step(None, &mut out);
        ui(&mut h, 1, 0, MonitorUi::Float { on: false });
        assert!(!windows_of(&mut h, 1)[0].above);
    }

    /// #757 flows: the clone button opens another window of the same stage, drawn the same;
    /// each has its own Float and frame; closing one leaves the other, and the monitor is
    /// closed (told once) with the last.
    #[test]
    fn a_cloned_monitor_is_a_second_window_of_the_stage_with_its_own_float_and_frame() {
        use openlab_core::stage_link::MonitorUi;
        let mut h = greeted(&["D1"]);
        h.platform.screens = vec![[0, 0, 1440, 875]];
        send(&mut h, stages_msg(vec![watched(1, Some("D1"))]));
        ui(
            &mut h,
            1,
            0,
            MonitorUi::Frame {
                x: 100,
                y: 100,
                width: 640,
                height: 400,
            },
        );
        ui(&mut h, 1, 0, MonitorUi::Float { on: true });
        ui(&mut h, 1, 0, MonitorUi::Clone);
        h.step(None, &mut Vec::new());
        let both = windows_of(&mut h, 1);
        assert_eq!(both.len(), 2);
        assert_eq!(
            both[1].frame,
            Some([124, 76, 640, 400]),
            "beside the first, a step down"
        );
        assert!(both[1].float, "copies the first's Float");
        assert_eq!(
            (h.platform.windows.len(), h.platform.monitors.len()),
            (2, 1),
            "two windows of one stage"
        );
        // Both are drawn with the stage as the first is.
        assert!(h.platform.windows.contains_key(&(id(1), 0)));
        assert!(h.platform.windows.contains_key(&(id(1), 1)));
        // The clone's own Float and size; the first stays as it was.
        ui(&mut h, 1, 1, MonitorUi::Float { on: false });
        ui(
            &mut h,
            1,
            1,
            MonitorUi::Frame {
                x: 800,
                y: 50,
                width: 320,
                height: 200,
            },
        );
        let both = windows_of(&mut h, 1);
        assert_eq!(both[0].frame, Some([100, 100, 640, 400]));
        assert!(both[0].float && both[0].above);
        assert_eq!(both[1].frame, Some([800, 50, 320, 200]));
        assert!(!both[1].float && !both[1].above);
        // Closing the first leaves the clone running, and the engine is not told.
        let mut out = Vec::new();
        h.handle(
            ToStage::MonitorUi {
                stage: id(1),
                window: 0,
                action: MonitorUi::Close,
            },
            &mut out,
        );
        assert!(monitor_closed(&out).is_empty());
        assert_eq!(windows_of(&mut h, 1).len(), 1);
        assert!(h.platform.monitors.contains_key(&id(1)));
        // A stage set sent meanwhile does not bring it back.
        send(&mut h, stages_msg(vec![watched(1, Some("D1"))]));
        assert_eq!(windows_of(&mut h, 1).len(), 1);
        // The last one closing closes the monitor, once.
        let mut out = Vec::new();
        h.handle(
            ToStage::MonitorUi {
                stage: id(1),
                window: 0,
                action: MonitorUi::Close,
            },
            &mut out,
        );
        assert_eq!(monitor_closed(&out), [id(1)]);
        assert!(h.platform.monitors.is_empty());
        let mut out = Vec::new();
        h.step(None, &mut out);
        assert!(monitor_closed(&out).is_empty(), "said once");
        // A clone of a window that is gone, or past the limit, opens nothing.
        ui(&mut h, 1, 0, MonitorUi::Clone);
        assert!(windows_of(&mut h, 1).is_empty());
    }

    /// The clone button stops at [`MAX_MONITOR_WINDOWS`], so a held key cannot open windows without
    /// end.
    #[test]
    fn the_clone_button_stops_at_the_window_limit() {
        use openlab_core::stage_link::MonitorUi;
        let mut h = greeted(&["D1"]);
        send(&mut h, stages_msg(vec![watched(1, Some("D1"))]));
        for _ in 0..MAX_MONITOR_WINDOWS + 5 {
            ui(&mut h, 1, 0, MonitorUi::Clone);
        }
        assert_eq!(windows_of(&mut h, 1).len(), MAX_MONITOR_WINDOWS);
    }

    /// #757 flows: what the operator does to a window is told to the engine (the first change at
    /// once, a window going with its last place), a window opens where the engine remembers
    /// (Float too), and one remembered off the connected screens opens fully on one.
    #[test]
    fn a_monitor_reports_its_place_and_opens_where_the_engine_remembers_it() {
        use openlab_core::stage_link::MonitorUi;
        let mut h = greeted(&["D1"]);
        h.platform.screens = vec![[0, 0, 1440, 875]];
        send(&mut h, stages_msg(vec![watched(1, Some("D1"))]));
        // The first placing (the platform's own) tells nothing; a move does.
        let mut out = Vec::new();
        h.handle(
            ToStage::MonitorUi {
                stage: id(1),
                window: 0,
                action: MonitorUi::Frame {
                    x: 10,
                    y: 20,
                    width: 640,
                    height: 360,
                },
            },
            &mut out,
        );
        h.step(None, &mut out);
        assert!(layouts(&out).is_empty(), "the first sight is not a move");
        let mut out = Vec::new();
        h.handle(
            ToStage::MonitorUi {
                stage: id(1),
                window: 0,
                action: MonitorUi::Frame {
                    x: 30,
                    y: 40,
                    width: 500,
                    height: 300,
                },
            },
            &mut out,
        );
        h.handle(
            ToStage::MonitorUi {
                stage: id(1),
                window: 0,
                action: MonitorUi::Float { on: true },
            },
            &mut out,
        );
        h.step(None, &mut out);
        let told = layouts(&out);
        assert_eq!(
            told,
            [MonitorLayout {
                float: true,
                x: 30,
                y: 40,
                width: 500,
                height: 300
            }],
            "one report for the drag and the tick"
        );
        // Another move, then the window closes at once: its last place is said before.
        let mut out = Vec::new();
        h.handle(
            ToStage::MonitorUi {
                stage: id(1),
                window: 0,
                action: MonitorUi::Frame {
                    x: 70,
                    y: 80,
                    width: 500,
                    height: 300,
                },
            },
            &mut out,
        );
        h.handle(
            ToStage::MonitorUi {
                stage: id(1),
                window: 0,
                action: MonitorUi::Close,
            },
            &mut out,
        );
        assert_eq!(
            layouts(&out).last().map(|l| (l.x, l.y, l.float)),
            Some((70, 80, true))
        );
        assert_eq!(monitor_closed(&out), [id(1)]);
        // Asked for again with that layout: it opens there, floating.
        let remembered = MonitorLayout {
            float: true,
            x: 70,
            y: 80,
            width: 500,
            height: 300,
        };
        let mut again = watched(1, Some("D1"));
        again.out.monitor_layout = Some(remembered);
        send(&mut h, stages_msg(vec![stage(1, Some("D1"), false)]));
        send(&mut h, stages_msg(vec![again]));
        let w = windows_of(&mut h, 1)[0];
        assert_eq!(w.frame, Some([70, 80, 500, 300]));
        assert!(w.float && w.above);
        assert_eq!(
            h.platform.windows[&(id(1), 0)],
            MonitorOpen {
                float: true,
                above: true,
                frame: Some([70, 80, 500, 300])
            },
            "opened as remembered"
        );
        // Remembered on a display that is gone: opens whole on the connected one.
        let mut off = watched(2, Some("D1"));
        off.out.monitor_layout = Some(MonitorLayout {
            float: false,
            x: 5000,
            y: -300,
            width: 640,
            height: 360,
        });
        send(&mut h, stages_msg(vec![stage(1, Some("D1"), false), off]));
        assert_eq!(windows_of(&mut h, 2)[0].frame, Some([800, 0, 640, 360]));
        // Windows open as they were remembered are not reported as moved.
        let mut out = Vec::new();
        h.step(None, &mut out);
        assert!(
            layouts(&out).is_empty(),
            "an opening where it was remembered tells nothing"
        );
    }

    fn routed(
        id: u8,
        size: (u32, u32),
        rotation: u16,
        scaling: RouteScaling,
        display: Option<&str>,
    ) -> RouteOutput {
        RouteOutput {
            id: route_id(id),
            width: size.0,
            height: size.1,
            rotation,
            scaling,
            rear: false,
            display: display.map(Into::into),
            partial: None,
            guide: None,
        }
    }

    fn region(route: u8, x: u32, width: u32) -> openlab_core::stage_link::RegionOutput {
        openlab_core::stage_link::RegionOutput {
            blend: [0; 4],
            blend_auto: false,
            route: route_id(route),
            x,
            y: 0,
            width,
            height: 1080,
            grid: None,
            warp: None,
        }
    }

    /// The G4 stage: 3840 x 1080, region A (left half) on route 1 on D1, region B (right half)
    /// on route 2 on D2, keeping black as `keep_black` says.
    fn split_stage(keep_black: bool) -> ToStage {
        let (stages, routes) = split_parts(keep_black);
        ToStage::Stages { stages, routes }
    }

    fn split_parts(keep_black: bool) -> (Vec<StageOutput>, Vec<RouteOutput>) {
        (
            vec![StageOutput {
                blend_gamma: openlab_core::stage_link::gamma_millis(
                    openlab_core::BlendGamma::default(),
                ),
                mask: None,
                id: id(1),
                width: 3840,
                height: 1080,
                regions: vec![region(1, 0, 1920), region(2, 1920, 1920)],
                keep_black,
                stack: 0,
                monitor: None,
                monitor_layout: None,
            }],
            vec![
                routed(1, (1920, 1080), 0, RouteScaling::Fill, Some("D1")),
                routed(2, (1920, 1080), 0, RouteScaling::Fill, Some("D2")),
            ],
        )
    }

    fn near(a: [f64; 2], b: [f64; 2]) -> bool {
        (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9
    }

    /// G8: a region fills its route whatever its size: a 960 x 1080 region's corners land on the
    /// corners of a 1920 x 1080 route filling a display of its shape.
    #[test]
    fn a_region_fills_its_route() {
        let place = Placement {
            region: [960, 0, 960, 1080],
            route: (1920, 1080),
            rotation: 0,
            scaling: RouteScaling::Fill,
            mirror: false,
            screen: None,
            part: WHOLE_DISPLAY,
        };
        let size = (1920, 1080);
        assert!(near(place.map(size, [960.0, 0.0]), [0.0, 0.0]));
        assert!(near(place.map(size, [1920.0, 1080.0]), [1.0, 1.0]));
        assert!(near(place.map(size, [1440.0, 540.0]), [0.5, 0.5]));
        assert_eq!(place.dest(size), [0.0, 0.0, 1.0, 1.0]);
    }

    /// #842 V3: a route on the right half of a 3840 x 1080 display lands in that half as though
    /// it were a whole display of 1920 x 1080 (its scaling worked out on the part), and what a
    /// scaling overhangs is cut at the part's edges, never reaching the other half.
    #[test]
    fn a_route_on_a_part_of_a_display_is_put_there_as_on_a_whole_display() {
        let on = |scaling| Placement {
            region: [0, 0, 1920, 1080],
            route: (1920, 1080),
            rotation: 0,
            scaling,
            mirror: false,
            screen: Some((960, 1080)),
            part: [0.5, 0.0, 1.0, 1.0],
        };
        let size = (3840, 1080);
        // Stretched, it fills the part exactly.
        assert_eq!(on(RouteScaling::Stretch).dest(size), [0.5, 0.0, 1.0, 1.0]);
        assert!(near(
            on(RouteScaling::Stretch).map(size, [960.0, 540.0]),
            [0.75, 0.5]
        ));
        // Fit: as wide as the 960 wide part, bars above and below inside it.
        let fit = on(RouteScaling::Fit).dest(size);
        assert_eq!((fit[0], fit[2]), (0.5, 1.0));
        assert!(fit[1] > 0.0 && fit[3] < 1.0, "{fit:?}");
        // Centre: 1920 wide on a 960 wide part overhangs on both sides, past the display's
        // middle; `lands` cuts it at the part.
        let centre = on(RouteScaling::Centre);
        assert!(centre.dest(size)[0] < 0.5, "{:?}", centre.dest(size));
        assert_eq!(centre.lands(size), [0.5, 0.0, 1.0, 1.0]);
        // A whole-display placement lands where it is.
        assert_eq!(
            Placement::whole(1920, 1080).lands((1920, 1080)),
            [0.0, 0.0, 1.0, 1.0]
        );
    }

    /// R5: a 1920 x 1080 route on a 1280 x 1024 display. Centre: one route pixel per display
    /// pixel, cut off at every edge. Fit: as wide as the display, black above and below.
    /// Stretch: the display's shape. Fill: covering, the sides cut off.
    #[test]
    fn each_scaling_puts_the_route_on_its_display_as_it_says() {
        let at = |scaling| {
            Placement {
                region: [0, 0, 1920, 1080],
                route: (1920, 1080),
                rotation: 0,
                scaling,
                mirror: false,
                screen: None,
                part: WHOLE_DISPLAY,
            }
            .dest((1280, 1024))
        };
        let centre = at(RouteScaling::Centre);
        assert!(centre[0] < 0.0 && centre[2] > 1.0, "{centre:?}");
        assert!((centre[2] - centre[0] - 1920.0 / 1280.0).abs() < 1e-9);
        assert!((centre[3] - centre[1] - 1080.0 / 1024.0).abs() < 1e-9);
        let fit = at(RouteScaling::Fit);
        assert_eq!((fit[0], fit[2]), (0.0, 1.0));
        assert!(
            fit[1] > 0.0 && fit[3] < 1.0,
            "black above and below: {fit:?}"
        );
        assert!((fit[3] - fit[1] - 720.0 / 1024.0).abs() < 1e-9);
        assert_eq!(at(RouteScaling::Stretch), [0.0, 0.0, 1.0, 1.0]);
        let fill = at(RouteScaling::Fill);
        assert_eq!((fill[1], fill[3]), (0.0, 1.0));
        assert!(
            fill[0] < 0.0 && fill[2] > 1.0,
            "the sides cut off: {fill:?}"
        );
        assert!((fill[2] - fill[0] - (1024.0 * 1920.0 / 1080.0) / 1280.0).abs() < 1e-9);
        // Drawn smaller (a probe), the display's own size still decides: centre is the same.
        let on_display = Placement {
            region: [0, 0, 1920, 1080],
            route: (1920, 1080),
            rotation: 0,
            scaling: RouteScaling::Centre,
            mirror: false,
            screen: Some((1280, 1024)),
            part: WHOLE_DISPLAY,
        };
        assert_eq!(on_display.dest((640, 512)), centre);
    }

    /// R6: a quarter turn is clockwise: the route's top edge runs down the display's right side;
    /// 180 turns it upside down; 270 takes the top edge down the left side. A turned 1920 x
    /// 1080 route fills a portrait 1080 x 1920 display.
    #[test]
    fn a_route_turns_clockwise_by_its_rotation() {
        let turned = |rotation| Placement {
            region: [0, 0, 1920, 1080],
            route: (1920, 1080),
            rotation,
            scaling: RouteScaling::Fill,
            mirror: false,
            screen: None,
            part: WHOLE_DISPLAY,
        };
        let portrait = (1080, 1920);
        let q = turned(90);
        assert_eq!(q.dest(portrait), [0.0, 0.0, 1.0, 1.0]);
        assert!(
            near(q.map(portrait, [0.0, 0.0]), [1.0, 0.0]),
            "top left to top right"
        );
        assert!(
            near(q.map(portrait, [1920.0, 0.0]), [1.0, 1.0]),
            "top edge down the right"
        );
        assert!(near(q.map(portrait, [0.0, 1080.0]), [0.0, 0.0]));
        let h = turned(180);
        assert!(near(h.map((1920, 1080), [0.0, 0.0]), [1.0, 1.0]));
        let t = turned(270);
        assert!(near(t.map(portrait, [0.0, 0.0]), [0.0, 1.0]));
        assert!(near(t.map(portrait, [1920.0, 0.0]), [0.0, 0.0]));
        let none = turned(0);
        assert!(near(none.map((1920, 1080), [1920.0, 0.0]), [1.0, 0.0]));
    }

    /// G4, V1c: a stage with two regions on two routes on two displays is drawn on both, each
    /// display its own part, and keeping black covers both; with keep-black off and nothing
    /// playing, both show nothing. Each route reports its own state.
    #[test]
    fn a_stage_split_over_two_routes_draws_each_part_on_its_display() {
        let mut h = greeted(&["D1", "D2"]);
        let out = send(&mut h, split_stage(true));
        let shown = |d: &str| RouteState::Shown { display: d.into() };
        let got: Vec<(RouteId, RouteState)> = out
            .iter()
            .filter_map(|m| match m {
                FromStage::RouteStatus { route, state } => Some((*route, state.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            got,
            [(route_id(1), shown("D1")), (route_id(2), shown("D2"))]
        );
        assert_eq!(h.platform.shown["D1"], [id(1)]);
        assert_eq!(h.platform.shown["D2"], [id(1)]);
        assert_eq!(h.platform.places["D1"][0].region, [0, 0, 1920, 1080]);
        assert_eq!(h.platform.places["D2"][0].region, [1920, 0, 1920, 1080]);
        // Keep-black off with nothing playing: both displays go back to the desktop at once.
        let out = send(&mut h, split_stage(false));
        assert!(h.platform.shown.is_empty(), "{:?}", h.platform.shown);
        assert_eq!(
            out.iter()
                .filter(|m| matches!(
                    m,
                    FromStage::RouteStatus {
                        state: RouteState::Hidden,
                        ..
                    }
                ))
                .count(),
            2
        );
    }

    /// VID-08: a region's warp from the link is drawn through its triangles; one that cannot be
    /// drawn (mesh splits not a power of two, the wrong number of points, a point off its route,
    /// an unknown kind) is drawn unwarped with one warning naming the region, and the other
    /// region keeps its warp. Never a panic.
    #[test]
    fn a_bad_warp_from_the_link_is_drawn_unwarped_with_a_warning() {
        use openlab_core::stage_link::RegionWarp;
        use openlab_core::{Warp, WarpKind};
        let mut good = Warp::identity(2, 1);
        good.points[3] = [400_000, 100_000];
        let drawn = good.triangles(WarpKind::Perspective).len();
        assert!(drawn > 2 * 6, "a mesh finer than 1 x 1 is cut into pieces");
        let good = RegionWarp::of(&good, WarpKind::Perspective);
        assert_eq!(good.points.len(), 6, "the nodes only");
        let bad = [
            RegionWarp {
                columns: 3,
                ..good.clone()
            },
            RegionWarp {
                points: good.points[..5].to_vec(),
                ..good.clone()
            },
            RegionWarp {
                points: vec![[2_000_000, 0]; 6],
                ..good.clone()
            },
            RegionWarp {
                kind: WarpKind::Unknown,
                ..good.clone()
            },
        ];
        for bad in bad {
            let mut h = greeted(&["D1", "D2"]);
            let (mut stages, routes) = split_parts(true);
            stages[0].regions[0].warp = Some(good.clone());
            stages[0].regions[1].warp = Some(bad.clone());
            let out = send(&mut h, ToStage::Stages { stages, routes });
            let warned = logs(&out);
            assert_eq!(warned.len(), 1, "{bad:?}: {warned:?}");
            assert!(
                warned[0].0 == LinkLevel::Warn && warned[0].1.contains("region 2"),
                "{warned:?}"
            );
            assert_eq!(h.platform.warps["D1"], [drawn], "A warped");
            assert_eq!(h.platform.warps["D2"], [0], "B unwarped");
            assert_eq!(h.platform.shown["D2"], [id(1)], "B still drawn");
        }
    }

    /// G5, G7, R9: a region whose route is taken away (none, removed, or the route itself
    /// removed) leaves that display: its window closes; the other display keeps its part.
    #[test]
    fn a_region_off_its_route_leaves_that_display_only() {
        let mut h = greeted(&["D1", "D2"]);
        send(&mut h, split_stage(true));
        let (mut stages, mut routes) = split_parts(true);
        stages[0].regions.pop();
        send(
            &mut h,
            ToStage::Stages {
                stages: stages.clone(),
                routes: routes.clone(),
            },
        );
        assert_eq!(h.platform.shown["D1"], [id(1)]);
        assert!(
            !h.platform.shown.contains_key("D2"),
            "D2 back to the desktop"
        );
        assert_eq!(h.states.get(&route_id(2)), Some(&RouteState::Hidden));
        routes.pop();
        send(&mut h, ToStage::Stages { stages, routes });
        assert_eq!(h.platform.shown["D1"], [id(1)]);
        assert!(
            !h.states.contains_key(&route_id(2)),
            "a removed route has no state"
        );
    }

    /// R7: a route moved to another display takes its picture with it at once; the picture's
    /// run is untouched.
    #[test]
    fn a_route_moved_to_another_display_takes_its_picture_with_it() {
        let mut h = greeted(&["D1", "D2"]);
        let one = |display| ToStage::Stages {
            stages: vec![stage(1, None, true).out],
            routes: vec![routed(
                1,
                (1920, 1080),
                0,
                RouteScaling::Fill,
                Some(display),
            )],
        };
        send(&mut h, one("D1"));
        load(&mut h, 7, 1);
        clock(&mut h, 0);
        play(&mut h, 7, 0);
        clock(&mut h, 500);
        assert_eq!(h.platform.pictures_drawn["D1"], [7]);
        send(&mut h, one("D2"));
        assert!(!h.platform.shown.contains_key("D1"));
        assert_eq!(h.platform.pictures_drawn["D2"], [7]);
        assert_eq!(cues(&mut h, 1)[0].1, 0.5, "at its current point");
    }

    /// A failed display fails only the routes on it.
    #[test]
    fn a_failed_display_fails_only_its_routes() {
        let mut h = greeted(&["D1", "D2"]);
        h.platform.fail = true;
        let out = send(&mut h, split_stage(true));
        assert!(out.iter().all(|m| !matches!(
            m,
            FromStage::RouteStatus {
                state: RouteState::Shown { .. },
                ..
            }
        )));
        h.platform.fail = false;
        let (stages, mut routes) = split_parts(true);
        routes[1].display = Some("D9".into());
        let out = send(&mut h, ToStage::Stages { stages, routes });
        let got: Vec<(RouteId, RouteState)> = out
            .iter()
            .filter_map(|m| match m {
                FromStage::RouteStatus { route, state } => Some((*route, state.clone())),
                _ => None,
            })
            .collect();
        assert!(got.contains(&(
            route_id(1),
            RouteState::Shown {
                display: "D1".into()
            }
        )));
        assert!(got.contains(&(
            route_id(2),
            RouteState::DisplayMissing {
                display: "D9".into()
            }
        )));
    }

    /// The display with the menu bar is the main one; without one known, the first listed.
    #[test]
    fn the_display_with_the_menu_bar_is_the_main_one() {
        let mut h = host(&["D1", "D2"]);
        h.platform.menu_bar = Some("D2".into());
        let out = send(
            &mut h,
            ToStage::Hello {
                version: LINK_VERSION,
                effects: true,
            },
        );
        let main: Vec<(String, bool)> = out
            .iter()
            .find_map(|m| match m {
                FromStage::Displays { displays } => {
                    Some(displays.iter().map(|d| (d.id.clone(), d.main)).collect())
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(main, [("D1".into(), false), ("D2".into(), true)]);
    }

    /// V1: keep-black unticked on a stage over two displays takes each window down once, with
    /// nothing drawn first; ticked again, each comes back once, drawn black.
    #[test]
    fn keep_black_off_and_on_changes_each_window_once() {
        let mut h = greeted(&["D1", "D2"]);
        send(&mut h, split_stage(true));
        let (presents, closes) = (h.platform.presents, h.platform.closes);
        send(&mut h, split_stage(false));
        assert_eq!(
            h.platform.presents, presents,
            "nothing drawn on the way down"
        );
        assert_eq!(h.platform.closes, closes + 2, "each window down once");
        let closes = h.platform.closes;
        send(&mut h, split_stage(true));
        assert_eq!(h.platform.presents, presents + 2, "each drawn once");
        assert_eq!(
            h.platform.closes, closes,
            "nothing taken down on the way up"
        );
        assert_eq!(h.platform.shown["D1"], [id(1)]);
        assert_eq!(h.platform.shown["D2"], [id(1)]);
    }

    /// The split stage with keep-black as given and guides on the routes named (by number),
    /// each with its name and a colour of its own.
    fn guided(keep_black: bool, on: &[u8]) -> ToStage {
        let (stages, mut routes) = split_parts(keep_black);
        for (n, r) in (1u8..).zip(&mut routes) {
            r.guide = on
                .contains(&n)
                .then(|| openlab_core::stage_link::RouteGuide {
                    name: format!("Output {n}"),
                    colour: openlab_core::GuideColour([n, 200, 255]),
                });
        }
        ToStage::Stages { stages, routes }
    }

    fn guide_names(h: &Host<Fake>, display: &str) -> Vec<String> {
        (h.platform.guides.get(display).into_iter().flatten())
            .map(|g| g.name.clone())
            .collect()
    }

    /// #821 GD1, GD2: a route with guides on is shown on its display with nothing else to draw
    /// (no black, no picture): the display draws its guides alone, named and coloured as sent,
    /// placed as the route's whole raster. Another route's display is untouched. Guides off
    /// again take the window down at once (the desktop is back); each route's guides come and
    /// go alone.
    #[test]
    fn a_route_with_guides_on_is_shown_with_them_alone_and_hidden_when_they_go() {
        let mut h = greeted(&["D1", "D2"]);
        let out = send(&mut h, guided(false, &[2]));
        assert!(states(&out).contains(&(
            id(2),
            RouteState::GuidesOnly {
                display: "D2".into()
            }
        )));
        assert!(states(&out).contains(&(id(1), RouteState::Hidden)));
        assert!(!h.platform.shown.contains_key("D1"), "D1 untouched");
        assert_eq!(
            h.platform.shown["D2"],
            Vec::<StageId>::new(),
            "no stage drawn"
        );
        assert_eq!(guide_names(&h, "D2"), ["Output 2"]);
        let g = &h.platform.guides["D2"][0];
        assert_eq!(g.colour, [2, 200, 255]);
        assert_eq!(g.place.region, [0, 0, 1920, 1080]);
        assert_eq!(g.place.route, (1920, 1080));
        // Both on: each display its own.
        send(&mut h, guided(false, &[1, 2]));
        assert_eq!(guide_names(&h, "D1"), ["Output 1"]);
        assert_eq!(guide_names(&h, "D2"), ["Output 2"]);
        // Output 2 off: D2's window goes, D1 keeps its guides.
        let closes = h.platform.closes;
        let out = send(&mut h, guided(false, &[1]));
        assert!(states(&out).contains(&(id(2), RouteState::Hidden)));
        assert_eq!(h.platform.closes, closes + 1);
        assert!(!h.platform.shown.contains_key("D2"));
        assert_eq!(guide_names(&h, "D1"), ["Output 1"]);
    }

    /// #821 GD5, GD6: guides on a route keeping black, or with a picture playing, are drawn over
    /// what the route shows; off again, the black (or picture) stays with no window taken down
    /// in between, and the picture plays on.
    #[test]
    fn guides_draw_over_black_and_pictures_and_leave_them_as_they_were() {
        let mut h = greeted(&["D1", "D2"]);
        send(&mut h, guided(true, &[]));
        load(&mut h, 7, 1);
        clock(&mut h, 0);
        play(&mut h, 7, 0);
        clock(&mut h, 500);
        let closes = h.platform.closes;
        let out = send(&mut h, guided(true, &[1]));
        assert!(
            !states(&out)
                .iter()
                .any(|(_, s)| matches!(s, RouteState::GuidesOnly { .. })),
            "a route that shows black or a picture is not guides-only"
        );
        assert_eq!(h.platform.shown["D1"], [id(1)], "the stage under them");
        assert_eq!(h.platform.pictures_drawn["D1"], [7]);
        assert_eq!(guide_names(&h, "D1"), ["Output 1"]);
        clock(&mut h, 1000);
        send(&mut h, guided(true, &[]));
        assert_eq!(h.platform.closes, closes, "no window down on the way");
        assert_eq!(h.platform.shown["D1"], [id(1)]);
        assert!(guide_names(&h, "D1").is_empty());
        assert_eq!(cues(&mut h, 1)[0].1, 1.0, "the picture ran on underneath");
    }

    /// #821 GD13: guides on a route whose display is unplugged draw nothing and fail nothing
    /// (the route says its display is missing); the display back, they are drawn at once.
    /// The app gone takes them down with every window.
    #[test]
    fn guides_wait_for_their_display_and_go_with_the_app() {
        let mut h = greeted(&["D1", "D2"]);
        send(&mut h, guided(false, &[1]));
        let mut out = Vec::new();
        h.platform.displays.retain(|d| d.id != "D1");
        h.displays_changed(&mut out);
        assert!(states(&out).contains(&(
            id(1),
            RouteState::DisplayMissing {
                display: "D1".into()
            }
        )));
        assert!(!h.platform.guides.contains_key("D1"));
        out.clear();
        h.platform.displays.push(display("D1"));
        h.displays_changed(&mut out);
        assert!(states(&out).contains(&(
            id(1),
            RouteState::GuidesOnly {
                display: "D1".into()
            }
        )));
        assert_eq!(guide_names(&h, "D1"), ["Output 1"]);
        send(
            &mut h,
            ToStage::App {
                connected: false,
                pid: None,
            },
        );
        assert!(!h.platform.guides.contains_key("D1"));
    }

    /// #821 GD4: a guide's lines are a few display pixels thick whatever the route's size and
    /// however small a probe draws it; the outline lies on the route's edges and the centre
    /// lines cross at its middle; the name sits in the top left quarter, held to its width.
    #[test]
    fn a_guide_is_drawn_on_the_routes_edges_at_a_display_thickness() {
        let guide = |route: (u32, u32), screen| Guide {
            route: route_id(1),
            name: "Output 1".into(),
            colour: [0, 200, 255],
            place: Placement {
                region: [0, 0, route.0, route.1],
                route,
                rotation: 0,
                scaling: RouteScaling::Stretch,
                mirror: false,
                screen: Some(screen),
                part: WHOLE_DISPLAY,
            },
        };
        let g = guide((1920, 1080), (1920, 1080));
        let quads = g.quads((1920, 1080));
        let rect = |l, t, r, b| [[l, t], [r, t], [l, b], [r, b]];
        assert_eq!(
            quads[0],
            rect(0.0, 0.0, 1920.0, 3.0),
            "top outline, 3 pixels on 1080 lines"
        );
        assert_eq!(quads[3], rect(1917.0, 0.0, 1920.0, 1080.0), "right outline");
        assert_eq!(
            quads[4],
            rect(0.0, 538.5, 1920.0, 541.5),
            "horizontal centre line"
        );
        // Five marks, each two diameters and a ring.
        assert_eq!(quads.len(), 6 + 5 * (2 + GUIDE_RING_STEPS as usize));
        // The first corner's ring is centred on the corner itself (the route's edge cuts it to
        // a quarter): round, 49.68 pixels (0.046 of the short side) across its radius.
        let ring = &quads[8];
        let radius = 1080.0 * GUIDE_MARK_RADIUS;
        assert!((ring[0][0] - radius).abs() < 1e-9 && ring[0][1].abs() < 1e-9);
        assert!((ring[2][0] - (radius - 3.0)).abs() < 1e-9, "3 pixels thick");
        // Its two diagonals run corner to corner of a square a little past the circle, at 45
        // degrees on the display: the first from top left to bottom right.
        let reach = radius * GUIDE_MARK_REACH;
        let d = &quads[6];
        let mid = |a: [f64; 2], b: [f64; 2]| [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
        let (start, end) = (mid(d[0], d[2]), mid(d[1], d[3]));
        assert!((start[0] + reach).abs() < 1e-9 && (start[1] + reach).abs() < 1e-9);
        assert!((end[0] - reach).abs() < 1e-9 && (end[1] - reach).abs() < 1e-9);
        let across = ((d[0][0] - d[2][0]).powi(2) + (d[0][1] - d[2][1]).powi(2)).sqrt();
        assert!(
            (across - 3.0).abs() < 1e-9,
            "3 pixels thick across the line"
        );
        // Drawn smaller (a probe) the quads are the same in route pixels.
        assert_eq!(g.quads((960, 540)), quads);
        // A route of twice the display's pixels, stretched onto it: twice the route pixels.
        let big = guide((3840, 2160), (1920, 1080));
        assert_eq!(big.quads((1920, 1080))[0], rect(0.0, 0.0, 3840.0, 6.0));
        assert_eq!(g.label_height((1920, 1080)), 65);
        assert_eq!(
            big.label_height((1920, 1080)),
            65,
            "the same on the display"
        );
        let [l, t, r, b] = g.label_box((1920, 1080), (260, 65));
        assert_eq!([l, t, r, b], [350.0, 237.5, 610.0, 302.5]);
        // A long name is held to its quarter's width, its shape kept.
        let [l, _, r, _] = g.label_box((1920, 1080), (4000, 65));
        assert!((r - l - 768.0).abs() < 1e-9, "{l} {r}");
        // A tiny route on a big display: the name is never under its least height.
        assert_eq!(
            guide((8, 8), (8, 8)).label_height((8, 8)),
            GUIDE_LABEL_LEAST_PX
        );
    }

    /// #887: the name is never turned with the route and never mirrored: whatever the route's
    /// rotation and rear projection, the name's top left corner lands up and to the left of its
    /// bottom right on the display, its width along the display's x and its height up and down;
    /// it sits where the route's top left quarter lands.
    #[test]
    fn the_guides_name_reads_upright_on_the_display_however_the_route_is_turned_or_mirrored() {
        let guide = |rotation, mirror| Guide {
            route: route_id(1),
            name: "Built-in Display".into(),
            colour: [0, 200, 255],
            place: Placement {
                region: [0, 0, 1920, 1080],
                route: (1920, 1080),
                rotation,
                scaling: RouteScaling::Fit,
                mirror,
                screen: Some((1920, 1920)),
                part: WHOLE_DISPLAY,
            },
        };
        let target = (1920, 1920);
        for rotation in [0, 90, 180, 270] {
            for mirror in [false, true] {
                let g = guide(rotation, mirror);
                let height = g.label_height(target);
                let drawn = (height * 3, height);
                let quad = g.label_quad(target, drawn);
                let at = quad.map(|c| g.place.map(target, c));
                // Top left, top right, bottom left, bottom right as the display has them.
                assert!(
                    at[0][0] < at[1][0] && (at[0][1] - at[1][1]).abs() < 1e-9,
                    "{rotation} {mirror}: {at:?}"
                );
                assert!(
                    at[0][1] < at[2][1] && (at[0][0] - at[2][0]).abs() < 1e-9,
                    "{rotation} {mirror}: {at:?}"
                );
                // As many display pixels wide and high as it was drawn (nothing stretched).
                let (w, h) = (
                    (at[1][0] - at[0][0]) * 1920.0,
                    (at[2][1] - at[0][1]) * 1920.0,
                );
                assert!((w / h - 3.0).abs() < 1e-6, "{rotation} {mirror}: {w} x {h}");
                assert!(
                    (h - f64::from(height)).abs() < 1e-6,
                    "{rotation} {mirror}: {h}"
                );
            }
        }
        // Where it sits: the route's top left quarter's centre, turned with the route.
        let g = guide(90, false);
        let drawn = (g.label_height(target) * 3, g.label_height(target));
        let at = g.label_quad(target, drawn).map(|c| g.place.map(target, c));
        let centre = [(at[0][0] + at[3][0]) / 2.0, (at[0][1] + at[3][1]) / 2.0];
        let quarter = g.place.map(target, [1920.0 * 0.25, 1080.0 * 0.25]);
        assert!((centre[0] - quarter[0]).abs() < 1e-9 && (centre[1] - quarter[1]).abs() < 1e-9);
    }

    /// #887: rear projection mirrors the route left to right across its own rectangle on the
    /// display, after the turn; the part of the display it is on is unchanged.
    #[test]
    fn rear_projection_mirrors_the_route_across_its_rectangle_on_the_display() {
        let place = |rotation, mirror| Placement {
            region: [0, 0, 1920, 1080],
            route: (1920, 1080),
            rotation,
            scaling: RouteScaling::Fit,
            mirror,
            screen: Some((1000, 1000)),
            part: WHOLE_DISPLAY,
        };
        let size = (1000, 1000);
        // Fitted, the route fills the display's width and is centred: top left, then bottom right.
        let plain = place(0, false);
        let mirrored = place(0, true);
        let (a, b) = (plain.map(size, [0.0, 0.0]), mirrored.map(size, [0.0, 0.0]));
        assert!(
            (a[0] - 0.0).abs() < 1e-9 && (b[0] - 1.0).abs() < 1e-9,
            "x flips: {a:?} {b:?}"
        );
        assert!((a[1] - b[1]).abs() < 1e-9, "y stays");
        assert_eq!(mirrored.dest(size), plain.dest(size), "the same rectangle");
        // Turned a quarter first: the route's top left lands top right, and mirrored top left.
        let (a, b) = (
            place(90, false).map(size, [0.0, 0.0]),
            place(90, true).map(size, [0.0, 0.0]),
        );
        assert!(
            a[0] > 0.5 && b[0] < 0.5 && (a[1] - b[1]).abs() < 1e-9,
            "{a:?} {b:?}"
        );
    }
}
