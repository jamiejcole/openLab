// SPDX-License-Identifier: GPL-3.0-or-later

//! What the stage editor's parts share: a region's letter and colour, its place on the stage in
//! whole pixels, the arithmetic of a drag on it, and openLab's own test grid (as the stage host
//! draws it on a display) with the picture of it that can be saved.

use eframe::egui::{Color32, Rect, pos2, vec2};
use openlab_core::{MAX_STAGE_PIXELS, Region, RegionProperty};

/// The colours of a stage's regions, as many as it may have; the macOS app's.
const COLOURS: [[u8; 3]; 16] = [
    [46, 84, 204],
    [230, 115, 26],
    [51, 158, 77],
    [153, 64, 179],
    [209, 51, 64],
    [26, 153, 166],
    [191, 158, 13],
    [217, 89, 153],
    [102, 115, 51],
    [89, 128, 230],
    [140, 89, 51],
    [77, 179, 140],
    [179, 77, 115],
    [115, 77, 217],
    [140, 140, 140],
    [242, 153, 102],
];

/// The colour of region `index` of its stage.
pub fn colour(index: usize) -> Color32 {
    let [r, g, b] = COLOURS
        .get(index % COLOURS.len())
        .copied()
        .unwrap_or_default();
    Color32::from_rgb(r, g, b)
}

/// "A" for a stage's first region, then B and on (a stage has at most 16).
pub fn letter(index: usize) -> String {
    let at = u8::try_from(index % 26).unwrap_or(0);
    char::from(b'A' + at).to_string()
}

/// A region's place on its stage, in whole pixels from the top left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

impl Place {
    pub fn of(region: &Region) -> Self {
        Self {
            x: region.x.into(),
            y: region.y.into(),
            width: region.width.into(),
            height: region.height.into(),
        }
    }

    pub fn right(&self) -> i64 {
        self.x.saturating_add(self.width)
    }

    pub fn bottom(&self) -> i64 {
        self.y.saturating_add(self.height)
    }

    pub fn inside(&self, (width, height): (i64, i64)) -> bool {
        self.x >= 0
            && self.y >= 0
            && self.width >= 1
            && self.height >= 1
            && self.right() <= width
            && self.bottom() <= height
    }

    /// As the edit that puts a region there; `None` for a place no stage has.
    pub fn property(&self) -> Option<RegionProperty> {
        Some(RegionProperty::Bounds {
            x: u32::try_from(self.x).ok()?,
            y: u32::try_from(self.y).ok()?,
            width: u32::try_from(self.width).ok()?,
            height: u32::try_from(self.height).ok()?,
            blend: None,
        })
    }
}

/// The sides of a region a drag moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

impl Edges {
    pub fn any(self) -> bool {
        self.left || self.right || self.top || self.bottom
    }
}

/// How a dragged side is held: the stage's size, the other regions, and how near a side must come
/// to a line to snap to it, in stage pixels (`None`: no snapping).
#[derive(Clone, Copy, Debug)]
pub struct Hold<'a> {
    pub stage: (i64, i64),
    pub others: &'a [Place],
    pub snap: Option<f64>,
}

impl Hold<'_> {
    /// Where a side or centre snaps to: the stage's sides and centre lines and the other regions'
    /// sides, across and down.
    fn targets(&self) -> (Vec<i64>, Vec<i64>) {
        let (w, h) = self.stage;
        let mut xs = vec![0, w / 2, w];
        let mut ys = vec![0, h / 2, h];
        for o in self.others {
            xs.extend([o.x, o.right()]);
            ys.extend([o.y, o.bottom()]);
        }
        (xs, ys)
    }

    /// The least shift that puts one of `values` on a target near enough; 0 when none is.
    fn shift(&self, values: &[f64], targets: &[i64]) -> f64 {
        let Some(within) = self.snap else {
            return 0.0;
        };
        values
            .iter()
            .flat_map(|v| targets.iter().map(move |t| *t as f64 - v))
            .filter(|d| d.abs() <= within)
            .min_by(|a, b| a.abs().total_cmp(&b.abs()))
            .unwrap_or(0.0)
    }
}

/// `start` dragged by `(dx, dy)` stage pixels: its sides and centre snap, it never leaves the
/// stage and keeps its size.
pub fn moved(start: Place, dx: f64, dy: f64, hold: Hold<'_>) -> Place {
    let (xs, ys) = hold.targets();
    let (w, h) = (start.width as f64, start.height as f64);
    let mut x = start.x as f64 + dx;
    let mut y = start.y as f64 + dy;
    x += hold.shift(&[x, x + w / 2.0, x + w], &xs);
    y += hold.shift(&[y, y + h / 2.0, y + h], &ys);
    Place {
        x: (x.round() as i64).min(hold.stage.0 - start.width).max(0),
        y: (y.round() as i64).min(hold.stage.1 - start.height).max(0),
        ..start
    }
}

