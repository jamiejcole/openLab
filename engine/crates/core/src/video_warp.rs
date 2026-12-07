// SPDX-License-Identifier: GPL-3.0-or-later

//! Region warping (VID-08; QLab 5 manual pp. 230-232). A region's picture fills its output
//! route; a warp then moves the corners and inner points of that picture on the route's raster,
//! to correct keystoning or fit a surface. The warp is a mesh of `columns` x `rows` cells (each
//! side 1 to 32, a power of two), held as the control points of a grid of bicubic Bézier patches:
//! `3 * columns + 1` points across by `3 * rows + 1` down, row by row from the top left, each a
//! place on the route in millionths of its width and height from its top left. Every third point
//! each way is a node (a cell's corner); the points between are the patches' handles.
//!
//! How a cell is drawn is the route's [`WarpKind`]: Perspective and Linear use only the nodes
//! (handles follow them in straight lines, [`Warp::straighten`]); Bézier uses all sixteen points
//! of each cell.

use serde::{Deserialize, Serialize};

/// A point's coordinates are in millionths of the route's width and height.
pub const WARP_UNIT: u32 = 1_000_000;
/// Most mesh splits across or down (QLab 5 manual p. 231).
pub const MAX_MESH_SPLITS: u8 = 32;
/// Most warp control points in one workspace, all regions together: four regions at the finest
/// mesh (32 x 32, 9409 points each). Bounds a show file's and the stage link's size
/// and the stage host's drawing.
pub const MAX_WARP_POINTS: usize = 40_000;
/// Most warped regions in one workspace, all stages together. Each is drawn into a texture of its
/// own and then warped, every frame its route is up, in up to [`MAX_WARP_VERTICES`]: this bounds
/// the stage host's work and memory however coarse the meshes are.
pub const MAX_WARPED_REGIONS: usize = 32;
/// The finest a cell of a Linear or Bézier warp is cut into when drawn, across and down, for a
/// 1 x 1 mesh; finer meshes cut each cell less, so a region is never more than about 32 x 32
/// pieces whatever its mesh.
const MOST_PIECES: usize = 32;
/// Most vertices [`Warp::triangles`] gives for one region, whatever its mesh and kind: about
/// [`MOST_PIECES`] pieces each way, two triangles each.
pub const MAX_WARP_VERTICES: usize = MOST_PIECES * MOST_PIECES * 6;

/// How the cells of the regions on one route are warped (QLab 5 manual p. 232). A property of
/// the route: every region on it is drawn the same way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WarpKind {
    /// Each cell is drawn in the perspective its four corners give: a 1 x 1 mesh is a true corner
    /// pin (a keystone correction). The default.
    #[default]
    Perspective,
    /// Each cell is stretched between its corners in straight lines (bilinear).
    Linear,
    /// Each cell is a bicubic Bézier patch of sixteen points: bends smoothly.
    Bezier,
    /// A kind this version does not know (a damaged file); load repairs it to Perspective.
    #[serde(other)]
    Unknown,
}

impl WarpKind {
    pub fn is_default(&self) -> bool {
        *self == Self::Perspective
    }
}

/// A region's warp: its mesh and the place of every control point on its route.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Warp {
    /// Mesh splits across and down: 1, 2, 4, 8, 16 or 32.
    pub columns: u8,
    pub rows: u8,
    /// `(3 * columns + 1) * (3 * rows + 1)` points, row by row from the top left, each
    /// `[x, y]` in millionths of the route from its top left (0 to [`WARP_UNIT`]: the route's
    /// raster).
    pub points: Vec<[u32; 2]>,
    /// The points (indices into `points`) linked to the points of other regions on the route
    /// that sit exactly where they do (QLab 5 manual p. 232): moving one moves them all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked: Vec<u32>,
}

/// A side's points for `splits` cells: three per cell and one more.
pub fn mesh_side(splits: u8) -> usize {
    3 * usize::from(splits) + 1
}

/// Whether `splits` is a mesh's splits along a side: a power of two from 1 to 32.
pub fn splits_ok(splits: u8) -> bool {
    (1..=MAX_MESH_SPLITS).contains(&splits) && splits.is_power_of_two()
}

type P = [f64; 2];

fn lerp(a: P, b: P, t: f64) -> P {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

fn unit(p: P) -> [u32; 2] {
    let f = |v: f64| {
        (v * f64::from(WARP_UNIT))
            .round()
            .clamp(0.0, f64::from(WARP_UNIT)) as u32
    };
    [f(p[0]), f(p[1])]
}

fn frac(p: [u32; 2]) -> P {
    [
        f64::from(p[0]) / f64::from(WARP_UNIT),
        f64::from(p[1]) / f64::from(WARP_UNIT),
    ]
}

/// A grid of points as fractions of the route, `w` across.
#[derive(Clone, Debug)]
struct Grid {
    w: usize,
    h: usize,
    p: Vec<P>,
}

impl Grid {
    fn at(&self, x: usize, y: usize) -> P {
        self.p.get(y * self.w + x).copied().unwrap_or([0.0, 0.0])
    }

    fn set(&mut self, x: usize, y: usize, v: P) {
        let w = self.w;
        if let Some(p) = self.p.get_mut(y * w + x) {
            *p = v;
        }
    }

    fn column(&self, x: usize) -> Vec<P> {
        (0..self.h).map(|y| self.at(x, y)).collect()
    }

    fn from_rows(rows: Vec<Vec<P>>) -> Self {
        let h = rows.len();
        let w = rows.first().map_or(0, Vec::len);
        Self {
            w,
            h,
            p: rows.into_iter().flatten().collect(),
        }
    }

    fn transposed(&self) -> Self {
        Self::from_rows((0..self.w).map(|x| self.column(x)).collect())
    }

    /// Every handle put back on the straight lines between its cell's corners (the bilinear
    /// patch's own Bézier points): what Perspective and Linear keep, so a later Bézier starts
    /// from the shape the nodes give.
    fn straighten(&mut self) {
        let (cols, rows) = ((self.w - 1) / 3, (self.h - 1) / 3);
        for cy in 0..rows {
            for cx in 0..cols {
                let (x0, y0) = (cx * 3, cy * 3);
                let tl = self.at(x0, y0);
                let tr = self.at(x0 + 3, y0);
                let bl = self.at(x0, y0 + 3);
                let br = self.at(x0 + 3, y0 + 3);
                for b in 0..4 {
                    for a in 0..4 {
                        if (a == 0 || a == 3) && (b == 0 || b == 3) {
                            continue;
                        }
                        let (s, t) = (a as f64 / 3.0, b as f64 / 3.0);
                        let v = lerp(lerp(tl, tr, s), lerp(bl, br, s), t);
                        self.set(x0 + a, y0 + b, v);
                    }
                }
            }
        }
    }
}

/// The 3 x 3 projective map taking the unit square's corners (0,0), (1,0), (0,1), (1,1) to
/// `tl`, `tr`, `bl`, `br` (Heckbert's square-to-quad); `None` for a quad with three corners in
/// a line or worse.
fn square_to_quad(tl: P, tr: P, bl: P, br: P) -> Option<[f64; 9]> {
    let (x0, y0) = (tl[0], tl[1]);
    let (x1, y1) = (tr[0], tr[1]);
    let (x2, y2) = (br[0], br[1]);
    let (x3, y3) = (bl[0], bl[1]);
    let sx = x0 - x1 + x2 - x3;
    let sy = y0 - y1 + y2 - y3;
    if sx.abs() < 1e-12 && sy.abs() < 1e-12 {
        return Some([x1 - x0, x2 - x1, x0, y1 - y0, y2 - y1, y0, 0.0, 0.0, 1.0]);
    }
    let (dx1, dx2) = (x1 - x2, x3 - x2);
    let (dy1, dy2) = (y1 - y2, y3 - y2);
    let det = dx1 * dy2 - dx2 * dy1;
    if det.abs() < 1e-15 {
        return None;
    }
    let g = (sx * dy2 - dx2 * sy) / det;
    let h = (dx1 * sy - sx * dy1) / det;
    Some([
        x1 - x0 + g * x1,
        x3 - x0 + h * x3,
        x0,
        y1 - y0 + g * y1,
        y3 - y0 + h * y3,
        y0,
        g,
        h,
        1.0,
    ])
}

fn project(m: &[f64; 9], u: f64, v: f64) -> Option<P> {
    let [a, b, c, d, e, f, g, h, i] = *m;
    let w = g * u + h * v + i;
    if w.abs() < 1e-12 {
        return None;
    }
    Some([(a * u + b * v + c) / w, (d * u + e * v + f) / w])
}

/// A cubic Bézier segment's point at `t`.
fn cubic(p: [P; 4], t: f64) -> P {
    let a = lerp(p[0], p[1], t);
    let b = lerp(p[1], p[2], t);
    let c = lerp(p[2], p[3], t);
    lerp(lerp(a, b, t), lerp(b, c, t), t)
}

/// One cell's place for a point `(s, t)` of it (0 to 1 from its top left) as the kind draws it.
fn cell_point(grid: &Grid, kind: WarpKind, cx: usize, cy: usize, s: f64, t: f64) -> P {
    let (x0, y0) = (cx * 3, cy * 3);
    match kind {
        WarpKind::Bezier => {
            let rows: Vec<P> = (0..4)
                .map(|b| {
                    let row = [0, 1, 2, 3].map(|a| grid.at(x0 + a, y0 + b));
                    cubic(row, s)
                })
                .collect();
            cubic(
                [
                    rows.first().copied().unwrap_or_default(),
                    rows.get(1).copied().unwrap_or_default(),
                    rows.get(2).copied().unwrap_or_default(),
                    rows.get(3).copied().unwrap_or_default(),
                ],
                t,
            )
        }
        WarpKind::Perspective | WarpKind::Unknown => {
            // Continuous perspective: the whole mesh's outer corners give one projective map;
            // each node's distance from where that map puts it is spread bilinearly over its
            // cells. Two cells agree along the edge they share (it depends only on that edge's
            // nodes), a 1 x 1 mesh is a true corner pin, and a finer mesh split from one draws
            // the same picture.
            let (cols, rows) = ((grid.w - 1) / 3, (grid.h - 1) / 3);
            let (cols_f, rows_f) = (cols.max(1) as f64, rows.max(1) as f64);
            let corners = square_to_quad(
                grid.at(0, 0),
                grid.at(grid.w - 1, 0),
                grid.at(0, grid.h - 1),
                grid.at(grid.w - 1, grid.h - 1),
            );
            let base = |u: f64, v: f64| -> P {
                corners.and_then(|m| project(&m, u, v)).unwrap_or_else(|| {
                    let (tl, tr) = (grid.at(0, 0), grid.at(grid.w - 1, 0));
                    let (bl, br) = (grid.at(0, grid.h - 1), grid.at(grid.w - 1, grid.h - 1));
                    lerp(lerp(tl, tr, u), lerp(bl, br, u), v)
                })
            };
            let offset = |nx: usize, ny: usize| -> P {
                let at = grid.at(nx * 3, ny * 3);
                let b = base(nx as f64 / cols_f, ny as f64 / rows_f);
                [at[0] - b[0], at[1] - b[1]]
            };
            let d = lerp(
                lerp(offset(cx, cy), offset(cx + 1, cy), s),
                lerp(offset(cx, cy + 1), offset(cx + 1, cy + 1), s),
                t,
            );
            let b = base((cx as f64 + s) / cols_f, (cy as f64 + t) / rows_f);
            [b[0] + d[0], b[1] + d[1]]
        }
        WarpKind::Linear => {
            let (tl, tr) = (grid.at(x0, y0), grid.at(x0 + 3, y0));
            let (bl, br) = (grid.at(x0, y0 + 3), grid.at(x0 + 3, y0 + 3));
            lerp(lerp(tl, tr, s), lerp(bl, br, s), t)
        }
    }
}

/// One corner of a piece of a warped region as the stage host draws it: where in the region's
/// picture (`uv`, 0 to 1 from its top left) and where on the route (`at`, fractions of the route
/// from its top left), with the perspective weight `q` (1 except for a Perspective cell drawn as
/// two triangles: the texture is read divided by it, which gives the cell's true perspective).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WarpVertex {
    pub uv: [f64; 2],
    pub at: [f64; 2],
    pub q: f64,
}