/// `start` with `edges` dragged by `(dx, dy)`: each snaps, none passes the side opposite it, none
/// leaves the stage.
pub fn resized(start: Place, edges: Edges, dx: f64, dy: f64, hold: Hold<'_>) -> Place {
    let (xs, ys) = hold.targets();
    let side = |on: bool, at: i64, by: f64, targets: &[i64], least: i64, most: i64| {
        if !on {
            return at;
        }
        let to = at as f64 + by;
        ((to + hold.shift(&[to], targets)).round() as i64)
            .min(most)
            .max(least)
    };
    let (w, h) = hold.stage;
    let mut left = side(edges.left, start.x, dx, &xs, 0, w - 1);
    let mut right = side(edges.right, start.right(), dx, &xs, 1, w);
    let mut top = side(edges.top, start.y, dy, &ys, 0, h - 1);
    let mut bottom = side(edges.bottom, start.bottom(), dy, &ys, 1, h);
    if right - left < 1 {
        if edges.left {
            left = right - 1;
        } else {
            right = left + 1;
        }
    }
    if bottom - top < 1 {
        if edges.top {
            top = bottom - 1;
        } else {
            bottom = top + 1;
        }
    }
    Place {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    }
}

/// The rectangle drawn from stage point `a` to `b`, cut to the stage; `None` when it is under a
/// pixel either way.
pub fn drawn(a: (f64, f64), b: (f64, f64), stage: (i64, i64)) -> Option<Place> {
    let cut = |v: f64, most: i64| (v.round() as i64).min(most).max(0);
    let (x0, x1) = (cut(a.0.min(b.0), stage.0), cut(a.0.max(b.0), stage.0));
    let (y0, y1) = (cut(a.1.min(b.1), stage.1), cut(a.1.max(b.1), stage.1));
    (x1 > x0 && y1 > y0).then_some(Place {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    })
}

/// An arrow key's step: the region moved, or (`resize`) its right and bottom sides, by `(dx, dy)`
/// pixels, held inside the stage.
pub fn nudged(at: Place, dx: i64, dy: i64, resize: bool, stage: (i64, i64)) -> Place {
    if resize {
        Place {
            width: (at.width + dx).min(stage.0 - at.x).max(1),
            height: (at.height + dy).min(stage.1 - at.y).max(1),
            ..at
        }
    } else {
        Place {
            x: (at.x + dx).min(stage.0 - at.width).max(0),
            y: (at.y + dy).min(stage.1 - at.height).max(0),
            ..at
        }
    }
}

/// The most pixels a saved grid picture may have (the largest stage's would need 256 MB).
const MOST_GRID_PIXELS: u64 = 100_000_000;

/// The test grid of the part `place` of a stage, in stage pixels: the part's outline, the stage's
/// centre lines and a line every 128 pixels from them (wider apart on a stage over 4096 pixels),
/// a few pixels thick. The same bars as the stage host draws.
pub fn grid_bars(stage: (i64, i64), place: Place) -> Vec<Rect> {
    let (w, h) = (stage.0 as f32, stage.1 as f32);
    let part = Rect::from_min_size(
        pos2(place.x as f32, place.y as f32),
        vec2(place.width as f32, place.height as f32),
    );
    let thick = (w.min(h) / 360.0).round().clamp(2.0, 8.0);
    let step = 128.0 * (w.max(h) / 4096.0).ceil().max(1.0);
    let mut out = Vec::new();
    let mut bar = |l: f32, t: f32, r: f32, b: f32| {
        let cut = Rect::from_min_max(pos2(l, t), pos2(r, b)).intersect(part);
        if cut.is_positive() {
            out.push(cut);
        }
    };
    let (l, t, r, b) = (part.left(), part.top(), part.right(), part.bottom());
    bar(l, t, r, t + thick);
    bar(l, b - thick, r, b);
    bar(l, t, l + thick, b);
    bar(r - thick, t, r, b);
    for x in grid_lines(w, step) {
        bar(x - thick / 2.0, t, x + thick / 2.0, b);
    }
    for y in grid_lines(h, step) {
        bar(l, y - thick / 2.0, r, y + thick / 2.0);
    }
    out
}