/// The weights that draw the quad `tl tr bl br` in true perspective as two triangles: for each
/// corner, (its distance to where the diagonals cross + the opposite corner's) / the opposite
/// corner's. All 1 when the diagonals do not cross inside (a quad turned inside out).
fn perspective_weights(tl: P, tr: P, bl: P, br: P) -> [f64; 4] {
    // Diagonals tl-br and tr-bl.
    let d1 = [br[0] - tl[0], br[1] - tl[1]];
    let d2 = [bl[0] - tr[0], bl[1] - tr[1]];
    let cross = d1[0] * d2[1] - d1[1] * d2[0];
    if cross.abs() < 1e-15 {
        return [1.0; 4];
    }
    let w = [tr[0] - tl[0], tr[1] - tl[1]];
    let a = (w[0] * d2[1] - w[1] * d2[0]) / cross;
    let b = (w[0] * d1[1] - w[1] * d1[0]) / cross;
    if !(a > 0.0 && a < 1.0 && b > 0.0 && b < 1.0) {
        return [1.0; 4];
    }
    let len = |v: P| v[0].hypot(v[1]);
    let (l1, l2) = (len(d1), len(d2));
    let (dtl, dbr) = (a * l1, (1.0 - a) * l1);
    let (dtr, dbl) = (b * l2, (1.0 - b) * l2);
    let q = |d: f64, opp: f64| if opp > 1e-15 { (d + opp) / opp } else { 1.0 };
    [q(dtl, dbr), q(dtr, dbl), q(dbl, dtr), q(dbr, dtl)]
}

impl Warp {
    /// The unwarped mesh of `columns` x `rows` cells: the region's picture filling the route.
    pub fn identity(columns: u8, rows: u8) -> Self {
        let (w, h) = (mesh_side(columns), mesh_side(rows));
        let mut points = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                points.push(unit([
                    x as f64 / (w - 1).max(1) as f64,
                    y as f64 / (h - 1).max(1) as f64,
                ]));
            }
        }
        Self {
            columns,
            rows,
            points,
            linked: Vec::new(),
        }
    }

    /// Why this is not a warp a region may have, if it is not: splits a power of two from 1 to
    /// 32, the number of points they need, every point on the route, links naming points it has
    /// in order once each.
    pub fn problem(&self) -> Option<&'static str> {
        if !splits_ok(self.columns) || !splits_ok(self.rows) {
            return Some("mesh splits are 1, 2, 4, 8, 16 or 32");
        }
        if self.points.len() != mesh_side(self.columns) * mesh_side(self.rows) {
            return Some("a warp has three points per mesh split and one more each way");
        }
        if self.points.iter().flatten().any(|v| *v > WARP_UNIT) {
            return Some("a warp point lies on its output route");
        }
        let sorted = self.linked.windows(2).all(|w| w.first() < w.get(1));
        if !sorted
            || self
                .linked
                .iter()
                .any(|i| usize::try_from(*i).map_or(true, |i| i >= self.points.len()))
        {
            return Some("a warp's linked points are its own, each once");
        }
        None
    }

    fn grid(&self) -> Grid {
        Grid {
            w: mesh_side(self.columns),
            h: mesh_side(self.rows),
            p: self.points.iter().map(|p| frac(*p)).collect(),
        }
    }

    fn with_grid(&self, grid: &Grid, columns: u8, rows: u8) -> Self {
        let keep_links = (columns, rows) == (self.columns, self.rows);
        Self {
            columns,
            rows,
            points: grid.p.iter().map(|p| unit(*p)).collect(),
            linked: if keep_links {
                self.linked.clone()
            } else {
                Vec::new()
            },
        }
    }

    /// Whether drawing it changes nothing: one cell at the route's corners, straight.
    pub fn is_identity(&self) -> bool {
        *self == Self::identity(1, 1)
    }

    /// The handles put back in straight lines between the nodes (Perspective and Linear draw
    /// only the nodes; this keeps what a later Bézier starts from the same shape).
    pub fn straighten(&mut self) {
        if self.problem().is_some() {
            return;
        }
        let mut grid = self.grid();
        grid.straighten();
        self.points = grid.p.iter().map(|p| unit(*p)).collect();
    }

    /// The warp with `columns` x `rows` mesh splits (each a power of two from 1 to 32), drawn by
    /// `kind` as before as nearly as the finer or coarser mesh can: a finer mesh puts its new
    /// points where the old warp drew them, so the picture is unchanged; a coarser one keeps the
    /// nodes that stay (and, for Bézier, handles that rebuild the merged cells' outer curves).
    /// Links are dropped when the mesh changes.
    pub fn split(&self, kind: WarpKind, columns: u8, rows: u8) -> Option<Self> {
        if self.problem().is_some() || !splits_ok(columns) || !splits_ok(rows) {
            return None;
        }
        let mut grid = self.grid();
        let mut c = self.columns;
        while c < columns {
            grid = double_across(&grid, kind);
            c *= 2;
        }
        while c > columns {
            grid = halve_across(&grid, kind);
            c /= 2;
        }
        let mut t = grid.transposed();
        let mut r = self.rows;
        while r < rows {
            t = double_across(&t, kind);
            r *= 2;
        }
        while r > rows {
            t = halve_across(&t, kind);
            r /= 2;
        }
        let mut grid = t.transposed();
        if kind != WarpKind::Bezier {
            grid.straighten();
        }
        Some(self.with_grid(&grid, columns, rows))
    }

    /// The node at column `x`, row `y` of the mesh (0 to the splits), as fractions of the route.
    pub fn node(&self, x: usize, y: usize) -> P {
        self.grid().at(x * 3, y * 3)
    }

    /// The pieces the stage host draws the region in, as triangles (three vertices each): a 1 x 1
    /// Perspective warp as two triangles in its true perspective, any other cut into small pieces
    /// along its map (at most about 32 x 32 for the region).
    pub fn triangles(&self, kind: WarpKind) -> Vec<WarpVertex> {
        if self.problem().is_some() {
            return Vec::new();
        }
        let grid = self.grid();
        let (cols, rows) = (usize::from(self.columns), usize::from(self.rows));
        let mut out = Vec::new();
        let uv = |cx: usize, cy: usize, s: f64, t: f64| {
            [(cx as f64 + s) / cols as f64, (cy as f64 + t) / rows as f64]
        };
        if matches!(kind, WarpKind::Perspective | WarpKind::Unknown) && cols * rows == 1 {
            out.reserve(cols * rows * 6);
            for cy in 0..rows {
                for cx in 0..cols {
                    let (x0, y0) = (cx * 3, cy * 3);
                    let tl = grid.at(x0, y0);
                    let tr = grid.at(x0 + 3, y0);
                    let bl = grid.at(x0, y0 + 3);
                    let br = grid.at(x0 + 3, y0 + 3);
                    let [qtl, qtr, qbl, qbr] = perspective_weights(tl, tr, bl, br);
                    let v = |at: P, s: f64, t: f64, q: f64| WarpVertex {
                        uv: uv(cx, cy, s, t),
                        at,
                        q,
                    };
                    let (a, b) = (v(tl, 0.0, 0.0, qtl), v(tr, 1.0, 0.0, qtr));
                    let (c, d) = (v(bl, 0.0, 1.0, qbl), v(br, 1.0, 1.0, qbr));
                    out.extend([a, b, c, b, d, c]);
                }
            }
            return out;
        }
        let pieces = (MOST_PIECES / cols.max(rows)).max(1);
        out.reserve(cols * rows * pieces * pieces * 6);
        for cy in 0..rows {
            for cx in 0..cols {
                // The cell's points, `pieces + 1` each way, worked out once.
                let n = pieces + 1;
                let mut at = Vec::with_capacity(n * n);
                for j in 0..n {
                    for i in 0..n {
                        let (s, t) = (i as f64 / pieces as f64, j as f64 / pieces as f64);
                        at.push(cell_point(&grid, kind, cx, cy, s, t));
                    }
                }
                let corner = |i: usize, j: usize| WarpVertex {
                    uv: uv(cx, cy, i as f64 / pieces as f64, j as f64 / pieces as f64),
                    at: at.get(j * n + i).copied().unwrap_or_default(),
                    q: 1.0,
                };
                for j in 0..pieces {
                    for i in 0..pieces {
                        let (a, b) = (corner(i, j), corner(i + 1, j));
                        let (c, d) = (corner(i, j + 1), corner(i + 1, j + 1));
                        out.extend([a, b, c, b, d, c]);
                    }
                }
            }
        }
        out
    }

    /// Where the warp draws the point `(u, v)` of the region's picture (0 to 1 from its top
    /// left), as fractions of the route.
    pub fn map(&self, kind: WarpKind, u: f64, v: f64) -> P {
        if self.problem().is_some() {
            return [u, v];
        }
        let grid = self.grid();
        let (cols, rows) = (f64::from(self.columns), f64::from(self.rows));
        let (x, y) = ((u * cols).clamp(0.0, cols), (v * rows).clamp(0.0, rows));
        let (cx, cy) = (
            (x.floor() as usize).min(usize::from(self.columns) - 1),
            (y.floor() as usize).min(usize::from(self.rows) - 1),
        );
        cell_point(&grid, kind, cx, cy, x - cx as f64, y - cy as f64)
    }
}