/// The grid's lines along a side of `extent` pixels: its centre, and every `step` from it.
fn grid_lines(extent: f32, step: f32) -> Vec<f32> {
    let centre = (extent / 2.0).floor();
    let mut at = vec![centre];
    let mut d = step.max(1.0);
    while centre - d >= 0.0 || centre + d <= extent {
        at.extend(
            [centre - d, centre + d]
                .into_iter()
                .filter(|v| (0.0..=extent).contains(v)),
        );
        d += step.max(1.0);
    }
    at
}

/// The whole stage's grid as a grey PNG: white lines on black, or (`light`) black on white.
/// `None` when the stage is too large to draw in memory, or the picture could not be made.
pub fn grid_png(width: u32, height: u32, light: bool) -> Option<Vec<u8>> {
    let sides = 1..=MAX_STAGE_PIXELS;
    if !sides.contains(&width)
        || !sides.contains(&height)
        || u64::from(width) * u64::from(height) > MOST_GRID_PIXELS
    {
        return None;
    }
    let (across, down) = (width as usize, height as usize);
    let (paper, ink) = if light { (255u8, 0u8) } else { (0, 255) };
    let mut pixels = vec![paper; across * down];
    let whole = Place {
        x: 0,
        y: 0,
        width: width.into(),
        height: height.into(),
    };
    for bar in grid_bars((width.into(), height.into()), whole) {
        let (x0, x1) = (bar.left().round() as usize, bar.right().round() as usize);
        let (y0, y1) = (bar.top().round() as usize, bar.bottom().round() as usize);
        for row in pixels.chunks_mut(across).take(y1.min(down)).skip(y0) {
            if let Some(line) = row.get_mut(x0..x1.min(across)) {
                line.fill(ink);
            }
        }
    }
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(&pixels).ok()?;
    writer.finish().ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAGE: (i64, i64) = (1920, 1080);

    fn place(x: i64, y: i64, width: i64, height: i64) -> Place {
        Place {
            x,
            y,
            width,
            height,
        }
    }

    fn hold(others: &[Place], snap: Option<f64>) -> Hold<'_> {
        Hold {
            stage: STAGE,
            others,
            snap,
        }
    }

    /// A dragged region snaps its sides to the stage's and the other regions', stays on the stage
    /// and keeps its size; without snapping it goes where it is put.
    #[test]
    fn a_dragged_region_snaps_and_stays_on_the_stage() {
        let start = place(100, 100, 400, 300);
        let other = [place(1000, 0, 200, 200)];
        // Its right side comes to 6 pixels short of the other's left one.
        let to = moved(start, 494.0, 0.0, hold(&other, Some(10.0)));
        assert_eq!(to, place(600, 100, 400, 300));
        let free = moved(start, 494.0, 0.0, hold(&other, None));
        assert_eq!(free.x, 594);
        let far = moved(start, 9000.0, -9000.0, hold(&[], None));
        assert_eq!(far, place(1520, 0, 400, 300));
    }

    /// A dragged side stops a pixel short of the one opposite it, and at the stage's.
    #[test]
    fn a_dragged_side_never_passes_the_opposite_one() {
        let start = place(100, 100, 400, 300);
        let left = Edges {
            left: true,
            ..Edges::default()
        };
        assert_eq!(
            resized(start, left, 2000.0, 0.0, hold(&[], None)),
            place(499, 100, 1, 300)
        );
        let corner = Edges {
            right: true,
            bottom: true,
            ..Edges::default()
        };
        assert_eq!(
            resized(start, corner, 9000.0, 9000.0, hold(&[], None)),
            place(100, 100, 1820, 980)
        );
    }

    /// A drawn rectangle is cut to the stage; a click draws nothing.
    #[test]
    fn a_drawn_region_is_cut_to_the_stage() {
        assert_eq!(
            drawn((500.4, 400.0), (-50.0, 100.0), STAGE),
            Some(place(0, 100, 500, 300))
        );
        assert_eq!(drawn((5.0, 5.0), (5.0, 5.0), STAGE), None);
    }

    /// The saved picture is the stage's size with lines on the paper asked for; a stage too large
    /// for one picture gives none.
    #[test]
    fn the_grid_picture_is_the_stages_size() {
        for (light, paper, ink) in [(false, 0, 255), (true, 255, 0)] {
            let bytes = grid_png(640, 360, light).unwrap();
            let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
                .read_info()
                .unwrap();
            let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
            let info = reader.next_frame(&mut pixels).unwrap();
            assert_eq!((info.width, info.height), (640, 360));
            assert_eq!(pixels[0], ink, "the outline");
            assert_eq!(pixels[640 * 180 + 40], ink, "the centre line");
            assert_eq!(pixels[640 * 20 + 20], paper);
        }
        assert_eq!(grid_png(16_384, 16_384, false), None);
    }
}