/// Twice as many cells across, the picture drawn as before.
fn double_across(grid: &Grid, kind: WarpKind) -> Grid {
    let cells = (grid.w - 1) / 3;
    let rows: Vec<Vec<P>> = (0..grid.h)
        .map(|y| {
            let mut out = Vec::with_capacity(cells * 6 + 1);
            for c in 0..cells {
                let x0 = c * 3;
                let seg = [0, 1, 2, 3].map(|a| grid.at(x0 + a, y));
                // A node row of a Perspective or Linear mesh: the new node where the cell draws
                // its middle. Handles are straightened afterwards.
                let pieces = match kind {
                    WarpKind::Bezier => split_cubic(seg),
                    _ => {
                        let mid = if y % 3 == 0 {
                            let cy = (y / 3).min(((grid.h - 1) / 3).saturating_sub(1));
                            let t = if y / 3 > cy { 1.0 } else { 0.0 };
                            cell_point(grid, kind, c, cy, 0.5, t)
                        } else {
                            lerp(seg[0], seg[3], 0.5)
                        };
                        let (a, b) = (seg[0], seg[3]);
                        [
                            a,
                            lerp(a, mid, 1.0 / 3.0),
                            lerp(a, mid, 2.0 / 3.0),
                            mid,
                            lerp(mid, b, 1.0 / 3.0),
                            lerp(mid, b, 2.0 / 3.0),
                            b,
                        ]
                    }
                };
                let skip = usize::from(c > 0);
                out.extend(pieces.iter().skip(skip));
            }
            out
        })
        .collect();
    Grid::from_rows(rows)
}

/// A cubic split at its middle (de Casteljau): seven points, the middle one shared.
fn split_cubic(p: [P; 4]) -> [P; 7] {
    let a = lerp(p[0], p[1], 0.5);
    let b = lerp(p[1], p[2], 0.5);
    let c = lerp(p[2], p[3], 0.5);
    let d = lerp(a, b, 0.5);
    let e = lerp(b, c, 0.5);
    let m = lerp(d, e, 0.5);
    [p[0], a, d, m, e, c, p[3]]
}

/// Half as many cells across: every other node kept; Bézier handles rebuilt so two halves split
/// from one curve become that curve again.
fn halve_across(grid: &Grid, kind: WarpKind) -> Grid {
    let cells = (grid.w - 1) / 3;
    if cells < 2 {
        return grid.clone();
    }
    let rows: Vec<Vec<P>> = (0..grid.h)
        .map(|y| {
            let mut out = Vec::with_capacity(cells / 2 * 3 + 1);
            for c in (0..cells).step_by(2) {
                let x0 = c * 3;
                let p0 = grid.at(x0, y);
                let p6 = grid.at(x0 + 6, y);
                let (h1, h2) = if kind == WarpKind::Bezier {
                    let p1 = grid.at(x0 + 1, y);
                    let p5 = grid.at(x0 + 5, y);
                    (
                        [2.0 * p1[0] - p0[0], 2.0 * p1[1] - p0[1]],
                        [2.0 * p5[0] - p6[0], 2.0 * p5[1] - p6[1]],
                    )
                } else {
                    (lerp(p0, p6, 1.0 / 3.0), lerp(p0, p6, 2.0 / 3.0))
                };
                if c == 0 {
                    out.push(p0);
                }
                out.extend([h1, h2, p6]);
            }
            out
        })
        .collect();
    Grid::from_rows(rows)
}

impl Warp {
    /// What a warp a file or message held in a shape no warp has reads as: refused by
    /// [`Warp::problem`], so load drops it with a warning and a command refuses it.
    fn damaged() -> Self {
        Self {
            columns: 0,
            rows: 0,
            points: Vec::new(),
            linked: Vec::new(),
        }
    }

    /// How many control points it holds (what [`MAX_WARP_POINTS`] counts).
    pub fn point_count(&self) -> usize {
        self.points.len()
    }
}

/// A region's `warp` read leniently: anything that is not a warp's shape (a wrong type, a
/// number out of range, a key missing) becomes a warp [`Warp::problem`] refuses, not a file or
/// message that cannot be read at all.
pub(crate) fn lenient_warp<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Warp>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    if value.is_null() {
        return Ok(None);
    }
    Ok(Some(
        serde_json::from_value(value).unwrap_or_else(|_| Warp::damaged()),
    ))
}

/// Every warp point of a workspace's regions, all stages together.
pub fn warp_points<'a>(regions: impl IntoIterator<Item = &'a crate::video::Region>) -> usize {
    regions
        .into_iter()
        .filter_map(|r| r.warp.as_ref())
        .map(Warp::point_count)
        .sum()
}

/// How many of a workspace's regions are warped (what [`MAX_WARPED_REGIONS`] counts).
pub fn warped_regions<'a>(regions: impl IntoIterator<Item = &'a crate::video::Region>) -> usize {
    regions.into_iter().filter(|r| r.warp.is_some()).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: P, b: P) -> bool {
        close_by(a, b, 2e-6)
    }

    fn close_by(a: P, b: P, by: f64) -> bool {
        (a[0] - b[0]).abs() < by && (a[1] - b[1]).abs() < by
    }

    /// The top-right corner pulled in: a 1 x 1 warp.
    fn pinned() -> Warp {
        let mut w = Warp::identity(1, 1);
        if let Some(p) = w.points.get_mut(3) {
            *p = [800_000, 150_000];
        }
        w.straighten();
        w
    }

    fn samples(w: &Warp, kind: WarpKind) -> Vec<P> {
        let mut out = Vec::new();
        for j in 0..=8 {
            for i in 0..=8 {
                out.push(w.map(kind, f64::from(i) / 8.0, f64::from(j) / 8.0));
            }
        }
        out
    }

    #[test]
    fn no_region_is_drawn_in_more_than_the_most_vertices_whatever_its_mesh() {
        for kind in [WarpKind::Perspective, WarpKind::Linear, WarpKind::Bezier] {
            for c in (0..6).map(|n| 1u8 << n) {
                for r in (0..6).map(|n| 1u8 << n) {
                    let w = pinned().split(kind, c, r).unwrap();
                    let n = w.triangles(kind).len();
                    assert!(n <= MAX_WARP_VERTICES, "{kind:?} {c} x {r}: {n} vertices");
                    assert!(
                        n > 0 && n.is_multiple_of(3),
                        "{kind:?} {c} x {r}: {n} vertices"
                    );
                }
            }
        }
    }

    #[test]
    fn the_identity_mesh_draws_the_region_unwarped_and_passes() {
        for (c, r) in [(1, 1), (2, 4), (32, 32)] {
            let w = Warp::identity(c, r);
            assert!(w.problem().is_none());
            assert_eq!(w.points.len(), mesh_side(c) * mesh_side(r));
            for kind in [WarpKind::Perspective, WarpKind::Linear, WarpKind::Bezier] {
                for (s, t) in [(0.0, 0.0), (0.3, 0.7), (1.0, 1.0)] {
                    assert!(close(w.map(kind, s, t), [s, t]), "{kind:?} {c}x{r}");
                }
            }
        }
        assert!(Warp::identity(1, 1).is_identity());
    }

    /// Mesh splits: each step up puts the new points where the warp drew them, so the picture
    /// is unchanged; 1 and 32 are the ends; stepping back down keeps the nodes that stay.
    #[test]
    fn stepping_mesh_splits_up_leaves_the_picture_as_it_was() {
        for kind in [WarpKind::Perspective, WarpKind::Linear, WarpKind::Bezier] {
            let w = pinned();
            let before = samples(&w, kind);
            let mut at = w.clone();
            for n in [2, 4, 8, 16, 32] {
                at = at.split(kind, n, n).expect("splits");
                assert_eq!((at.columns, at.rows), (n, n));
                assert!(at.problem().is_none());
                for (a, b) in samples(&at, kind).iter().zip(&before) {
                    assert!(close(*a, *b), "{kind:?} at {n}: {a:?} vs {b:?}");
                }
            }
            assert!(at.split(kind, 64, 32).is_none(), "32 is the most");
            assert!(at.split(kind, 3, 32).is_none(), "powers of two only");
            // Back down to one cell: the corners are where they were.
            let back = at.split(kind, 1, 1).expect("splits");
            for (i, corner) in [0, 3, 12, 15].into_iter().enumerate() {
                let p = back.points.get(corner).copied();
                let q = w.points.get(corner).copied();
                assert_eq!(p, q, "{kind:?} corner {i}");
            }
            if kind == WarpKind::Bezier {
                // A Bézier split and merged again is the same curve, but for the rounding of
                // each step (well under a pixel of a 1920 route after five).
                for (a, b) in back.points.iter().zip(&w.points) {
                    assert!(close_by(frac(*a), frac(*b), 1e-3), "{a:?} vs {b:?}");
                }
            }
        }
    }

    /// Moving an inner node of a 2 x 2 mesh bends only the cells that share it.
    #[test]
    fn an_inner_point_bends_only_its_own_cells() {
        let mut w = Warp::identity(2, 2);
        let centre = 3 * mesh_side(2) + 3;
        if let Some(p) = w.points.get_mut(centre) {
            *p = [600_000, 500_000];
        }
        w.straighten();
        for kind in [WarpKind::Perspective, WarpKind::Linear] {
            // The corners and edge midpoints stay; the centre moved.
            assert!(close(w.map(kind, 0.0, 0.0), [0.0, 0.0]));
            assert!(close(w.map(kind, 1.0, 0.5), [1.0, 0.5]));
            assert!(close(w.map(kind, 0.5, 0.5), [0.6, 0.5]));
        }
    }

    /// Regression: a finer Perspective mesh is continuous. Each cell once had its own projective
    /// map, so two cells put a point of their shared edge in different places (a seam).
    #[test]
    fn a_perspective_mesh_has_no_seam_between_its_cells() {
        let mut w = pinned().split(WarpKind::Perspective, 2, 2).expect("splits");
        let side = mesh_side(2);
        for (i, at) in [(3 * side + 3, [450_000, 600_000]), (3, [520_000, 120_000])] {
            if let Some(p) = w.points.get_mut(i) {
                *p = at;
            }
        }
        w.straighten();
        let grid = w.grid();
        for k in 0..=10 {
            let t = f64::from(k) / 10.0;
            for cy in 0..2 {
                let left = cell_point(&grid, WarpKind::Perspective, 0, cy, 1.0, t);
                let right = cell_point(&grid, WarpKind::Perspective, 1, cy, 0.0, t);
                assert!(close(left, right), "across at {t}: {left:?} vs {right:?}");
            }
            for cx in 0..2 {
                let up = cell_point(&grid, WarpKind::Perspective, cx, 0, t, 1.0);
                let down = cell_point(&grid, WarpKind::Perspective, cx, 1, t, 0.0);
                assert!(close(up, down), "down at {t}: {up:?} vs {down:?}");
            }
        }
        // Cut into pieces, not one perspective pair a cell.
        assert_eq!(w.triangles(WarpKind::Perspective).len(), 4 * 16 * 16 * 6);
    }

    #[test]
    fn a_perspective_cell_is_drawn_as_two_triangles_in_true_perspective() {
        let w = pinned();
        let tris = w.triangles(WarpKind::Perspective);
        assert_eq!(tris.len(), 6);
        // The diagonals cross off-centre: the weights are not all 1.
        assert!(tris.iter().any(|v| (v.q - 1.0).abs() > 1e-3));
        // The perspective-correct reading of the texture at the quad's centre (where the
        // diagonals cross) is what the projective map gives there.
        let m = square_to_quad([0.0, 0.0], [0.8, 0.15], [0.0, 1.0], [1.0, 1.0]).expect("quad");
        let centre = project(&m, 0.5, 0.5).expect("point");
        assert!(close(w.map(WarpKind::Perspective, 0.5, 0.5), centre));
        // Linear and Bézier cut a 1 x 1 cell into 32 x 32 pieces; a 32 x 32 mesh one per cell.
        assert_eq!(w.triangles(WarpKind::Linear).len(), 32 * 32 * 6);
        let fine = Warp::identity(32, 32);
        assert_eq!(fine.triangles(WarpKind::Bezier).len(), 32 * 32 * 6);
    }

    #[test]
    fn a_warp_no_region_may_have_is_refused() {
        let ok = Warp::identity(2, 1);
        let mut bad = ok.clone();
        bad.columns = 3;
        assert!(bad.problem().is_some(), "not a power of two");
        let mut bad = ok.clone();
        bad.columns = 64;
        assert!(bad.problem().is_some(), "past 32");
        let mut bad = ok.clone();
        bad.points.pop();
        assert!(bad.problem().is_some(), "a point short");
        let mut bad = ok.clone();
        if let Some(p) = bad.points.first_mut() {
            *p = [WARP_UNIT + 1, 0];
        }
        assert!(bad.problem().is_some(), "off the route");
        let mut bad = ok.clone();
        bad.linked = vec![2, 1];
        assert!(bad.problem().is_some(), "links out of order");
        let mut bad = ok;
        bad.linked = vec![9999];
        assert!(bad.problem().is_some(), "a link to no point");
        // Nothing to draw and no panic for a damaged warp.
        assert!(Warp::damaged().triangles(WarpKind::Bezier).is_empty());
        assert_eq!(
            Warp::damaged().map(WarpKind::Linear, 0.25, 0.5),
            [0.25, 0.5]
        );
        assert!(Warp::damaged().split(WarpKind::Linear, 2, 2).is_none());
    }

    #[test]
    fn a_damaged_warp_reads_as_one_that_is_refused() {
        #[derive(Deserialize)]
        struct R {
            #[serde(default, deserialize_with = "lenient_warp")]
            warp: Option<Warp>,
        }
        for text in [
            r#"{"warp":{"columns":-1,"rows":1,"points":[]}}"#,
            r#"{"warp":"nonsense"}"#,
            r#"{"warp":{"columns":1}}"#,
            r#"{"warp":{"columns":1,"rows":1,"points":[[0.5,"x"]]}}"#,
        ] {
            let r: R = serde_json::from_str(text).expect("reads");
            assert!(r.warp.expect("a warp").problem().is_some(), "{text}");
        }
        let r: R = serde_json::from_str(r#"{"warp":null}"#).expect("reads");
        assert!(r.warp.is_none());
    }
}
