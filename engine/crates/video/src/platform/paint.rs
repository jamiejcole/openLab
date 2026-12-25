// SPDX-License-Identifier: GPL-3.0-or-later

//! What every platform draws the same: a stage's layers, grids and guides turned into textured
//! quads and triangles placed on a target ([`Painter::plan`]), with the textures kept between
//! draws. A platform's `gpu` makes the textures ([`Graphics`]) and draws the plan with its own
//! shaders, which hold the same maths.

#[cfg(all(test, feature = "test-support"))]
use openlab_core::VideoGeometry;
use std::collections::HashMap;
use std::hash::Hash;
use std::time::{Duration, Instant};

use openlab_core::stage_link::GridShade;
use openlab_core::{Quad, RouteScaling, StageId, WarpVertex, quad};

use super::building::Building;
use super::pictures::Asked;
use crate::effects::{AreaBytes, Chain, ChainBytes, Layout, Part, Pass as Step, Sides, Slot, Work};
use crate::hap::Variant;
use crate::host::EffectsEvent;
use crate::host::{CuePicture, Guide, Layer, Picture, Placement, WHOLE_DISPLAY, grid_bars};
use crate::load::{CardTimes, DrawTime, target_key};

/// How a texture's pixels are stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureFormat {
    /// Four bytes a pixel: blue, green, red, alpha.
    Bgra,
    /// DXT1: 4 x 4 blocks of 8 bytes.
    Bc1,
    /// DXT5: 4 x 4 blocks of 16 bytes.
    Bc3,
}

impl TextureFormat {
    /// The bytes of one row of `width` pixels (of 4 x 4 blocks, for a block-compressed format)
    /// and the rows in `height`.
    pub fn rows(self, width: usize, height: usize) -> (usize, usize) {
        let blocks = |block_bytes: usize| (width.div_ceil(4) * block_bytes, height.div_ceil(4));
        match self {
            Self::Bc1 => blocks(8),
            Self::Bc3 => blocks(16),
            Self::Bgra => (width * 4, height),
        }
    }

    /// Whether `px`, rows of `stride` bytes, holds a whole picture of `width` x `height`.
    pub fn holds(self, (width, height): (usize, usize), px: &[u8], stride: usize) -> bool {
        let (row, rows) = self.rows(width, height);
        stride >= row
            && stride
                .checked_mul(rows)
                .is_some_and(|need| px.len() >= need)
    }
}

/// A platform's graphics device: the textures a stage is drawn from.
pub trait Graphics {
    /// A texture the stage drawing samples (a counted reference).
    type Texture: Clone;
    /// The draw that last used a texture.
    type Fence;
    /// Whether that draw is done with it, so the texture may be written again.
    fn done(fence: &Self::Fence) -> bool;
    /// When the graphics card began and ended the draw of `fence`, which is done, in seconds of
    /// its own clock; `None` where that is not known. Never waits.
    fn times(_fence: &Self::Fence) -> Option<(f64, f64)> {
        None
    }
    /// A texture of `width` x `height` in `format`, its pixels not yet written.
    fn empty(
        &self,
        width: usize,
        height: usize,
        format: TextureFormat,
    ) -> Result<Self::Texture, String>;
    fn format(texture: &Self::Texture) -> TextureFormat;
    /// Replaces `texture`'s pixels (of `size`) with `px`, rows of `stride` bytes (rows of 4 x 4
    /// blocks for a block-compressed texture), in the texture's own format.
    fn replace(
        &self,
        texture: &Self::Texture,
        size: (u32, u32),
        px: &mut [u8],
        stride: usize,
    ) -> Result<(), String>;
    /// A one-byte grey texture of `width` x `height` from `px` (rows of `width` bytes).
    fn grey(&self, width: usize, height: usize, px: &[u8]) -> Result<Self::Texture, String>;
    /// A texture of `size` that a pass draws into and a later one samples.
    fn target(&self, size: (u32, u32)) -> Result<Self::Texture, String>;
    /// A guide's name drawn `height` pixels tall in `colour`, as premultiplied BGRA: its size and
    /// its pixels in rows of `width * 4` bytes.
    fn label(text: &str, height: u32, colour: [u8; 3]) -> Result<((u32, u32), Vec<u8>), String>;

    /// The most pixels a side of a texture may have on this graphics card.
    fn widest(&self) -> u32;

    /// Gives back the memory of textures let go, where that is put off until asked for.
    fn free(&self) {}

    /// A BGRA texture holding `px` (rows of `width * 4` bytes).
    fn texture(&self, width: usize, height: usize, px: &mut [u8]) -> Result<Self::Texture, String> {
        if px.len() != width * height * 4 {
            return Err("texture pixels of the wrong size".into());
        }
        let size = u32::try_from(width).ok().zip(u32::try_from(height).ok());
        let t = self.empty(width, height, TextureFormat::Bgra)?;
        self.replace(&t, size.ok_or("a texture too large")?, px, width * 4)?;
        Ok(t)
    }
}

/// How a texture holds its colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Colour {
    /// BGRA premultiplied by its alpha, or opaque.
    #[default]
    Premultiplied,
    /// Colour alone (HAP's DXT1, an RGB format): drawn opaque, whatever alpha the texture
    /// samples (a DXT1 block in its three-colour mode samples one of its colours as
    /// transparent black).
    Opaque,
    /// Colour and straight alpha (HAP Alpha): premultiplied as it is drawn.
    Straight,
    /// HAP Q's scaled YCoCg: Co, Cg and the block's scale in red, green and blue, luma in
    /// alpha; turned into opaque RGB as it is drawn.
    ScaledYCoCg,
}

impl Colour {
    /// The shader's `mode` for it.
    fn mode(self) -> f32 {
        match self {
            Self::Premultiplied => 0.0,
            Self::Straight => 1.0,
            Self::ScaledYCoCg => 2.0,
            Self::Opaque => 3.0,
        }
    }
}

/// The texture format and colour a HAP flavour's frames are drawn from.
pub fn hap_texture(variant: Variant) -> (TextureFormat, Colour) {
    match variant {
        Variant::Hap => (TextureFormat::Bc1, Colour::Opaque),
        Variant::HapAlpha => (TextureFormat::Bc3, Colour::Straight),
        Variant::HapQ => (TextureFormat::Bc3, Colour::ScaledYCoCg),
    }
}

/// Where cues' pictures come from as stages are drawn. It knows every one there is, on whatever
/// display or none, and whose each is.
pub trait Pictures<T> {
    /// `cue`'s texture, pixel size and how the texture holds its colour at the picture's
    /// position, or `None` (not drawn; the source has noted why). An error: there is no room for
    /// its texture now, and it is asked again once there may be. Asked for the `last` time,
    /// there will be none: the picture is over, which the source notes.
    fn drawn(&mut self, cue: &CuePicture, last: bool) -> Asked<T>;
    /// `cue`'s picture's pixel size, once it is known.
    fn size(&mut self, cue: &CuePicture) -> Option<(u32, u32)>;
    /// Whether the picture is not over.
    fn is_up(&self, picture: u64) -> bool;
    /// The pictures that hold graphics memory, those drawn nowhere too: how many textures each
    /// has, and whether it is an audition's.
    fn holding(&mut self) -> Vec<(u64, usize, bool)>;
    /// Ends a picture that is up, for want of graphics memory.
    fn end(&mut self, picture: u64, why: &str);
}

/// The bytes of the shader's `Quad`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QuadBytes {
    pos: [[f32; 4]; 4],
    uv: [[f32; 2]; 4],
    opacity: f32,
    smooth: f32,
    mode: f32,
    pad: f32,
}

impl QuadBytes {
    /// `quad` (stage pixels from the top left, y down: top left, top right, bottom left, bottom
    /// right) placed on a target of `target` pixels by `place`.
    fn placed(
        quad: &Quad,
        place: &Placement,
        target: (u32, u32),
        opacity: f32,
        smooth: bool,
        colour: Colour,
    ) -> Self {
        let ndc = |point: [f64; 2]| {
            let [x, y] = place.map(target, point);
            [(x * 2.0 - 1.0) as f32, (1.0 - y * 2.0) as f32]
        };
        let [u0, v0, u1, v1] = quad.uv.map(|v| v as f32);
        let mut pos = [[0.0; 4]; 4];
        for (p, (corner, w)) in pos.iter_mut().zip(quad.corners.iter().zip(quad.w)) {
            let [x, y] = ndc(*corner);
            let w = w as f32;
            *p = [x * w, y * w, 0.0, w];
        }
        Self {
            pos,
            uv: [[u0, v0], [u1, v0], [u0, v1], [u1, v1]],
            opacity,
            smooth: if smooth { 1.0 } else { 0.0 },
            mode: colour.mode(),
            pad: 0.0,
        }
    }
}

impl QuadBytes {
    /// The part `cut` of a target of `target` pixels, filled with the whole of a texture.
    fn filling(cut: Clip, target: (u32, u32), smooth: bool) -> Self {
        let (w, h) = (f64::from(target.0.max(1)), f64::from(target.1.max(1)));
        let x = |px: usize| (px as f64 / w * 2.0 - 1.0) as f32;
        let y = |px: usize| (1.0 - px as f64 / h * 2.0) as f32;
        let (l, r) = (x(cut.x), x(cut.x + cut.width));
        let (t, b) = (y(cut.y), y(cut.y + cut.height));
        Self {
            pos: [[l, t], [r, t], [l, b], [r, b]].map(|[x, y]| [x, y, 0.0, 1.0]),
            uv: [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]],
            opacity: 1.0,
            smooth: if smooth { 1.0 } else { 0.0 },
            mode: Colour::Premultiplied.mode(),
            pad: 0.0,
        }
    }

    /// The same with that part's texture coordinates: `cut` of a texture of the target's size.
    fn in_place(cut: Clip, target: (u32, u32)) -> Self {
        let mut quad = Self::filling(cut, target, false);
        for ([u, v], [x, y, ..]) in quad.uv.iter_mut().zip(quad.pos) {
            (*u, *v) = ((x + 1.0) / 2.0, (1.0 - y) / 2.0);
        }
        quad
    }

    /// The quad of a whole or cropped picture turned to one of a texture that holds the picture at
    /// `picture` (x, y, width and height) of its `size` pixels. A whole one goes on `spill` of
    /// them past its edges, in its own plane.
    fn of_worked(
        mut self,
        picture: Part,
        size: (u32, u32),
        spill: Sides<u32>,
        smooth: bool,
    ) -> Self {
        let [x, y, w, h] = picture.map(f64::from);
        let whole = self.uv == [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]];
        if whole && spill != [0; 4] {
            let [left, top, right, bottom] = spill.map(f64::from);
            let (left, right) = (-left / w, 1.0 + right / w);
            let (top, bottom) = (-top / h, 1.0 + bottom / h);
            // A corner is linear in the picture's own coordinates: homogeneous, turned or not.
            let [p00, p10, p01, _] = self.pos.map(|p| p.map(f64::from));
            let corners = [(left, top), (right, top), (left, bottom), (right, bottom)];
            for ((pos, uv), (u, v)) in self.pos.iter_mut().zip(&mut self.uv).zip(corners) {
                for (((p, a), b), c) in pos.iter_mut().zip(p00).zip(p10).zip(p01) {
                    *p = (a + u * (b - a) + v * (c - a)) as f32;
                }
                *uv = [u as f32, v as f32];
            }
        }
        let (tw, th) = (f64::from(size.0), f64::from(size.1));
        for [u, v] in &mut self.uv {
            *u = ((x + f64::from(*u) * w) / tw) as f32;
            *v = ((y + f64::from(*v) * h) / th) as f32;
        }
        self.smooth = if smooth { 1.0 } else { 0.0 };
        self.mode = Colour::Premultiplied.mode();
        self
    }

    /// The same quad on a target that is only the part `cut` of one of `target` pixels.
    fn within(mut self, cut: Clip, target: (u32, u32)) -> Self {
        let (w, h) = (f64::from(target.0), f64::from(target.1));
        let (across, down) = (cut.width.max(1) as f64, cut.height.max(1) as f64);
        let (sx, sy) = (w / across, h / down);
        let tx = (w - 2.0 * cut.x as f64) / across - 1.0;
        let ty = 1.0 - (h - 2.0 * cut.y as f64) / down;
        for p in &mut self.pos {
            let [x, y, _, depth] = p.map(f64::from);
            // Homogeneous: a shift goes with the corner's depth.
            *p = [
                (x * sx + depth * tx) as f32,
                (y * sy + depth * ty) as f32,
                0.0,
                depth as f32,
            ];
        }
        self
    }

    pub fn is_finite(&self) -> bool {
        (self.pos.iter().flatten())
            .chain(self.uv.iter().flatten())
            .chain([&self.opacity])
            .all(|v| v.is_finite())
    }

    /// The pixels of a target of `target` pixels it may draw on: all of them when a corner is
    /// behind the eye.
    fn reach(&self, target: (u32, u32)) -> Clip {
        let (w, h) = (f64::from(target.0), f64::from(target.1));
        let mut reach = [f64::INFINITY, f64::INFINITY, 0.0, 0.0];
        for p in &self.pos {
            let [x, y, _, depth] = p.map(f64::from);
            let (x, y) = if depth > 0.0 {
                ((x / depth + 1.0) / 2.0 * w, (1.0 - y / depth) / 2.0 * h)
            } else {
                return all_of(target);
            };
            let [l, t, r, b] = &mut reach;
            (*l, *t, *r, *b) = (l.min(x), t.min(y), r.max(x), b.max(y));
        }
        // A pixel more all round, for what rounding does to an edge.
        let [l, t, r, b] = reach;
        let low = |v: f64, side: f64| (v.floor() - 1.0).clamp(0.0, side) as usize;
        let high = |v: f64, side: f64| (v.ceil() + 1.0).clamp(0.0, side) as usize;
        let (x, y) = (low(l, w), low(t, h));
        Clip {
            x,
            y,
            width: high(r, w).saturating_sub(x),
            height: high(b, h).saturating_sub(y),
        }
    }
}

/// The bytes of a quad whose texture may hold more than the picture: `quad`, then how much of
/// the texture the picture covers and the furthest place sampled (all of it: 1 and 1).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoveredQuad {
    pub quad: QuadBytes,
    pub covers: [f32; 2],
    pub edge: [f32; 2],
}

/// The bytes of the shader's `MeshV`: one corner of a warped region's triangle.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshBytes {
    pos: [f32; 4],
    uv: [f32; 2],
    pad: [f32; 2],
}

/// The bytes of the shader's `Blend`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlendBytes {
    edges: [[f32; 4]; 16],
    widths: [[f32; 4]; 16],
    /// 1 where that region's blend is automatic, four regions to a vector.
    autos: [[f32; 4]; 4],
    region: [f32; 4],
    stage: [f32; 2],
    count: f32,
    own: f32,
    gamma: f32,
    blended: f32,
    pad: [f32; 2],
}

impl BlendBytes {
    fn of(layer: &Layer) -> Self {
        let mut out = Self {
            edges: [[0.0; 4]; 16],
            widths: [[0.0; 4]; 16],
            autos: [[0.0; 4]; 4],
            region: layer.place.region.map(|v| v as f32),
            stage: [layer.width.max(1) as f32, layer.height.max(1) as f32],
            count: 0.0,
            own: 0.0,
            gamma: 1.0,
            blended: 0.0,
            pad: [0.0; 2],
        };
        if let Some(b) = &layer.blend {
            let n = b.rects.len().min(16);
            for (i, r) in b.rects.iter().take(n).enumerate() {
                if let (Some(e), Some(w)) = (out.edges.get_mut(i), out.widths.get_mut(i)) {
                    *e = r.edges.map(|v| v as f32);
                    *w = r.widths.map(|v| v as f32);
                }
                if let Some(a) = out.autos.get_mut(i / 4).and_then(|v| v.get_mut(i % 4)) {
                    *a = if r.auto { 1.0 } else { 0.0 };
                }
            }
            out.count = n as f32;
            out.own = b.own.min(15) as f32;
            out.gamma = b.gamma as f32;
            out.blended = 1.0;
        }
        out
    }
}

/// Masks kept as textures, by generation.
const MAX_MASK_TEXTURES: usize = 16;

/// The two triangles of an unwarped region (route fractions), drawn as a mesh when the region
/// is blended or masked.
const WHOLE_REGION: [WarpVertex; 6] = {
    const fn v(u: f64, v: f64) -> WarpVertex {
        WarpVertex {
            uv: [u, v],
            at: [u, v],
            q: 1.0,
        }
    }
    [
        v(0.0, 0.0),
        v(1.0, 0.0),
        v(0.0, 1.0),
        v(1.0, 0.0),
        v(1.0, 1.0),
        v(0.0, 1.0),
    ]
};

/// The pixels of a target drawing is cut to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clip {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

impl Clip {
    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    fn of([x, y, width, height]: Part) -> Self {
        Self {
            x: x as usize,
            y: y as usize,
            width: width as usize,
            height: height as usize,
        }
    }

    /// What it has in common with `other`.
    fn cut(self, other: Self) -> Self {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        Self {
            x,
            y,
            width: right.saturating_sub(x),
            height: bottom.saturating_sub(y),
        }
    }
}

/// One thing a render pass draws, in order.
pub enum Item<T> {
    /// A quad of a texture, cut to a clip.
    Quad(QuadBytes, T, Clip),
    /// What the pass has drawn so far in `from` copied to the top left of `to`. Only in a pass
    /// into a texture of its own: a window cannot be read.
    Copy { from: Clip, to: T },
    /// A quad of a picture with its effects, blended with `below` (a [`Item::Copy`] made just
    /// before; any texture for a chain that blends as Normal).
    Look {
        quad: QuadBytes,
        texture: T,
        clip: Clip,
        chain: Box<ChainBytes>,
        below: T,
    },
    /// A pass of an effect that reads a pixel's surroundings, over `clip` of the whole target,
    /// from two textures.
    Area {
        bytes: AreaBytes,
        textures: [T; 2],
        clip: Clip,
    },
    /// A warped region: what it shows drawn unwarped into `texture`, then drawn through
    /// `corners` (triangles), cut to a clip.
    Mesh {
        corners: Vec<MeshBytes>,
        texture: T,
        clip: Clip,
        /// Its blend and its stage's mask (the effect shader); `None`: drawn as it is.
        effect: Option<(Box<BlendBytes>, T)>,
    },
}

/// What is drawn into a texture of its own.
pub type Pass<T> = (T, Vec<Item<T>>);

/// A target's drawing: each pass into a texture of its own (cleared transparent) first, then
/// the items drawn on the target itself.
pub struct Plan<T> {
    pub passes: Vec<Pass<T>>,
    pub items: Vec<Item<T>>,
}

/// The largest side of the texture a warped region is drawn into before it is warped.
const MAX_WARP_TARGET_SIDE: u32 = 8192;
/// Most pixels the textures of one draw's warped regions hold together (128 MiB): past it every
/// one of them is drawn smaller, so many warped regions on one display never take more.
const MAX_WARP_DRAW_PIXELS: u64 = 1 << 25;
/// Most pixels of warp textures kept between draws, every display's together (256 MiB): past
/// it the oldest not used by the draw going on are dropped.
const MAX_WARP_KEPT_PIXELS: u64 = 1 << 26;

/// Why a cue is blended as Normal past those bounds.
const TOO_MUCH_BLENDED: &str = "the blended pictures need too much graphics memory";

/// Why an audition is over for the show.
const TAKEN_BACK: &str = "the show's pictures need the graphics memory it holds";

/// Where what a layer shows is added.
struct Drawing<'a, T> {
    items: &'a mut Vec<Item<T>>,
    /// The passes of its pictures' own effects.
    works: &'a mut Vec<Pass<T>>,
}

/// How one layer is drawn on a target.
struct Room {
    /// Where its region lands.
    clip: Clip,
    /// The size of the texture of its own it is drawn into first: `None`, straight onto the
    /// target.
    own: Option<(u32, u32)>,
    /// That texture is there, or is of that size, only because cues blend.
    extra: bool,
    /// A cue on it blends with what is below: it needs a second texture of that size.
    blends: bool,
}

/// A layer whose own texture is drawn through triangles: warped, edge blended or masked.
fn is_meshed(layer: &Layer) -> bool {
    layer.warp.as_deref().is_some_and(|m| !m.is_empty())
        || layer.blend.is_some()
        || layer.mask.is_some()
}

/// What is drawn of the cues' effects and blend modes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Looks {
    /// Nothing: what draws them is not built.
    Plain,
    /// The effects, every cue blended as Normal: there is no room to blend.
    Unblended,
    /// All but the blend modes of auditions: there is no room for those.
    ShowsBlended,
    /// All but those of auditions on the show's stages: they would take from its pictures' size.
    Uncrowded,
    All,
}

impl Looks {
    /// What is blended of `layers` on a target of `size` with the show's blend modes, or with
    /// those of its auditions too.
    fn of(guests: bool, layers: &[&Layer], size: (u32, u32)) -> Self {
        match guests {
            false => Self::ShowsBlended,
            true if guests_crowd(layers, size) => Self::Uncrowded,
            true => Self::All,
        }
    }

    /// Whether `cue` is blended with what is below it on `layer`.
    fn blend(self, layer: &Layer, cue: &CuePicture) -> bool {
        let may = match self {
            Self::Plain | Self::Unblended => false,
            Self::ShowsBlended => !cue.guest,
            Self::Uncrowded => !cue.guest || layer.guest,
            Self::All => true,
        };
        may && cue.look.blends()
    }
}

/// How each of `layers` is drawn on a target of `size`, with the cues that `looks` blends.
fn rooms(layers: &[&Layer], size: (u32, u32), looks: Looks) -> Vec<Room> {
    let mut rooms: Vec<Room> = (layers.iter())
        .map(|layer| {
            let clip = scissor(lands_ndc(&layer.place, size), size);
            let blends = !clip.is_empty() && layer.cues.iter().any(|c| looks.blend(layer, c));
            let own = if is_meshed(layer) {
                Some(warp_target_size(&layer.place, size))
            } else if blends {
                // Pixel for pixel, so the layer's other cues look as they do without it.
                let side = |n: usize| (n as u64).min(MAX_WARP_TARGET_SIDE.into()) as u32;
                Some((side(clip.width), side(clip.height)))
            } else {
                None
            };
            Room {
                clip,
                own,
                extra: false,
                blends,
            }
        })
        .collect();
    // The auditions' stages last, in what those of the show leave of the bound.
    let mut left = MAX_WARP_DRAW_PIXELS;
    for auditions in [false, true] {
        let fitted = || (layers.iter()).map(move |l| l.guest == auditions);
        let of = |r: &Room| [r.own, r.own.filter(|_| r.blends)];
        let theirs = rooms.iter().zip(fitted()).filter(|(_, fits)| *fits);
        let mut sizes: Vec<(u32, u32)> = theirs.flat_map(|(r, _)| of(r)).flatten().collect();
        fit_warp_targets(&mut sizes, left);
        left = left.saturating_sub(sizes.iter().map(|&(w, h)| pixels(w, h)).sum());
        let mut sizes = sizes.into_iter();
        for (room, _) in (rooms.iter_mut().zip(fitted())).filter(|(_, fits)| *fits) {
            let [own, below] = of(room);
            room.own = own.and_then(|_| sizes.next());
            // The second of a pair is the first's size.
            if below.is_some() {
                sizes.next();
            }
        }
    }
    if rooms.iter().any(|r| r.blends) {
        let without = self::rooms(layers, size, Looks::Unblended);
        for (room, without) in rooms.iter_mut().zip(without) {
            room.extra = room.own != without.own;
        }
    }
    rooms
}

/// Whether the blend modes of auditions on the show's own stages would have a picture of the show
/// drawn smaller on a target of `size` than it is without them.
fn guests_crowd(layers: &[&Layer], size: (u32, u32)) -> bool {
    let blending = |l: &Layer| l.cues.iter().any(|c| c.guest && Looks::All.blend(l, c));
    if !layers.iter().any(|l| !l.guest && blending(l)) {
        return false;
    }
    let drawn = |looks| {
        let rooms = rooms(layers, size, looks).into_iter();
        rooms.map(|r| (r.own).unwrap_or((r.clip.width as u32, r.clip.height as u32)))
    };
    let sizes = drawn(Looks::All).zip(drawn(Looks::ShowsBlended));
    (layers.iter().zip(sizes)).any(|(l, (with, without))| !l.guest && with != without)
}

/// Whether `layer` is drawn: one there for auditions that are over goes with them.
fn is_there<T>(layer: &Layer, pictures: &dyn Pictures<T>) -> bool {
    !layer.guest || layer.cues.iter().any(|c| pictures.is_up(c.picture))
}

/// A texture's size and the picture whose passes alone it is for; `None`: any layer's.
type Sort = ((u32, u32), Option<u64>);

/// How many textures of each sort there are, or are needed.
type Sizes = HashMap<Sort, usize>;

/// `sorts` counted.
fn counted(sorts: impl Iterator<Item = Sort>) -> Sizes {
    let mut out = Sizes::new();
    for sort in sorts {
        *out.entry(sort).or_default() += 1;
    }
    out
}

/// Targets are drawn in turn with the same textures, so together they need as many of a sort as
/// the one that needs most. A picture's own are its alone: every output is drawn from them.
fn most_of<'a>(all: impl Iterator<Item = &'a Sizes>) -> Sizes {
    let mut out = Sizes::new();
    for (size, n) in all.flatten() {
        let most = out.entry(*size).or_default();
        *most = (*most).max(*n);
    }
    out
}

/// The blend modes of the show's cues on one target, or of the auditions' there; or the effects of
/// one picture that read a pixel's surroundings: they are drawn all together or not at all.
#[derive(Clone, PartialEq)]
struct Blend {
    guest: bool,
    /// The target's key, or the picture's ([`picture_key`]).
    target: u64,
    /// The textures only they need, with those of the show's below theirs.
    needs: Sizes,
}

/// Which blend there was no room for, and why.
struct Full {
    next: usize,
    /// The blends and what held memory then: with the same there is none still. `None`: the
    /// draws under way may hold some.
    with: Option<(Vec<Blend>, Vec<Held>)>,
    why: String,
}

/// What the textures of `layers` that `looks` alone needs are.
fn blend_needs(layers: &[&Layer], size: (u32, u32), looks: Looks) -> Sizes {
    counted(rooms(layers, size, looks).into_iter().flat_map(|r| {
        let own = r.own.filter(|_| r.extra);
        let both = own.into_iter().chain(r.own.filter(|_| r.blends));
        both.map(|size| (size, None))
    }))
}

/// What the passes of `picture`'s effects are a [`Blend`] by.
fn picture_key(picture: u64) -> u64 {
    target_key(("picture", picture))
}

/// The pixels a side of `cue`'s whole picture of `picture` pixels covers on a target of `size`,
/// at most: nothing where it is not drawn.
fn landed(cue: &CuePicture, picture: (u32, u32), layer: &Layer, size: (u32, u32)) -> [f64; 2] {
    let Some(quad) = quad(&cue.geometry, picture, (layer.width, layer.height)) else {
        return [0.0; 2];
    };
    let [a, b, c, d] = quad.corners.map(|corner| {
        let [x, y] = layer.place.map(size, corner);
        [x * f64::from(size.0), y * f64::from(size.1)]
    });
    let apart = |[x, y]: [f64; 2], [z, w]: [f64; 2]| (x - z).hypot(y - w);
    let [u0, v0, u1, v1] = quad.uv;
    let whole = |side: f64, part: f64| {
        let whole = side / part.max(1e-6);
        if whole.is_finite() { whole } else { f64::MAX }
    };
    [
        whole(apart(a, b).max(apart(c, d)), u1 - u0),
        whole(apart(a, c).max(apart(b, d)), v1 - v0),
    ]
}

/// The passes of one picture's effects that read a pixel's surroundings.
struct Worked {
    picture: u64,
    guest: bool,
    /// The picture's size and where it lands on the largest of what is on show.
    native: (u32, u32),
    landed: [f64; 2],
    layout: Layout,
}

/// What a picture's passes made: the texture and how it is drawn from.
type Made<T> = (u64, T, Work);

/// Where a layer's quads go: placed by `place` on a target of `size`, of which only the part
/// `cut` is drawn (`None`: all of it), cut to `clip` of the `drawn` pixels that makes.
struct Canvas<'a> {
    place: &'a Placement,
    size: (u32, u32),
    cut: Option<Clip>,
    drawn: (u32, u32),
    clip: Clip,
}

impl<'a> Canvas<'a> {
    /// The whole target.
    fn whole(place: &'a Placement, size: (u32, u32), clip: Clip) -> Self {
        Self {
            place,
            size,
            cut: None,
            drawn: size,
            clip,
        }
    }

    fn quad(&self, quad: &Quad, opacity: f32, smooth: bool, colour: Colour) -> QuadBytes {
        let bytes = QuadBytes::placed(quad, self.place, self.size, opacity, smooth, colour);
        match self.cut {
            Some(cut) => bytes.within(cut, self.size),
            None => bytes,
        }
    }
}

/// The whole of a target of `size`.
fn all_of((w, h): (u32, u32)) -> Clip {
    Clip {
        x: 0,
        y: 0,
        width: w as usize,
        height: h as usize,
    }
}

/// The pixel size a warped region is drawn at before it is warped: the region's own pixels, or
/// fewer where its route lands smaller on a target of `size` (turned back to the route's own
/// way up), at most [`MAX_WARP_TARGET_SIDE`] a side.
fn warp_target_size(place: &Placement, (w, h): (u32, u32)) -> (u32, u32) {
    let [l, t, r, b] = place.dest((w, h));
    let (across, down) = ((r - l) * f64::from(w), (b - t) * f64::from(h));
    let (across, down) = if matches!(place.rotation, 90 | 270) {
        (down, across)
    } else {
        (across, down)
    };
    let side = |lands: f64, own: u32| {
        lands
            .round()
            .clamp(1.0, f64::from(own.clamp(1, MAX_WARP_TARGET_SIDE))) as u32
    };
    (side(across, place.region[2]), side(down, place.region[3]))
}

/// `sizes` (one draw's warp textures) each made smaller in the same proportion when together
/// they hold more than `most` pixels.
fn fit_warp_targets(sizes: &mut [(u32, u32)], most: u64) {
    let total: u64 = sizes.iter().map(|&(w, h)| pixels(w, h)).sum();
    if total <= most {
        return;
    }
    let scale = (most as f64 / total as f64).sqrt();
    for (w, h) in sizes.iter_mut() {
        *w = ((f64::from(*w) * scale).floor() as u32).max(1);
        *h = ((f64::from(*h) * scale).floor() as u32).max(1);
    }
}

fn pixels(w: u32, h: u32) -> u64 {
    u64::from(w) * u64::from(h)
}

/// Which of the `kept` textures to drop (the oldest not used by the draw going on) while those
/// kept for more than blending hold more than [`MAX_WARP_KEPT_PIXELS`], one of an audition's
/// before any of the show's; `None` when they fit.
fn spare_warp_target<T>(kept: &[Kept<T>]) -> Option<usize> {
    let lasting = kept.iter().filter(|k| !k.extra);
    let total: u64 = lasting.map(|k| pixels(k.size.0, k.size.1)).sum();
    if total <= MAX_WARP_KEPT_PIXELS {
        return None;
    }
    let spare = |k: &Kept<T>| !k.extra && !k.used;
    (kept.iter().position(|k| k.guest && spare(k))).or_else(|| kept.iter().position(spare))
}

/// A warped region's triangles placed on a target of `size` by `place`, in normalised device
/// coordinates; a Perspective cell's weight `q` goes in as `w = 1 / q`, so the texture is read
/// in the cell's true perspective.
fn mesh_bytes(mesh: &[WarpVertex], place: &Placement, size: (u32, u32)) -> Vec<MeshBytes> {
    mesh.iter()
        .map(|v| {
            let [x, y] = place.map_route(size, v.at);
            let (x, y) = ((x * 2.0 - 1.0) as f32, (1.0 - y * 2.0) as f32);
            let w = if v.q.is_finite() && v.q > 1e-6 {
                (1.0 / v.q) as f32
            } else {
                1.0
            };
            MeshBytes {
                pos: [x * w, y * w, 0.0, w],
                uv: [v.uv[0] as f32, v.uv[1] as f32],
                pad: [0.0; 2],
            }
        })
        .collect()
}

/// Where `place`'s region lands on its part of the display, in normalised device coordinates:
/// `Placement::dest` (past the target where the scaling overhangs it) cut at the part's edges (a scissor never lets a route drawn on one part of a
/// splitter's display onto its neighbour's).
fn lands_ndc(place: &Placement, target: (u32, u32)) -> [f32; 4] {
    ndc(place.lands(target))
}

fn ndc([l, t, r, b]: [f64; 4]) -> [f32; 4] {
    [
        (l * 2.0 - 1.0) as f32,
        (1.0 - b * 2.0) as f32,
        (r * 2.0 - 1.0) as f32,
        (1.0 - t * 2.0) as f32,
    ]
}

/// The pixels of a target of `size` that `ndc` (normalised device coordinates) covers, as a
/// scissor rect: a region's pictures never draw outside where the region lands.
fn scissor(ndc: [f32; 4], (w, h): (u32, u32)) -> Clip {
    let (w, h) = (f64::from(w), f64::from(h));
    let px = |v: f32, side: f64| ((f64::from(v) + 1.0) / 2.0 * side).round().clamp(0.0, side);
    let (x0, x1) = (px(ndc[0], w), px(ndc[2], w));
    // Device y is up; the scissor's rows count down from the top.
    let (y0, y1) = (h - px(ndc[3], h), h - px(ndc[1], h));
    Clip {
        x: x0 as usize,
        y: y0 as usize,
        width: (x1 - x0).max(0.0) as usize,
        height: (y1 - y0).max(0.0) as usize,
    }
}

/// The largest offscreen probe target, in pixels a side.
#[cfg(feature = "test-support")]
const MAX_PROBE_SIDE: u32 = 1024;

/// Test cards kept, by frame number.
#[cfg(feature = "test-support")]
const MAX_CARDS: usize = 8;

/// Guide colours and names kept: as many as a workspace has routes, so every guide up at once
/// is drawn from what was made for it, not made again each frame.
const MAX_GUIDE_TEXTURES: usize = openlab_core::MAX_ROUTES;

/// A guide's name as drawn: its text, colour and height in pixels.
type LabelKey = (String, [u8; 3], u32);

/// A texture layers were drawn into, kept between draws.
pub struct Kept<T> {
    pub size: (u32, u32),
    texture: T,
    /// The plan being made draws with it.
    used: bool,
    /// Kept only for blending; if not, the same layers need it whatever their cues' modes.
    /// Neither kind is ever taken for the other, so what a show without blend modes keeps is
    /// there whether its cues blend or not. Those of a picture's own passes are of it too.
    pub extra: bool,
    /// The picture whose passes it is for.
    pub of: Option<u64>,
    /// A layer there for auditions alone is drawn into it, never one of the show's.
    pub guest: bool,
}

/// A stage's mask as a texture.
struct KeptMask<T> {
    stage: StageId,
    generation: u64,
    texture: T,
    /// Only layers there for auditions were drawn with it.
    guest: bool,
}

/// The texture of its own a layer is drawn into, its size, and the one for the copies of what is
/// below its cues that blend.
type Own<T> = (T, (u32, u32), Option<T>);

/// What holds graphics memory and is there whatever is blended.
#[derive(Clone, PartialEq)]
enum Held {
    /// A picture, and how many textures it has.
    Picture(u64, usize),
    Mask(StageId, u64),
    Layer((u32, u32)),
}

/// What is on show: each target with its key ([`crate::load::target_key`]), its size and its layers.
pub type OnShow<'a> = (u64, (u32, u32), &'a [Layer]);

/// What a plan could not be made for want of. No conversion makes one of a graphics device's
/// error, so whatever makes a texture has to say whose it is.
struct Missing {
    /// It is a cue's picture's own texture.
    picture: bool,
    /// The auditions that alone need it; none: the show does.
    guests: Vec<u64>,
    why: String,
}

impl Missing {
    /// A texture the show needs, whatever is auditioned beside it.
    fn of_show(why: String) -> Self {
        Self {
            picture: false,
            guests: Vec::new(),
            why,
        }
    }

    /// One drawn with for `layer`: its auditions' alone if `guest`.
    fn of_layer(layer: &Layer, guest: bool, why: String) -> Self {
        let guests = layer.cues.iter().filter(|c| guest && c.guest);
        Self {
            guests: guests.map(|c| c.picture).collect(),
            ..Self::of_show(why)
        }
    }
}

/// Turns what a target shows into a [`Plan`], keeping the textures made for it between draws.
///
/// What there is room for is worked out from what is there now, each time the stages are drawn
/// ([`Painter::prepare`]). First comes what is drawn whatever is blended; then the blend modes,
/// in one order that never changes: the show's, target by target, then the auditions'. They are
/// drawn from the first on as far as there is room, so the same things on show end up the same
/// whatever came before. What needs room gets it from the last of these, and auditions are over
/// before the show goes without ([`Painter::give_way`]).
pub struct Painter<G: Graphics> {
    device: G,
    /// One white grey pixel: the mask of a stage without one.
    unmasked: G::Texture,
    /// Each stage's mask drawn lately, by its generation, oldest first.
    masks: Vec<KeptMask<G::Texture>>,
    /// Textures layers were drawn into lately, oldest first (at most [`MAX_WARP_KEPT_PIXELS`]
    /// together, past those one draw uses, and as much again of those only blending needs).
    pub warp_targets: Vec<Kept<G::Texture>>,
    /// One black pixel: a stage keeping black is a black quad over what is below it.
    black: G::Texture,
    /// Test cards drawn lately, by frame number.
    #[cfg(feature = "test-support")]
    cards: Vec<(u16, G::Texture)>,
    /// One pixel of each guide colour drawn lately, oldest first.
    solids: Vec<([u8; 3], G::Texture)>,
    /// Guide names drawn lately, oldest first, with their size in pixels.
    labels: Vec<(LabelKey, G::Texture, (u32, u32))>,
    /// Pictures blended as Normal since no texture could be made to blend them with, and why.
    unblended: Vec<(u64, String)>,
    /// How many of those [`Painter::effects_events`] has given.
    told: usize,
    /// The blends of what is on show, in their order, and how many of them the bound of their
    /// textures ([`MAX_WARP_KEPT_PIXELS`]) allows.
    blends: Vec<Blend>,
    allowed: usize,
    /// Those drawn: their textures are there.
    on: Vec<(bool, u64)>,
    /// What held memory when that was last looked at: what is missing since was let go.
    held: Vec<Held>,
    /// The last blend there was no room for.
    full: Option<Full>,
    /// The targets on show whose last plan had no room, and the last draw that may hold some for
    /// each. No blend is started meanwhile.
    short: HashMap<u64, u64>,
    /// The draws sent when textures were last let go: those may hold them yet.
    freed: u64,
    /// The auditions on layers there for them alone.
    tried: Vec<u64>,
    /// What is drawn on now ([`Painter::draw_on`]).
    target: u64,
    /// The draws the graphics card may still be busy with, numbered, oldest first.
    sent: Vec<Sent<G::Fence>>,
    /// Those done since [`Painter::take_times`] was last asked, the newest [`MAX_TIMES`].
    times: Vec<(Instant, DrawTime)>,
    /// Draws sent so far.
    draws: u64,
    /// The pictures on show whose effects need passes.
    worked: Vec<Worked>,
    /// What passes made for the frame under way: once for every output. Those of the last plan
    /// are the second, which count once it is sent.
    made: Vec<Made<G::Texture>>,
    making: Vec<Made<G::Texture>>,
}

/// Most pictures kept as told unblended: more than a stage host holds at once.
const MAX_UNBLENDED: usize =
    openlab_core::stage_link::MAX_PICTURES + openlab_core::stage_link::GUEST_PICTURES;

/// Most times of draws kept for [`Painter::take_times`]: more than one round of every output's.
const MAX_TIMES: usize = 256;

/// A draw given to the graphics card.
struct Sent<F> {
    number: u64,
    /// What it was drawn on.
    target: u64,
    at: Instant,
    fence: F,
}

/// Whether the graphics card is still busy with a draw of `sent` up to number `upto`.
fn under_way<G: Graphics>(sent: &[Sent<G::Fence>], upto: u64) -> bool {
    (sent.iter()).any(|s| s.number <= upto && !G::done(&s.fence))
}

impl<G: Graphics> Painter<G> {
    pub fn new(device: G) -> Result<Self, String> {
        let unmasked = device.grey(1, 1, &[255])?;
        let black = device.texture(1, 1, &mut [0, 0, 0, 255])?;
        Ok(Self {
            device,
            unmasked,
            masks: Vec::new(),
            warp_targets: Vec::new(),
            black,
            #[cfg(feature = "test-support")]
            cards: Vec::new(),
            solids: Vec::new(),
            labels: Vec::new(),
            unblended: Vec::new(),
            told: 0,
            blends: Vec::new(),
            allowed: 0,
            on: Vec::new(),
            held: Vec::new(),
            full: None,
            short: HashMap::new(),
            freed: 0,
            tried: Vec::new(),
            target: 0,
            sent: Vec::new(),
            times: Vec::new(),
            draws: 0,
            worked: Vec::new(),
            made: Vec::new(),
            making: Vec::new(),
        })
    }

    /// Says what the plans that follow are drawn on.
    pub fn draw_on(&mut self, target: impl Hash) {
        self.target = target_key(target);
    }

    /// `draw`, made from the last plan, is on its way to the graphics card, which holds every
    /// texture of the plan until it is done.
    pub fn sent(&mut self, draw: G::Fence) {
        self.let_go_done();
        self.draws += 1;
        self.sent.push(Sent {
            number: self.draws,
            target: self.target,
            at: Instant::now(),
            fence: draw,
        });
        self.made.append(&mut self.making);
    }

    /// Forgets the draws that are done, noting how long each took.
    fn let_go_done(&mut self) {
        let times = &mut self.times;
        self.sent.retain(|s| {
            let done = G::done(&s.fence);
            if done && let Some((start, end)) = G::times(&s.fence) {
                let draw = DrawTime {
                    target: s.target,
                    age: Duration::ZERO,
                    start,
                    end,
                };
                times.push((s.at, draw));
            }
            !done
        });
        let over = self.times.len().saturating_sub(MAX_TIMES);
        self.times.drain(..over);
    }

    /// What the graphics card did since the last call.
    pub fn take_times(&mut self) -> CardTimes {
        self.let_go_done();
        CardTimes {
            done: (self.times.drain(..))
                .map(|(sent, draw)| DrawTime {
                    age: sent.elapsed(),
                    ..draw
                })
                .collect(),
            waiting: (self.sent.iter())
                .map(|s| (s.target, s.at.elapsed()))
                .collect(),
        }
    }

    /// Whether the plan that just failed waits only for draws the graphics card is still busy
    /// with: the target keeps the frame it shows, and is drawn again soon.
    pub fn may_fit_next(&self) -> bool {
        (self.short.get(&self.target)).is_some_and(|upto| under_way::<G>(&self.sent, *upto))
    }

    /// Works out what there is room for from all that is `shown`, before it is drawn, target by
    /// target. With `effects` what draws them is there.
    pub fn prepare(
        &mut self,
        shown: &[OnShow<'_>],
        effects: bool,
        pictures: &mut dyn Pictures<G::Texture>,
    ) {
        // A new frame: every picture's passes are run again.
        self.made.clear();
        self.making.clear();
        self.worked.clear();
        let mut blends = Vec::new();
        let mut lasting = [(false, Vec::new()), (true, Vec::new())];
        self.tried.clear();
        for (target, size, layers) in shown {
            let up: Vec<&Layer> = layers.iter().filter(|l| is_there(l, pictures)).collect();
            let own = rooms(&up, *size, Looks::Unblended);
            for (guest, lasting) in &mut lasting {
                let guest = *guest;
                let theirs = up.iter().zip(&own).filter(|(l, _)| l.guest == guest);
                lasting.push(counted(theirs.filter_map(|(_, r)| Some((r.own?, None)))));
                let looks = Looks::of(guest, &up, *size);
                let mut cues = up.iter().flat_map(|l| l.cues.iter().map(move |c| (l, c)));
                if effects && cues.any(|(l, c)| c.guest == guest && looks.blend(l, c)) {
                    blends.push(Blend {
                        guest,
                        target: *target,
                        needs: blend_needs(&up, *size, looks),
                    });
                }
            }
            for (layer, cue) in up.iter().flat_map(|l| l.cues.iter().map(move |c| (l, c))) {
                if effects && cue.look.needs_room() {
                    self.note_worked(cue, layer, *size, pictures);
                }
            }
            let theirs = up.iter().filter(|l| l.guest).flat_map(|l| &l.cues);
            self.tried.extend(theirs.map(|c| c.picture));
        }
        // A picture's own effects before the blends: those take from what is below it too.
        blends.splice(
            0..0,
            (self.worked.iter()).map(|w| {
                let sorts =
                    (w.layout.slots()).map(|slot| (w.layout.size_of(slot), Some(w.picture)));
                Blend {
                    guest: w.guest,
                    target: picture_key(w.picture),
                    needs: counted(sorts),
                }
            }),
        );
        blends.sort_by_key(|b| b.guest);
        self.allowed = (1..=blends.len())
            .take_while(|n| {
                let all = most_of(blends.iter().take(*n).map(|b| &b.needs));
                let each = all
                    .iter()
                    .map(|(((w, h), _), n)| pixels(*w, *h) * *n as u64);
                each.sum::<u64>() <= MAX_WARP_KEPT_PIXELS
            })
            .count();
        self.blends = blends;

        // What is no longer on show goes.
        let masks: Vec<_> = (shown.iter())
            .flat_map(|(.., layers)| *layers)
            .filter_map(|l| Some(((l.stage, l.mask.as_ref()?.generation), l.guest)))
            .collect();
        self.masks.retain_mut(|m| {
            let mut on = (masks.iter())
                .filter(|(k, _)| *k == (m.stage, m.generation))
                .peekable();
            let there = on.peek().is_some();
            m.guest = on.all(|(_, guest)| *guest);
            there
        });
        for (guest, needs) in lasting {
            self.trim(false, guest, &most_of(needs.iter()));
        }
        self.short.retain(|t, _| shown.iter().any(|(s, ..)| s == t));
        let there = self.there(pictures);
        if self.held.iter().any(|h| !there.contains(h)) {
            self.freed = self.draws;
        }
        self.held = there;
        for upto in self.short.values_mut() {
            if !under_way::<G>(&self.sent, *upto) {
                *upto = self.freed;
            }
        }

        // Those drawn go on if their textures are there; then the others, in order.
        let extras = self.sizes(|k| k.extra);
        let was = std::mem::take(&mut self.on);
        for b in self.blends.iter().take(self.allowed) {
            let key = (b.guest, b.target);
            let has = b.needs.iter().all(|(s, n)| extras.get(s) >= Some(n));
            if was.contains(&key) && has {
                self.on.push(key);
            }
        }
        self.trim(true, false, &self.needed(None));
        if self.short.is_empty() {
            self.start_blends(shown, pictures);
        }
    }

    /// Notes `cue` on `layer`, shown on a target of `size`, as one whose effects need passes.
    fn note_worked(
        &mut self,
        cue: &CuePicture,
        layer: &Layer,
        size: (u32, u32),
        pictures: &mut dyn Pictures<G::Texture>,
    ) {
        let Some(native) = pictures.size(cue) else {
            return;
        };
        let mut lands = landed(cue, native, layer, size);
        let known = self.worked.iter().position(|w| w.picture == cue.picture);
        if let Some(w) = known.and_then(|at| self.worked.get(at)) {
            for (side, other) in lands.iter_mut().zip(w.landed) {
                *side = side.max(other);
            }
        }
        let worked = Worked {
            picture: cue.picture,
            guest: cue.guest,
            native,
            landed: lands,
            layout: Layout::new(&cue.look, native, lands, self.device.widest()),
        };
        match known.and_then(|at| self.worked.get_mut(at)) {
            Some(w) => *w = worked,
            None => self.worked.push(worked),
        }
    }

    /// Starts the blends that are not drawn yet, in order, as far as there is room beside what is
    /// drawn whatever is blended.
    fn start_blends(&mut self, shown: &[OnShow<'_>], pictures: &mut dyn Pictures<G::Texture>) {
        let mut made = false;
        loop {
            let mut in_order = self.blends.iter().take(self.allowed);
            let next = in_order.position(|b| !self.on.contains(&(b.guest, b.target)));
            let Some(next) = next else {
                self.full = None;
                return;
            };
            if let Some(full) = &self.full {
                let same =
                    (full.with.as_ref()).is_some_and(|(b, h)| (b, h) == (&self.blends, &self.held));
                if under_way::<G>(&self.sent, self.freed) || same && full.next == next {
                    return;
                }
            }
            self.device.free();
            if !std::mem::replace(&mut made, true) {
                for (_, size, layers) in shown {
                    let up: Vec<&Layer> = layers.iter().filter(|l| is_there(l, pictures)).collect();
                    if (self.try_plan(*size, &up, &[], Looks::Unblended, false, pictures)).is_err()
                    {
                        // Its plan sees to that first.
                        return;
                    }
                }
                self.held = self.there(pictures);
                continue;
            }
            let Err(why) = self.make_extras(&self.needed(Some(next))) else {
                let started = self.blends.get(next).map(|b| (b.guest, b.target));
                self.on.extend(started);
                continue;
            };
            let waits = under_way::<G>(&self.sent, self.freed);
            if waits || !self.give_way(Some(next), pictures) {
                let with = (!waits).then(|| (self.blends.clone(), self.held.clone()));
                self.full = Some(Full { next, with, why });
                return;
            }
        }
    }

    /// Lets go the last of what may be without: a blend of auditions, then every audition that
    /// holds graphics memory or has a stage of its own, wherever it is, then a blend of the show.
    /// For blend `next` only what comes after it; for `None`, what is drawn whatever is blended.
    /// Whether there was anything.
    fn give_way(&mut self, next: Option<usize>, pictures: &mut dyn Pictures<G::Texture>) -> bool {
        let order =
            |key: &(bool, u64)| self.blends.iter().position(|b| (b.guest, b.target) == *key);
        let last = (self.on.iter()).filter(|k| next.is_none_or(|n| order(k) > Some(n)));
        let last = last.max_by_key(|k| order(k)).copied();
        let for_show = next
            .and_then(|n| self.blends.get(n))
            .is_none_or(|b| !b.guest);
        let held = pictures.holding().into_iter().filter(|(.., guest)| *guest);
        let guests: Vec<u64> = held
            .map(|(id, ..)| id)
            .chain(self.tried.drain(..))
            .collect();
        let guests: Vec<u64> = guests.into_iter().filter(|p| pictures.is_up(*p)).collect();
        if for_show && !guests.is_empty() && last.is_none_or(|(guest, _)| !guest) {
            for picture in guests {
                pictures.end(picture, TAKEN_BACK);
            }
            self.drop_guests();
        } else if let Some(last) = last {
            self.on.retain(|k| *k != last);
            self.trim(true, false, &self.needed(next));
        } else {
            return false;
        }
        self.freed = self.draws;
        self.device.free();
        true
    }

    /// The textures made for layers there for auditions alone are let go.
    fn drop_guests(&mut self) {
        self.masks.retain(|m| !m.guest);
        self.trim(false, true, &Sizes::new());
    }

    /// What the blends drawn need together, and blend `next`.
    fn needed(&self, next: Option<usize>) -> Sizes {
        let is =
            |(at, b): &(usize, &Blend)| Some(*at) == next || self.on.contains(&(b.guest, b.target));
        most_of(
            self.blends
                .iter()
                .enumerate()
                .filter(is)
                .map(|(_, b)| &b.needs),
        )
    }

    /// The kept textures that `is` picks, by size.
    fn sizes(&self, is: impl Fn(&Kept<G::Texture>) -> bool) -> Sizes {
        counted((self.warp_targets.iter().filter(|k| is(k))).map(|k| (k.size, k.of)))
    }

    /// Lets go the kept textures of one kind past those `needed`.
    fn trim(&mut self, extra: bool, guest: bool, needed: &Sizes) {
        let (mut left, before) = (needed.clone(), self.warp_targets.len());
        self.warp_targets.retain(|k| {
            (k.extra, k.guest) != (extra, guest)
                || (left.get_mut(&(k.size, k.of))).is_some_and(|n| {
                    let stays = *n > 0;
                    *n = n.saturating_sub(1);
                    stays
                })
        });
        if self.warp_targets.len() < before {
            self.freed = self.draws;
        }
    }

    /// Makes the textures for blending that are `needed` and not there, or none.
    fn make_extras(&mut self, needed: &Sizes) -> Result<(), String> {
        let (there, before) = (self.sizes(|k| k.extra), self.warp_targets.len());
        for (sort, n) in needed {
            for _ in there.get(sort).copied().unwrap_or(0)..*n {
                if let Err(why) = self.make_kept(*sort, true, false) {
                    self.warp_targets.truncate(before);
                    self.device.free();
                    return Err(why);
                }
            }
        }
        Ok(())
    }

    /// What holds memory now, whatever is blended.
    fn there(&self, pictures: &mut dyn Pictures<G::Texture>) -> Vec<Held> {
        let mut pictures = pictures.holding();
        pictures.sort_unstable();
        let pictures = pictures.into_iter().map(|(id, n, _)| Held::Picture(id, n));
        let masks = (self.masks.iter()).map(|m| Held::Mask(m.stage, m.generation));
        let lasting = self.warp_targets.iter().filter(|k| !k.extra);
        (pictures.chain(masks))
            .chain(lasting.map(|k| Held::Layer(k.size)))
            .collect()
    }

    pub fn device(&self) -> &G {
        &self.device
    }

    /// Whether what draws effects was built, once it was or could not be, and each picture
    /// blended as Normal for want of a texture, each once.
    pub fn effects_events<T: Send + Sync + 'static>(
        &mut self,
        building: Option<&mut Building<T>>,
    ) -> Vec<EffectsEvent> {
        let built = building.and_then(Building::ended).map(|b| (None, b));
        let new = self.unblended.get(self.told..).unwrap_or(&[]);
        let events = (built.into_iter())
            .chain(new.iter().map(|(id, why)| (Some(*id), Err(why.clone()))))
            .collect();
        self.told = self.unblended.len();
        events
    }

    /// Notes that the cues of `layers` with a blend mode that `looks` leaves out are drawn without
    /// it.
    fn note_unblended(&mut self, layers: &[&Layer], looks: Looks, why: &str) {
        let cues = (layers.iter()).flat_map(|l| l.cues.iter().map(move |c| (l, c)));
        for (_, cue) in cues.filter(|(l, c)| c.look.blends() && !looks.blend(l, c)) {
            self.note_without(cue.picture, why);
        }
    }

    /// Notes, once, that `picture` is drawn without all of its look.
    fn note_without(&mut self, picture: u64, why: &str) {
        if self.unblended.iter().any(|(id, _)| *id == picture) {
            return;
        }
        if self.unblended.len() >= MAX_UNBLENDED {
            self.unblended.remove(0);
            self.told = self.told.saturating_sub(1);
        }
        self.unblended.push((picture, why.to_owned()));
    }

    /// Why what stands at `place` in the order is not drawn, once it is sure that there is no
    /// room for it.
    fn no_room_for(&self, place: usize) -> Option<String> {
        match &self.full {
            _ if place >= self.allowed => Some(TOO_MUCH_BLENDED.to_owned()),
            Some(Full {
                next,
                with: Some((blends, _)),
                why,
            }) if place >= *next && *blends == self.blends => Some(why.clone()),
            _ => None,
        }
    }

    /// Notes the pictures of `layers` whose passes there is no room for.
    fn note_unworked(&mut self, layers: &[&Layer]) {
        for cue in layers.iter().flat_map(|l| &l.cues) {
            let key = (cue.guest, picture_key(cue.picture));
            if !cue.look.has_areas() || self.on.contains(&key) {
                continue;
            }
            let place = (self.blends.iter()).position(|b| (b.guest, b.target) == key);
            if let Some(why) = place.and_then(|p| self.no_room_for(p)) {
                self.note_without(cue.picture, &why);
            }
        }
    }

    /// What a target of `size` pixels shows: `layers` (bottom first), each stage's
    /// part placed by the layer's placement (its region filling its route, turned and scaled),
    /// and on each its cues' pictures (bottom first), each placed by its geometry, clipped to
    /// where the region lands, at its opacity; then `guides` over all of it, each placed as its
    /// route's whole raster. With `effects`, the cues' effects and blend modes are drawn; without
    /// (what draws them is not built), every cue is drawn plain. A plan of cues with neither is
    /// the same either way.
    ///
    /// Its blends are those [`Painter::prepare`] found room for. Where there is no room for
    /// anything else it needs, that is given way to ([`Painter::give_way`]), and an audition is
    /// over where only it needs it ([`Missing::guests`]); draws that may hold what was let go are
    /// waited for first ([`Painter::may_fit_next`]). With nothing left to give way, the picture
    /// is over, or the plan fails, as it would had no cue a blend mode.
    pub fn plan(
        &mut self,
        size: (u32, u32),
        layers: &[Layer],
        guides: &[Guide],
        effects: bool,
        pictures: &mut dyn Pictures<G::Texture>,
    ) -> Result<Plan<G::Texture>, String> {
        let mut last = false;
        if self.short.contains_key(&self.target) {
            self.device.free();
        }
        loop {
            let layers: Vec<&Layer> = layers.iter().filter(|l| is_there(l, pictures)).collect();
            let looks = if effects {
                self.looks(&layers, size)
            } else {
                Looks::Plain
            };
            let missing = match self.try_plan(size, &layers, guides, looks, last, pictures) {
                Ok(plan) => {
                    self.short.remove(&self.target);
                    self.held = self.there(pictures);
                    return Ok(plan);
                }
                Err(missing) => missing,
            };
            let upto = *self.short.entry(self.target).or_insert(self.freed);
            if under_way::<G>(&self.sent, upto) {
                return Err(missing.why);
            }
            if missing.guests.iter().any(|p| pictures.is_up(*p)) {
                for picture in missing.guests {
                    pictures.end(picture, &missing.why);
                }
                self.drop_guests();
                self.freed = self.draws;
                self.device.free();
            } else if missing.guests.is_empty() && self.give_way(None, pictures) {
                // Whatever blend went starts again only once nothing is under way that it needs.
                let (next, why) = (self.on.len(), missing.why);
                self.full = Some(Full {
                    next,
                    with: None,
                    why,
                });
            } else if missing.picture && !last {
                last = true;
                continue;
            } else {
                return Err(missing.why);
            }
            let freed = self.freed;
            self.short.values_mut().for_each(|upto| *upto = freed);
        }
    }

    /// What is blended of `layers` on the target drawn on now, of `size` pixels. The pictures
    /// that lose their modes for want of room are noted once that is sure.
    fn looks(&mut self, layers: &[&Layer], size: (u32, u32)) -> Looks {
        if guests_crowd(layers, size) {
            self.note_unblended(layers, Looks::Uncrowded, TOO_MUCH_BLENDED);
        }
        self.note_unworked(layers);
        let extras = self.sizes(|k| k.extra);
        let mut drawn = Looks::Unblended;
        for guest in [false, true] {
            let looks = Looks::of(guest, layers, size);
            let key = (guest, self.target);
            let place = (self.blends.iter()).position(|b| (b.guest, b.target) == key);
            let Some(place) = place else { continue };
            let needs = blend_needs(layers, size, looks);
            if self.on.contains(&key) && needs.iter().all(|(s, n)| extras.get(s) >= Some(n)) {
                drawn = looks;
                continue;
            }
            if let Some(why) = self.no_room_for(place) {
                self.note_unblended(layers, drawn, &why);
            }
            break;
        }
        drawn
    }

    /// [`Painter::plan`] with `looks` drawn, and nothing done about what is missing.
    fn try_plan(
        &mut self,
        size: (u32, u32),
        layers: &[&Layer],
        guides: &[Guide],
        looks: Looks,
        last: bool,
        pictures: &mut dyn Pictures<G::Texture>,
    ) -> Result<Plan<G::Texture>, Missing> {
        self.making.clear();
        let mut items = Vec::with_capacity(layers.len());
        // The passes of pictures' own effects, before any that draws the picture.
        let mut works: Vec<Pass<G::Texture>> = Vec::new();
        // Warped, blended or masked regions, and those with a cue that blends: each drawn into
        // its own texture first (one pass each), every one of them and every copy of what is
        // below counted in the draw's texture bound.
        let mut passes: Vec<Pass<G::Texture>> = Vec::new();
        let textures = self.layer_textures(layers, size, looks)?;
        for (layer, (clip, own, mask)) in layers.iter().zip(textures) {
            let pictures = &mut |c: &CuePicture| pictures.drawn(c, last);
            let place = &layer.place;
            let Some((texture, inner_size, below)) = own else {
                let canvas = Canvas::whole(place, size, clip);
                let into = Drawing {
                    items: &mut items,
                    works: &mut works,
                };
                self.layer_items(layer, &canvas, looks, None, pictures, into)?;
                continue;
            };
            let whole = all_of(inner_size);
            let mut inside = Vec::new();
            if !is_meshed(layer) {
                // Only its cues' blending needs the texture: drawn as it lands on the target,
                // then put there.
                let canvas = Canvas {
                    place,
                    size,
                    cut: Some(clip),
                    drawn: inner_size,
                    clip: whole,
                };
                let into = Drawing {
                    items: &mut inside,
                    works: &mut works,
                };
                self.layer_items(layer, &canvas, looks, below.as_ref(), pictures, into)?;
                let scaled = (whole.width, whole.height) != (clip.width, clip.height);
                let quad = QuadBytes::filling(clip, size, scaled);
                items.push(Item::Quad(quad, texture.clone(), clip));
                passes.push((texture, inside));
                continue;
            }
            let mesh = match layer.warp.as_deref().filter(|m| !m.is_empty()) {
                Some(mesh) => mesh,
                None => &WHOLE_REGION[..],
            };
            // The region filling the texture, not turned or mirrored: the turn, the mirror and
            // the scaling are the triangles' (placed by `place` below).
            let inner = Placement {
                region: place.region,
                route: inner_size,
                rotation: 0,
                scaling: RouteScaling::Stretch,
                mirror: false,
                screen: None,
                part: WHOLE_DISPLAY,
            };
            let canvas = Canvas::whole(&inner, inner_size, whole);
            let into = Drawing {
                items: &mut inside,
                works: &mut works,
            };
            self.layer_items(layer, &canvas, looks, below.as_ref(), pictures, into)?;
            if let Some(shade) = layer.grid {
                (self.grid_items(layer, shade, &inner, inner_size, whole, &mut inside))
                    .map_err(Missing::of_show)?;
            }
            let corners = mesh_bytes(mesh, place, size);
            let effect = (layer.blend.is_some() || layer.mask.is_some())
                .then(|| (Box::new(BlendBytes::of(layer)), mask));
            items.push(Item::Mesh {
                corners,
                texture: texture.clone(),
                clip,
                effect,
            });
            passes.push((texture, inside));
        }
        for layer in layers {
            let Some(shade) = layer.grid else { continue };
            // Drawn inside its own texture with the region (warped, blended or masked).
            if is_meshed(layer) {
                continue;
            }
            let place = &layer.place;
            let clip = scissor(lands_ndc(place, size), size);
            (self.grid_items(layer, shade, place, size, clip, &mut items))
                .map_err(Missing::of_show)?;
        }
        for guide in guides {
            (self.guide_quads(guide, size, &mut items)).map_err(Missing::of_show)?;
        }
        works.append(&mut passes);
        Ok(Plan {
            passes: works,
            items,
        })
    }

    /// `stage`'s `mask` as a texture, made once per generation; `guest`: for a layer there for
    /// auditions alone.
    fn mask_texture(
        &mut self,
        (stage, guest): (StageId, bool),
        mask: &crate::mask::Mask,
    ) -> Result<G::Texture, String> {
        let is = |m: &&mut KeptMask<_>| m.stage == stage && m.generation == mask.generation;
        if let Some(m) = self.masks.iter_mut().find(is) {
            m.guest &= guest;
            return Ok(m.texture.clone());
        }
        // A stage's older mask is used no more.
        self.masks.retain(|m| m.stage != stage);
        let t = (self.device).grey(mask.width as usize, mask.height as usize, &mask.pixels)?;
        if self.masks.len() >= MAX_MASK_TEXTURES {
            self.masks.remove(0);
        }
        self.masks.push(KeptMask {
            stage,
            generation: mask.generation,
            texture: t.clone(),
            guest,
        });
        Ok(t)
    }

    /// Where each of `layers` lands on a target of `size`, the textures it is drawn with, if it
    /// has any of its own, and its mask (all white without one).
    #[allow(clippy::type_complexity)]
    fn layer_textures(
        &mut self,
        layers: &[&Layer],
        size: (u32, u32),
        looks: Looks,
    ) -> Result<Vec<(Clip, Option<Own<G::Texture>>, G::Texture)>, Missing> {
        self.warp_targets.iter_mut().for_each(|k| k.used = false);
        let mut textures = Vec::with_capacity(layers.len());
        for (layer, room) in layers.iter().zip(rooms(layers, size, looks)) {
            let own = match room.own {
                Some(size) => {
                    let own = self.warp_target(layer, size, room.extra)?;
                    let below = room.blends.then(|| self.warp_target(layer, size, true));
                    let below = below.transpose()?;
                    Some((own, size, below))
                }
                None => None,
            };
            let mask = match &layer.mask {
                Some(m) => (self.mask_texture((layer.stage, layer.guest), m))
                    .map_err(|why| Missing::of_layer(layer, layer.guest, why))?,
                None => self.unmasked.clone(),
            };
            textures.push((room.clip, own, mask));
        }
        Ok(textures)
    }

    /// A texture of `size` to draw `layer` into, one not yet used by this plan: kept from an
    /// earlier frame if one of that size is, else made (the oldest not used dropped while those
    /// kept hold more than [`MAX_WARP_KEPT_PIXELS`]). `extra`: needed only for blending, and
    /// there already ([`Painter::looks`]).
    fn warp_target(
        &mut self,
        layer: &Layer,
        size: (u32, u32),
        extra: bool,
    ) -> Result<G::Texture, Missing> {
        let guest = layer.guest && !extra;
        let kept = |k: &&mut Kept<_>| {
            (k.size, k.of) == (size, None) && !k.used && (k.extra, k.guest) == (extra, guest)
        };
        if let Some(k) = self.warp_targets.iter_mut().find(kept) {
            k.used = true;
            return Ok(k.texture.clone());
        }
        let made = (self.make_kept((size, None), extra, guest))
            .map_err(|why| Missing::of_layer(layer, guest, why))?;
        while let Some(at) = spare_warp_target(&self.warp_targets) {
            self.warp_targets.remove(at);
        }
        Ok(made)
    }

    /// Makes and keeps a texture of a sort, used by the plan being made.
    fn make_kept(
        &mut self,
        (size, of): Sort,
        extra: bool,
        guest: bool,
    ) -> Result<G::Texture, String> {
        let texture = self.device.target(size)?;
        self.warp_targets.push(Kept {
            size,
            texture: texture.clone(),
            used: true,
            extra,
            of,
            guest,
        });
        Ok(texture)
    }

    /// What `layer` shows behind and in its cues' pictures on `canvas`: its picture (black, or
    /// the test card), then each cue's picture, with what `looks` draws of its own. A cue that blends
    /// does so with a copy of what is drawn so far, made in `below`; without one, as Normal. The
    /// passes of a cue's effects that read a pixel's surroundings go to the drawing's `works`.
    fn layer_items(
        &mut self,
        layer: &Layer,
        canvas: &Canvas<'_>,
        looks: Looks,
        below: Option<&G::Texture>,
        pictures: &mut dyn FnMut(&CuePicture) -> Asked<G::Texture>,
        Drawing { items, works }: Drawing<'_, G::Texture>,
    ) -> Result<(), Missing> {
        let clip = canvas.clip;
        let (w, h) = (f64::from(layer.width), f64::from(layer.height));
        let whole = Quad::flat(
            [[0.0, 0.0], [w, 0.0], [0.0, h], [w, h]],
            [0.0, 0.0, 1.0, 1.0],
        );
        // Opaque under every cue, so a blend mode always has a colour to blend with.
        items.push(Item::Quad(
            canvas.quad(&whole, 1.0, false, Colour::Premultiplied),
            self.texture_for(layer.picture).map_err(Missing::of_show)?,
            clip,
        ));
        for cue in &layer.cues {
            let drawn = pictures(cue).map_err(|why| Missing {
                picture: true,
                guests: cue.guest.then_some(cue.picture).into_iter().collect(),
                ..Missing::of_show(why)
            })?;
            let Some((texture, picture, colour)) = drawn else {
                continue;
            };
            let g = &cue.geometry;
            let Some(quad) = quad(g, picture, (layer.width, layer.height)) else {
                continue;
            };
            let opacity = (cue.opacity * g.opacity as f32).clamp(0.0, 1.0);
            let quad = canvas.quad(&quad, opacity, g.smooth, colour);
            let look = match (looks, below) {
                (Looks::Plain, _) => Chain::default(),
                (_, Some(_)) if looks.blend(layer, cue) => cue.look,
                _ => cue.look.unblended(),
            };
            if look.is_plain() {
                items.push(Item::Quad(quad, texture, clip));
                continue;
            }
            // Nothing of it shows, whatever its effects and mode.
            if opacity <= 0.0 || !quad.is_finite() {
                continue;
            }
            let (quad, texture, look) = if look.has_areas() {
                let drawn = (texture.clone(), picture, colour);
                match self.work(cue.picture, cue.guest, &look, drawn, works) {
                    Some((made, work)) => (
                        quad.of_worked(work.picture, work.size, work.spill, g.smooth),
                        made,
                        work.rest,
                    ),
                    None => (quad, texture, look.without_areas()),
                }
            } else {
                (quad, texture, look)
            };
            if !quad.is_finite() {
                continue;
            }
            if look.is_plain() {
                items.push(Item::Quad(quad, texture, clip));
                continue;
            }
            let (below, origin) = match below.filter(|_| look.blends()) {
                Some(below) => {
                    let from = quad.reach(canvas.drawn).cut(clip);
                    if from.is_empty() {
                        continue;
                    }
                    let to = below.clone();
                    items.push(Item::Copy { from, to });
                    (below.clone(), [from.x as f32, from.y as f32])
                }
                None => (self.black.clone(), [0.0; 2]),
            };
            items.push(Item::Look {
                quad,
                texture,
                clip,
                chain: Box::new(look.bytes(origin)),
                below,
            });
        }
        Ok(())
    }

    /// What the passes of `look` make of `picture`, drawn from `texture` of its size and colour:
    /// run once a frame, added to `works` the first time. `None`: there are no textures for them.
    fn work(
        &mut self,
        picture: u64,
        guest: bool,
        look: &Chain,
        (texture, size, colour): (G::Texture, (u32, u32), Colour),
        works: &mut Vec<Pass<G::Texture>>,
    ) -> Option<(G::Texture, Work)> {
        let made = self.made.iter().chain(&self.making);
        if let Some((_, texture, work)) = made.into_iter().find(|(id, ..)| *id == picture) {
            return Some((texture.clone(), work.clone()));
        }
        if !self.on.contains(&(guest, picture_key(picture))) {
            return None;
        }
        let layout = (self.worked.iter())
            .find(|w| w.picture == picture && w.native == size)?
            .layout;
        // Each slot's texture: of those of its size, the next.
        let mut kept: Vec<&Kept<_>> = (self.warp_targets.iter())
            .filter(|k| k.of == Some(picture))
            .collect();
        let mut textures: Vec<(Slot, G::Texture)> = Vec::new();
        for slot in layout.slots() {
            let at = kept.iter().position(|k| k.size == layout.size_of(slot))?;
            textures.push((slot, kept.remove(at).texture.clone()));
        }
        let get = |slot: Slot| {
            let (_, texture) = textures.iter().find(|(s, _)| *s == slot)?;
            Some(texture.clone())
        };
        let work = Work::new(look, &layout)?;
        let mut passes = Vec::with_capacity(work.passes.len());
        for step in &work.passes {
            passes.push(match step {
                Step::Take { to, part, ops } => {
                    let clip = Clip::of(*part);
                    // Texel for texel, unless it is made smaller.
                    let smaller = (part[2], part[3]) != size;
                    let mut quad = QuadBytes::filling(clip, layout.size_of(*to), smaller);
                    quad.mode = colour.mode();
                    let item = match ops {
                        Some(chain) => Item::Look {
                            quad,
                            texture: texture.clone(),
                            clip,
                            chain: chain.clone(),
                            below: self.black.clone(),
                        },
                        None => Item::Quad(quad, texture.clone(), clip),
                    };
                    (get(*to)?, vec![item])
                }
                Step::Ops {
                    from,
                    to,
                    part,
                    ops,
                } => {
                    let clip = Clip::of(*part);
                    let item = Item::Look {
                        quad: QuadBytes::in_place(clip, layout.size_of(*to)),
                        texture: get(*from)?,
                        clip,
                        chain: ops.clone(),
                        below: self.black.clone(),
                    };
                    (get(*to)?, vec![item])
                }
                Step::Area {
                    from,
                    with,
                    to,
                    part,
                    bytes,
                } => {
                    let item = Item::Area {
                        bytes: *bytes,
                        textures: [get(*from)?, get(*with)?],
                        clip: Clip::of(*part),
                    };
                    (get(*to)?, vec![item])
                }
            });
        }
        let result = get(work.result)?;
        works.append(&mut passes);
        self.making.push((picture, result.clone(), work.clone()));
        Some((result, work))
    }

    /// `layer`'s grid in `shade`, placed by `place` on a target of `size`, cut to `clip`.
    fn grid_items(
        &mut self,
        layer: &Layer,
        shade: GridShade,
        place: &Placement,
        size: (u32, u32),
        clip: Clip,
        items: &mut Vec<Item<G::Texture>>,
    ) -> Result<(), String> {
        let solid = self.solid(match shade {
            GridShade::Dark => [255, 255, 255],
            GridShade::Light => [0, 0, 0],
        })?;
        for corners in grid_bars((layer.width, layer.height), place.region) {
            let bar = Quad::flat(corners, [0.0, 0.0, 1.0, 1.0]);
            items.push(Item::Quad(
                QuadBytes::placed(&bar, place, size, 1.0, false, Colour::Premultiplied),
                solid.clone(),
                clip,
            ));
        }
        Ok(())
    }

    /// `guide`'s lines and name on a target of `size` pixels, added to `quads`. A name that
    /// cannot be drawn leaves the lines (one log line from the caller's failure would repeat
    /// every frame, so it is simply not drawn).
    fn guide_quads(
        &mut self,
        guide: &Guide,
        size: (u32, u32),
        quads: &mut Vec<Item<G::Texture>>,
    ) -> Result<(), String> {
        let place = &guide.place;
        let clip = scissor(lands_ndc(place, size), size);
        let solid = self.solid(guide.colour)?;
        for corners in guide.quads(size) {
            let bar = Quad::flat(corners, [0.0, 0.0, 1.0, 1.0]);
            quads.push(Item::Quad(
                QuadBytes::placed(&bar, place, size, 1.0, false, Colour::Premultiplied),
                solid.clone(),
                clip,
            ));
        }
        if let Some((texture, drawn)) = self.label(guide, size) {
            let name = Quad::flat(guide.label_quad(size, drawn), [0.0, 0.0, 1.0, 1.0]);
            quads.push(Item::Quad(
                QuadBytes::placed(&name, place, size, 1.0, true, Colour::Premultiplied),
                texture,
                clip,
            ));
        }
        Ok(())
    }

    /// One pixel of `colour`, opaque.
    fn solid(&mut self, colour: [u8; 3]) -> Result<G::Texture, String> {
        if let Some((_, t)) = self.solids.iter().find(|(c, _)| *c == colour) {
            return Ok(t.clone());
        }
        let [r, g, b] = colour;
        let t = self.device.texture(1, 1, &mut [b, g, r, 255])?;
        if self.solids.len() >= MAX_GUIDE_TEXTURES {
            self.solids.remove(0);
        }
        self.solids.push((colour, t.clone()));
        Ok(t)
    }

    /// `guide`'s name drawn at its height on a target of `size`, and its size in pixels; `None`
    /// when it cannot be drawn.
    fn label(&mut self, guide: &Guide, size: (u32, u32)) -> Option<(G::Texture, (u32, u32))> {
        let key = (guide.name.clone(), guide.colour, guide.label_height(size));
        if let Some((_, t, drawn)) = self.labels.iter().find(|(k, ..)| *k == key) {
            return Some((t.clone(), *drawn));
        }
        let (drawn, mut px) = G::label(&key.0, key.2, key.1).ok()?;
        let t = self
            .device
            .texture(drawn.0 as usize, drawn.1 as usize, &mut px)
            .ok()?;
        if self.labels.len() >= MAX_GUIDE_TEXTURES {
            self.labels.remove(0);
        }
        self.labels.push((key, t.clone(), drawn));
        Some((t, drawn))
    }

    /// The texture `picture` is drawn from.
    fn texture_for(&mut self, picture: Picture) -> Result<G::Texture, String> {
        match picture {
            Picture::Black => Ok(self.black.clone()),
            #[cfg(feature = "test-support")]
            Picture::TestCard(frame) => {
                if let Some((_, t)) = self.cards.iter().find(|(f, _)| *f == frame) {
                    return Ok(t.clone());
                }
                let mut px = crate::card::pixels(frame);
                // The card is RGBA; the texture is BGRA (the drawable's format).
                for p in px.as_chunks_mut::<4>().0 {
                    p.swap(0, 2);
                }
                let t = self
                    .device
                    .texture(crate::card::WIDTH, crate::card::HEIGHT, &mut px)?;
                if self.cards.len() >= MAX_CARDS {
                    self.cards.remove(0);
                }
                self.cards.push((frame, t.clone()));
                Ok(t)
            }
        }
    }
}

/// The offscreen size a probe draws a stage at: the stage's shape, at most
/// [`MAX_PROBE_SIDE`] a side, at least 1.
#[cfg(feature = "test-support")]
pub fn probe_size((w, h): (u32, u32)) -> (usize, usize) {
    let (w, h) = (f64::from(w.max(1)), f64::from(h.max(1)));
    let scale = (f64::from(MAX_PROBE_SIDE) / w.max(h)).min(1.0);
    (
        ((w * scale).round() as usize).max(1),
        ((h * scale).round() as usize).max(1),
    )
}

/// The colour (RGBA) at each of `points` (fractions from the top left) of a target of
/// `width` x `height` BGRA pixels read back into `px`, rows of `stride` bytes.
#[cfg(feature = "test-support")]
pub fn read_points(
    px: &[u8],
    (width, height): (usize, usize),
    stride: usize,
    points: &[[f32; 2]],
) -> Vec<[u8; 4]> {
    points
        .iter()
        .map(|&[x, y]| {
            let col = ((x * width as f32) as usize).min(width.saturating_sub(1));
            let row = ((y * height as f32) as usize).min(height.saturating_sub(1));
            let i = row * stride + col * 4;
            match px.get(i..i + 4) {
                Some(&[b, g, r, a]) => [r, g, b, a],
                _ => [0, 0, 0, 0],
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "test-support")]
    use crate::platform::native::{Gpu, Texture};
    #[cfg(feature = "test-support")]
    use crate::platform::pictures::given;

    #[test]
    fn a_whole_stage_fits_its_target_keeping_its_shape() {
        let fit = |stage: (u32, u32), target| ndc(Placement::whole(stage.0, stage.1).dest(target));
        assert_eq!(fit((1920, 1080), (1920, 1080)), [-1.0, -1.0, 1.0, 1.0]);
        assert_eq!(
            fit((1080, 1080), (1920, 1080)),
            [-0.5625, -1.0, 0.5625, 1.0]
        );
        assert_eq!(fit((3840, 1080), (1920, 1080)), [-1.0, -0.5, 1.0, 0.5]);
        assert_eq!(fit((0, 0), (0, 0)), [-1.0, -1.0, 1.0, 1.0]);
    }

    /// Stacked on one target the top stage covers the one below it where it lies; a black
    /// stage on top covers everything below with black.
    #[cfg(feature = "test-support")]
    #[test]
    fn the_gpu_stacks_stages_bottom_first() {
        use crate::card;
        let mut gpu = Gpu::new().unwrap();
        let layer = |n: u128, picture| Layer {
            guest: false,
            blend: Default::default(),
            mask: None,
            stage: openlab_core::StageId(uuid::Uuid::from_u128(n)),
            width: 1920,
            height: 1080,
            place: Placement::whole(1920, 1080),
            picture,
            cues: Vec::new(),
            grid: None,
            warp: None,
        };
        let points = card::barcode_points();
        let read = |gpu: &mut Gpu, layers: &[Layer]| {
            card::read_frame(
                &gpu.probe(
                    (1920, 1080),
                    layers,
                    &[],
                    &points,
                    &mut given(|_, _| Ok(None)),
                )
                .unwrap(),
            )
        };
        let a = layer(1, Picture::TestCard(1));
        let b = layer(2, Picture::TestCard(2));
        assert_eq!(read(&mut gpu, &[a.clone(), b.clone()]), Some(2));
        assert_eq!(read(&mut gpu, &[b, a.clone()]), Some(1));
        assert_eq!(read(&mut gpu, &[a, layer(3, Picture::Black)]), None);
    }

    /// VID-08: a warped region is drawn into a texture of its own pixels, or of where its route
    /// lands when that is smaller (turned back to the route's way up), never more than the
    /// largest side.
    #[test]
    fn a_warp_texture_is_the_regions_own_size_or_where_it_lands() {
        let place = |region: [u32; 4], route, rotation| Placement {
            region,
            route,
            rotation,
            scaling: openlab_core::RouteScaling::Stretch,
            mirror: false,
            screen: None,
            part: WHOLE_DISPLAY,
        };
        let target = (1920, 1080);
        assert_eq!(
            warp_target_size(&place([0, 0, 100, 50], (1920, 1080), 0), target),
            (100, 50)
        );
        assert_eq!(
            warp_target_size(&place([0, 0, 16_384, 8192], (1920, 1080), 0), target),
            (1920, 1080)
        );
        assert_eq!(
            warp_target_size(&place([0, 0, 1080, 1920], (1080, 1920), 90), target),
            (1080, 1920)
        );
        assert_eq!(
            warp_target_size(
                &place([0, 0, 16_384, 16_384], (16_384, 16_384), 0),
                (30_000, 30_000)
            ),
            (MAX_WARP_TARGET_SIDE, MAX_WARP_TARGET_SIDE)
        );
    }

    /// VID-08: however many warped regions one display shows, their textures together hold at
    /// most `MAX_WARP_DRAW_PIXELS`; and however displays and frames vary the regions drawn, the
    /// textures kept between draws hold at most `MAX_WARP_KEPT_PIXELS`, never dropping one the
    /// draw going on uses.
    #[test]
    fn warp_textures_are_bounded_per_draw_and_kept() {
        let most = openlab_core::stage_link::MAX_LINK_WARPED_REGIONS;
        let mut sizes = vec![(MAX_WARP_TARGET_SIDE, MAX_WARP_TARGET_SIDE); most];
        fit_warp_targets(&mut sizes, MAX_WARP_DRAW_PIXELS);
        let total: u64 = sizes.iter().map(|&(w, h)| pixels(w, h)).sum();
        assert!(total <= MAX_WARP_DRAW_PIXELS, "{total} pixels");
        assert!(sizes.iter().all(|&(w, h)| w >= 1 && h >= 1 && w == h));
        let mut few = vec![(1920, 1080), (100, 50)];
        fit_warp_targets(&mut few, MAX_WARP_DRAW_PIXELS);
        assert_eq!(
            few,
            [(1920, 1080), (100, 50)],
            "within the bound: as they are"
        );
        // Draws of many sizes, as `Gpu::warp_target` keeps them.
        let mut kept: Vec<Kept<()>> = Vec::new();
        for draw in 0..64u32 {
            let mut sizes: Vec<(u32, u32)> = (0..1 + draw % 40)
                .map(|i| (4000 + draw * 7 + i, 2000 + i))
                .collect();
            fit_warp_targets(&mut sizes, MAX_WARP_DRAW_PIXELS);
            kept.iter_mut().for_each(|k| k.used = false);
            let drawn = sizes.len();
            for size in sizes {
                if let Some(k) = kept.iter_mut().find(|k| k.size == size && !k.used) {
                    k.used = true;
                    continue;
                }
                kept.push(Kept {
                    size,
                    texture: (),
                    used: true,
                    extra: false,
                    of: None,
                    guest: false,
                });
                while let Some(at) = spare_warp_target(&kept) {
                    kept.remove(at);
                }
            }
            let used = kept.iter().filter(|k| k.used).count();
            assert_eq!(used, drawn, "draw {draw}");
            let total: u64 = kept.iter().map(|k| pixels(k.size.0, k.size.1)).sum();
            assert!(
                total <= MAX_WARP_KEPT_PIXELS,
                "draw {draw}: {total} pixels kept"
            );
        }
    }

    /// On this machine's GPU: more warped regions than were once kept (forty) each draw through
    /// a texture of where they land, and an unmoved mesh shows the picture as it was.
    #[cfg(feature = "test-support")]
    #[test]
    fn many_warped_regions_draw_each_through_a_texture_of_where_it_lands() {
        use crate::card;
        let mut gpu = Gpu::new().unwrap();
        let mesh: std::sync::Arc<[WarpVertex]> = openlab_core::Warp::identity(2, 2)
            .triangles(openlab_core::WarpKind::Linear)
            .into();
        let layer = |warp: Option<std::sync::Arc<[WarpVertex]>>| Layer {
            guest: false,
            blend: None,
            mask: None,
            stage: openlab_core::StageId(uuid::Uuid::nil()),
            width: 1920,
            height: 1080,
            place: Placement::whole(1920, 1080),
            picture: Picture::TestCard(5),
            cues: Vec::new(),
            grid: None,
            warp,
        };
        let points = card::barcode_points();
        let target = (960, 540);
        let plain = gpu
            .probe(
                target,
                &[layer(None)],
                &[],
                &points,
                &mut given(|_, _| Ok(None)),
            )
            .unwrap();
        let layers = vec![layer(Some(mesh)); 40];
        let warped = gpu
            .probe(target, &layers, &[], &points, &mut given(|_, _| Ok(None)))
            .unwrap();
        assert_eq!(card::read_frame(&plain), Some(5));
        assert_eq!(card::read_frame(&warped), Some(5));
        assert_eq!(gpu.painter.warp_targets.len(), 40);
        assert!(gpu.painter.warp_targets.iter().all(|k| k.size == target));
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn probes_draw_at_most_the_largest_side_in_the_stage_shape() {
        assert_eq!(probe_size((1920, 1080)), (1024, 576));
        assert_eq!(probe_size((16, 9)), (16, 9));
        assert_eq!(probe_size((16_384, 1)), (1024, 1));
    }

    /// On this machine's GPU: a region draws only its part of the stage, filling where its
    /// route lands; a quarter turn is clockwise (the card's red top left lands top right); fit
    /// leaves black where the route does not reach.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_region_draws_its_part_turned_and_scaled_by_its_route() {
        use crate::card::{BLUE, GREEN, RED, YELLOW};
        let mut gpu = Gpu::new().unwrap();
        let corners = [[0.1, 0.4], [0.9, 0.4], [0.1, 0.9], [0.9, 0.9]];
        let draw = |gpu: &mut Gpu, place: Placement, target: (u32, u32)| {
            let layer = Layer {
                guest: false,
                blend: Default::default(),
                mask: None,
                stage: openlab_core::StageId(uuid::Uuid::nil()),
                width: 1920,
                height: 1080,
                place,
                picture: Picture::TestCard(1),
                cues: Vec::new(),
                grid: None,
                warp: None,
            };
            gpu.probe(target, &[layer], &[], &corners, &mut given(|_, _| Ok(None)))
                .unwrap()
        };
        let place = |region, route, rotation, scaling| Placement {
            region,
            route,
            rotation,
            scaling,
            mirror: false,
            screen: None,
            part: WHOLE_DISPLAY,
        };
        // The stage's left half alone, filling a route of its own shape: red above, blue below.
        let left = draw(
            &mut gpu,
            place(
                [0, 0, 960, 1080],
                (960, 1080),
                0,
                openlab_core::RouteScaling::Fill,
            ),
            (960, 1080),
        );
        assert_eq!(left, [RED, RED, BLUE, BLUE]);
        // The whole stage turned a quarter clockwise on a portrait target.
        let turned = draw(
            &mut gpu,
            place(
                [0, 0, 1920, 1080],
                (1920, 1080),
                90,
                openlab_core::RouteScaling::Fill,
            ),
            (1080, 1920),
        );
        let probe = |gpu: &mut Gpu, points: &[[f32; 2]]| {
            let layer = Layer {
                guest: false,
                blend: Default::default(),
                mask: None,
                stage: openlab_core::StageId(uuid::Uuid::nil()),
                width: 1920,
                height: 1080,
                place: place(
                    [0, 0, 1920, 1080],
                    (1920, 1080),
                    90,
                    openlab_core::RouteScaling::Fill,
                ),
                picture: Picture::TestCard(1),
                cues: Vec::new(),
                grid: None,
                warp: None,
            };
            gpu.probe(
                (1080, 1920),
                &[layer],
                &[],
                points,
                &mut given(|_, _| Ok(None)),
            )
            .unwrap()
        };
        assert_eq!(turned.len(), 4);
        // Below the barcode band (now down the right edge): top left blue, top right red,
        // bottom left yellow, bottom right green.
        assert_eq!(
            probe(
                &mut gpu,
                &[[0.3, 0.25], [0.6, 0.25], [0.3, 0.75], [0.6, 0.75]]
            ),
            [BLUE, RED, YELLOW, GREEN]
        );
        // Fit on a square target: black above and below the route.
        let fit = draw(
            &mut gpu,
            place(
                [0, 0, 1920, 1080],
                (1920, 1080),
                0,
                openlab_core::RouteScaling::Fit,
            ),
            (1000, 1000),
        );
        assert_eq!(fit[0], RED);
        let edges = {
            let layer = Layer {
                guest: false,
                blend: Default::default(),
                mask: None,
                stage: openlab_core::StageId(uuid::Uuid::nil()),
                width: 1920,
                height: 1080,
                place: place(
                    [0, 0, 1920, 1080],
                    (1920, 1080),
                    0,
                    openlab_core::RouteScaling::Fit,
                ),
                picture: Picture::TestCard(1),
                cues: Vec::new(),
                grid: None,
                warp: None,
            };
            gpu.probe(
                (1000, 1000),
                &[layer],
                &[],
                &[[0.5, 0.05], [0.5, 0.95]],
                &mut given(|_, _| Ok(None)),
            )
            .unwrap()
        };
        assert_eq!(edges, [[0, 0, 0, 255], [0, 0, 0, 255]]);
    }

    /// The draw itself, on this machine's GPU: a black stage reads black; the test card reads
    /// its frame number and its four colours. (Fails, not skips, on a computer without a GPU.)
    #[cfg(feature = "test-support")]
    #[test]
    fn the_gpu_draws_black_and_the_test_card_as_they_read_back() {
        use crate::card;
        let mut gpu = Gpu::new().unwrap();
        let quads = card::quadrant_points();
        let layer = |picture| Layer {
            guest: false,
            blend: Default::default(),
            mask: None,
            stage: openlab_core::StageId(uuid::Uuid::nil()),
            width: 1280,
            height: 720,
            place: Placement::whole(1280, 720),
            picture,
            cues: Vec::new(),
            grid: None,
            warp: None,
        };
        let black = gpu
            .probe(
                (1920, 1080),
                &[layer(Picture::Black)],
                &[],
                &quads,
                &mut given(|_, _| Ok(None)),
            )
            .unwrap();
        assert_eq!(black, vec![[0, 0, 0, 255]; 4]);
        let mut points = card::barcode_points().to_vec();
        points.extend_from_slice(&quads);
        let read = gpu
            .probe(
                (1280, 720),
                &[layer(Picture::TestCard(4242))],
                &[],
                &points,
                &mut given(|_, _| Ok(None)),
            )
            .unwrap();
        assert_eq!(card::read_frame(&read[..card::CELLS]), Some(4242));
        assert_eq!(
            read[card::CELLS..],
            [card::RED, card::GREEN, card::BLUE, card::YELLOW]
        );
    }

    /// #821 GD1, GD4, GD5: on this machine's GPU a route's guides are drawn over the stage
    /// in the guide's colour: the outline on the route's edges as its scaling puts it on the
    /// display (fill on a display of another shape cuts the sides off, so only the top and
    /// bottom lines show), the centre lines, and the name in the top left quarter; everything
    /// else is the stage as drawn without guides. Turned a quarter, the outline and the name turn
    /// with the route.
    #[cfg(feature = "test-support")]
    #[test]
    fn guides_draw_their_outline_centre_lines_and_name_over_the_stage_as_the_route_is_placed() {
        use openlab_core::RouteScaling;
        const CYAN: [u8; 4] = [0, 200, 255, 255];
        let mut gpu = Gpu::new().unwrap();
        let display = (1280, 1024);
        let place = |rotation, scaling| Placement {
            region: [0, 0, 1920, 1080],
            route: (1920, 1080),
            rotation,
            scaling,
            mirror: false,
            screen: Some(display),
            part: WHOLE_DISPLAY,
        };
        let layer = |rotation, scaling| Layer {
            guest: false,
            blend: Default::default(),
            mask: None,
            stage: openlab_core::StageId(uuid::Uuid::nil()),
            width: 1920,
            height: 1080,
            place: place(rotation, scaling),
            picture: Picture::TestCard(1),
            cues: Vec::new(),
            grid: None,
            warp: None,
        };
        let guide = |rotation, scaling| Guide {
            route: openlab_core::RouteId(uuid::Uuid::nil()),
            name: "Output 1".into(),
            colour: [0, 200, 255],
            place: place(rotation, scaling),
        };
        let mut read = |rotation, scaling, guided: bool, points: &[[f32; 2]]| {
            let guides = if guided {
                vec![guide(rotation, scaling)]
            } else {
                Vec::new()
            };
            gpu.probe(
                display,
                &[layer(rotation, scaling)],
                &guides,
                points,
                &mut given(|_, _| Ok(None)),
            )
            .unwrap()
        };
        // Fill: top and bottom outline, centre lines; the sides are cut off, so the card shows
        // at the display's left and right edges.
        let lines = [[0.3, 0.001], [0.3, 0.999], [0.5, 0.8], [0.2, 0.5]];
        let fill = RouteScaling::Fill;
        assert_eq!(read(0, fill, true, &lines), [CYAN; 4]);
        let clear = [[0.001, 0.75], [0.999, 0.75], [0.75, 0.75], [0.62, 0.62]];
        assert_eq!(read(0, fill, true, &clear), read(0, fill, false, &clear));
        assert!(read(0, fill, true, &clear).iter().all(|c| *c != CYAN));
        // The name: some of its pixels in the colour, in the top left quarter of the route.
        let grid = |x0: f32, y0: f32, x1: f32, y1: f32| -> Vec<[f32; 2]> {
            (0..24)
                .flat_map(|i| (0..8).map(move |j| (i, j)))
                .map(|(i, j)| {
                    [
                        x0 + (x1 - x0) * i as f32 / 23.0,
                        y0 + (y1 - y0) * j as f32 / 7.0,
                    ]
                })
                .collect()
        };
        // The route's top left quarter at fill: placed 1820 pixels wide from x -270, the name
        // centred a quarter across (x 0.14) and a quarter down.
        let name = grid(0.08, 0.225, 0.2, 0.275);
        assert!(
            read(0, fill, true, &name).contains(&CYAN),
            "the name is drawn"
        );
        assert!(!read(0, fill, false, &name).contains(&CYAN));
        // Turned a quarter clockwise and fitted: the route's top edge runs down the right of
        // its place, so the outline's lines stand left and right, and the name moves to the
        // top right quarter of the turned route.
        let fit = RouteScaling::Fit;
        // Fitted, the turned route is 576 x 1024, centred: from x 0.275 to 0.725.
        assert_eq!(
            read(
                90,
                fit,
                true,
                &[[0.277, 0.3], [0.723, 0.3], [0.5, 0.001], [0.5, 0.999]]
            ),
            [CYAN; 4]
        );
        assert_eq!(
            read(90, fit, true, &[[0.1, 0.5]]),
            [[0, 0, 0, 255]],
            "fit: black beside it"
        );
        let turned = grid(0.6, 0.16, 0.66, 0.34);
        assert!(
            read(90, fit, true, &turned).contains(&CYAN),
            "the name turned with the route"
        );
        let unturned = grid(0.3, 0.225, 0.45, 0.275);
        assert!(!read(90, fit, true, &unturned).contains(&CYAN));
        // The name is not turned with the route (#887): it is wider than high on the display,
        // so it reaches left and right of its centre (x 0.61) where a turned name, a narrow
        // column, would not.
        let wide = grid(0.53, 0.22, 0.57, 0.28);
        let tall = grid(0.605, 0.12, 0.62, 0.17);
        assert!(read(90, fit, true, &wide).contains(&CYAN), "reads sideways");
        assert!(
            !read(90, fit, true, &tall).contains(&CYAN),
            "not up and down"
        );
        // Guides alone are drawn see-through (#887): the lines opaque in their colour, between
        // them nothing at all (the window shows what is behind it), the name in its colour.
        let mut see = |points: &[[f32; 2]]| {
            gpu.probe_clear(
                display,
                &[],
                &[guide(0, fill)],
                true,
                points,
                &mut given(|_, _| Ok(None)),
            )
            .unwrap()
        };
        assert_eq!(see(&[[0.3, 0.001], [0.5, 0.8]]), [CYAN; 2], "the lines");
        assert_eq!(
            see(&[[0.75, 0.75], [0.62, 0.62]]),
            [[0, 0, 0, 0]; 2],
            "between the lines: transparent"
        );
        assert!(see(&name).contains(&CYAN), "the name over nothing");
    }

    /// Each draw is timed by the graphics card itself, told once with what it was drawn on.
    #[test]
    #[cfg(feature = "test-support")]
    fn the_graphics_card_says_how_long_a_draw_took_it() {
        let mut gpu = Gpu::new().unwrap();
        let mut ended = 0.0;
        for _ in 0..3 {
            let size = (1024, 1024);
            (gpu.probe(size, &[], &[], &[[0.5; 2]], &mut given(|_, _| Ok(None)))).unwrap();
            // The probe has waited for the draw.
            let CardTimes { done, waiting } = gpu.painter.take_times();
            assert_eq!((done.len(), waiting.len()), (1, 0), "{done:?}");
            let took = done[0].end - done[0].start;
            assert!(took > 0.0 && took < 10.0, "{took}");
            assert!(done[0].start >= ended);
            assert_eq!(done[0].target, target_key("probe"));
            ended = done[0].end;
        }
        assert_eq!(gpu.painter.take_times(), CardTimes::default());
    }

    /// Draws stage-sized pictures over black on a stage of `stage` in a target of `target`,
    /// and reads `points` (fractions of the target).
    #[cfg(feature = "test-support")]
    fn draw_pictures(
        stage: (u32, u32),
        target: (u32, u32),
        cues: &[(Vec<u8>, (u32, u32), VideoGeometry)],
        points: &[[f32; 2]],
    ) -> Vec<[u8; 4]> {
        let mut gpu = Gpu::new().unwrap();
        let textures: Vec<Texture> = cues
            .iter()
            .map(|(px, (w, h), _)| {
                gpu.device()
                    .texture(*w as usize, *h as usize, &mut px.clone())
                    .unwrap()
            })
            .collect();
        let layer = Layer {
            guest: false,
            blend: Default::default(),
            mask: None,
            stage: openlab_core::StageId(uuid::Uuid::nil()),
            width: stage.0,
            height: stage.1,
            place: Placement::whole(stage.0, stage.1),
            picture: Picture::Black,
            cues: cues
                .iter()
                .enumerate()
                .map(|(i, (_, _, geometry))| CuePicture {
                    speed: 1.0,
                    picture: i as u64,
                    position: 0.0,
                    left: f64::INFINITY,
                    next: None,
                    held: false,
                    last: false,
                    pass: 0,
                    opacity: 1.0,
                    at_refresh: false,
                    look: Chain::default(),
                    geometry: *geometry,
                    guest: false,
                })
                .collect(),
            grid: None,
            warp: None,
        };
        gpu.probe(
            target,
            &[layer],
            &[],
            points,
            &mut given(|c, _| {
                let i = c.picture as usize;
                Ok(Some((
                    textures[i].clone(),
                    cues[i].1,
                    Colour::Premultiplied,
                )))
            }),
        )
        .unwrap()
    }

    /// BGRA pixels, premultiplied, from RGBA.
    #[cfg(feature = "test-support")]
    fn bgra(rgba: &[[u8; 4]]) -> Vec<u8> {
        rgba.iter()
            .flat_map(|[r, g, b, a]| [*b, *g, *r, *a])
            .collect()
    }

    /// A pixel the file leaves transparent stays transparent at full opacity (what is below
    /// shows through); at half opacity an opaque pixel is half over what is below (VID-04).
    #[cfg(feature = "test-support")]
    #[test]
    fn transparent_pixels_stay_transparent_and_opacity_blends_over_what_is_below() {
        let green = (bgra(&[[0, 255, 0, 255]]), (1, 1), VideoGeometry::default());
        let stretch = VideoGeometry {
            fill_style: openlab_core::FillStyle::Stretch,
            smooth: false,
            ..VideoGeometry::default()
        };
        let half_clear = bgra(&[[255, 0, 0, 255], [0, 0, 0, 0]]);
        let points = [[0.25, 0.5], [0.75, 0.5]];
        let read = draw_pictures(
            (64, 64),
            (64, 64),
            &[green.clone(), (half_clear.clone(), (2, 1), stretch)],
            &points,
        );
        assert_eq!(read, vec![[255, 0, 0, 255], [0, 255, 0, 255]]);
        let half = VideoGeometry {
            opacity: 0.5,
            ..stretch
        };
        let read = draw_pictures(
            (64, 64),
            (64, 64),
            &[green, (half_clear, (2, 1), half)],
            &points,
        );
        let [r, g, _, _] = read[0];
        assert!(
            (126..=129).contains(&r) && (126..=129).contains(&g),
            "{read:?}"
        );
        assert_eq!(read[1], [0, 255, 0, 255]);
    }

    /// Smoothing off: a scaled-up picture keeps hard pixel edges; on, the edge is blended.
    #[cfg(feature = "test-support")]
    #[test]
    fn smooth_off_keeps_hard_pixel_edges() {
        let red_blue = bgra(&[[255, 0, 0, 255], [0, 0, 255, 255]]);
        let g = |smooth| VideoGeometry {
            fill_style: openlab_core::FillStyle::Stretch,
            smooth,
            ..VideoGeometry::default()
        };
        let near_middle = [[0.45, 0.5]];
        let hard = draw_pictures(
            (64, 64),
            (64, 64),
            &[(red_blue.clone(), (2, 1), g(false))],
            &near_middle,
        );
        assert_eq!(hard, vec![[255, 0, 0, 255]]);
        let soft = draw_pictures(
            (64, 64),
            (64, 64),
            &[(red_blue, (2, 1), g(true))],
            &near_middle,
        );
        let [r, _, b, _] = soft[0];
        assert!(r < 255 && b > 0, "{soft:?}");
    }

    /// A picture that overflows its stage (fill, or moved off it) is not drawn outside the
    /// stage's part of the display.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_picture_never_draws_outside_its_stage() {
        let wide_red = bgra(&[[255, 0, 0, 255]; 4]);
        let fill = VideoGeometry {
            fill_style: openlab_core::FillStyle::Fill,
            ..VideoGeometry::default()
        };
        // A square stage in a wide display: bars at the sides stay black.
        let read = draw_pictures(
            (100, 100),
            (200, 100),
            &[(wide_red, (4, 1), fill)],
            &[[0.1, 0.5], [0.5, 0.5], [0.9, 0.5]],
        );
        assert_eq!(read, vec![[0, 0, 0, 255], [255, 0, 0, 255], [0, 0, 0, 255]]);
    }

    /// A picture turned about Y (VID-04, 3D rotation) is drawn in perspective: its left edge,
    /// nearer the audience, is taller than its right, and the texture is spread over the turn
    /// so its two halves meet left of where they would on a flat trapezium (the near half is
    /// larger). Turned 180 it is mirrored.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_picture_turned_about_y_is_drawn_in_perspective() {
        use openlab_core::{Axis, Orientation};
        // Left half red, right half blue, the size of the stage, in custom mode.
        let red_blue = bgra(&[[255, 0, 0, 255], [0, 0, 255, 255]]);
        let turned = |degrees| VideoGeometry {
            fill_stage: false,
            scale: openlab_core::Pair { x: 32.0, y: 64.0 },
            orientation: Orientation::about_axis(Axis::Y, degrees),
            smooth: false,
            ..VideoGeometry::default()
        };
        let q = openlab_core::quad(&turned(60.0), (2, 1), (64, 64)).unwrap();
        // Taller at the left (near) edge than the right.
        assert!(q.corners[2][1] - q.corners[0][1] > q.corners[3][1] - q.corners[1][1] + 1.0);
        let x_mid = (q.corners[0][0] + q.corners[1][0]) / 2.0 / 64.0;
        // Just right of the flat middle of the shape: still the near (red) half.
        let read = draw_pictures(
            (64, 64),
            (64, 64),
            &[(red_blue.clone(), (2, 1), turned(60.0))],
            &[[(x_mid + 0.02) as f32, 0.5]],
        );
        assert_eq!(
            read,
            vec![[255, 0, 0, 255]],
            "the near half reaches past the middle"
        );
        // 180: mirrored, blue on the left.
        let read = draw_pictures(
            (64, 64),
            (64, 64),
            &[(red_blue, (2, 1), turned(180.0))],
            &[[0.25, 0.5], [0.75, 0.5]],
        );
        assert_eq!(read, vec![[0, 0, 255, 255], [255, 0, 0, 255]]);
    }

    /// Draws one picture of `size` from `texture` (holding `colour`) stretched over a 64 x 64
    /// stage, nearest-neighbour, and reads `points`.
    #[cfg(feature = "test-support")]
    fn draw_texture(
        gpu: &mut Gpu,
        texture: &Texture,
        size: (u32, u32),
        colour: Colour,
        points: &[[f32; 2]],
    ) -> Vec<[u8; 4]> {
        let layer = Layer {
            guest: false,
            blend: Default::default(),
            mask: None,
            stage: openlab_core::StageId(uuid::Uuid::nil()),
            width: 64,
            height: 64,
            place: Placement::whole(64, 64),
            picture: Picture::Black,
            cues: vec![CuePicture {
                look: Chain::default(),
                speed: 1.0,
                picture: 0,
                position: 0.0,
                left: f64::INFINITY,
                next: None,
                held: false,
                last: false,
                pass: 0,
                opacity: 1.0,
                at_refresh: false,
                geometry: VideoGeometry {
                    fill_style: openlab_core::FillStyle::Stretch,
                    smooth: false,
                    ..VideoGeometry::default()
                },
                guest: false,
            }],
            grid: None,
            warp: None,
        };
        gpu.probe(
            (64, 64),
            &[layer],
            &[],
            points,
            &mut given(|_, _| Ok(Some((texture.clone(), size, colour)))),
        )
        .unwrap()
    }

    /// HAP, HAP Alpha and HAP Q textures (made by the test writer) drawn as the stage draws a
    /// movie's frame: each quadrant's colour, HAP Alpha's half alpha blended once over black
    /// (premultiplied as it is drawn), HAP Q's YCoCg turned back into RGB, HAP's and HAP Q's
    /// alpha ignored (opaque; HAP's three-colour-mode blocks:
    /// `a_hap_dxt1_block_in_three_colour_mode_draws_opaque_black`). A size that is not a whole
    /// number of blocks draws too.
    #[cfg(feature = "test-support")]
    #[test]
    fn hap_textures_draw_their_colours() {
        use crate::hap::write;
        let mut gpu = Gpu::new().unwrap();
        // A GPU without BC textures fails this test: no HAP movie can be drawn there.
        let (w, h) = (8u32, 8u32);
        let mut rgba = Vec::new();
        for y in 0..h {
            for x in 0..w {
                rgba.extend(match (x >= w / 2, y >= h / 2) {
                    (false, false) => [255, 0, 0, 255],
                    (true, false) => [0, 255, 0, 255],
                    (false, true) => [0, 0, 255, 255],
                    (true, true) => [255, 255, 0, 128],
                });
            }
        }
        let points = [[0.25, 0.25], [0.75, 0.25], [0.25, 0.75], [0.75, 0.75]];
        let near = |got: &[[u8; 4]], want: &[[u8; 4]], by: u8| {
            got.iter()
                .zip(want)
                .all(|(g, w)| g.iter().zip(w).all(|(a, b)| a.abs_diff(*b) <= by))
        };
        let opaque = [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 0, 255],
        ];
        let half = [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [128, 128, 0, 255],
        ];
        for (variant, want, by) in [
            (Variant::Hap, opaque, 0),
            (Variant::HapAlpha, half, 2),
            (Variant::HapQ, opaque, 6),
        ] {
            let (format, colour) = hap_texture(variant);
            let t = gpu.device().empty(w as usize, h as usize, format).unwrap();
            let mut px = write::texture(variant, w, h, &rgba);
            gpu.device()
                .replace(&t, (w, h), &mut px, variant.row_bytes(w))
                .unwrap();
            let read = draw_texture(&mut gpu, &t, (w, h), colour, &points);
            assert!(near(&read, &want, by), "{variant:?}: {read:?}");
        }
        // 6 x 5: the last row and column of blocks run past the picture's edge.
        let green: Vec<u8> = [0u8, 255, 0, 255].repeat(30);
        for variant in [Variant::Hap, Variant::HapAlpha, Variant::HapQ] {
            let (format, colour) = hap_texture(variant);
            let t = gpu.device().empty(6, 5, format).unwrap();
            let mut px = write::texture(variant, 6, 5, &green);
            gpu.device()
                .replace(&t, (6, 5), &mut px, variant.row_bytes(6))
                .unwrap();
            let read = draw_texture(&mut gpu, &t, (6, 5), colour, &[[0.9, 0.9]]);
            assert!(near(&read, &[[0, 255, 0, 255]], 6), "{variant:?}: {read:?}");
            // Too few bytes for the texture: refused, never read past.
            assert!(
                gpu.device()
                    .replace(&t, (6, 5), &mut px[..8], variant.row_bytes(6))
                    .is_err()
            );
        }
    }

    /// A HAP (DXT1) block in its three-colour mode (endpoint 0 not above endpoint 1) whose
    /// texels all take index 3 samples as transparent black; HAP is an RGB format, so it is
    /// drawn opaque black over a red picture beneath, never letting the red through.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_hap_dxt1_block_in_three_colour_mode_draws_opaque_black() {
        let mut gpu = Gpu::new().unwrap();
        let red = gpu.device().texture(1, 1, &mut [0, 0, 255, 255]).unwrap();
        let (format, colour) = hap_texture(Variant::Hap);
        let hap = gpu.device().empty(4, 4, format).unwrap();
        // Endpoints white then black (0xFFFF > 0x0000 would be four-colour mode: reversed
        // here), every index 3.
        let mut block = [0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
        gpu.device()
            .replace(&hap, (4, 4), &mut block, Variant::Hap.row_bytes(4))
            .unwrap();
        let cue = |picture| CuePicture {
            look: Chain::default(),
            speed: 1.0,
            picture,
            position: 0.0,
            left: f64::INFINITY,
            next: None,
            held: false,
            last: false,
            pass: 0,
            opacity: 1.0,
            at_refresh: false,
            geometry: VideoGeometry {
                fill_style: openlab_core::FillStyle::Stretch,
                smooth: false,
                ..VideoGeometry::default()
            },
            guest: false,
        };
        let layer = Layer {
            guest: false,
            blend: Default::default(),
            mask: None,
            stage: openlab_core::StageId(uuid::Uuid::nil()),
            width: 64,
            height: 64,
            place: Placement::whole(64, 64),
            picture: Picture::Black,
            cues: vec![cue(0), cue(1)],
            grid: None,
            warp: None,
        };
        let read = gpu
            .probe(
                (64, 64),
                &[layer],
                &[],
                &[[0.5, 0.5]],
                &mut given(|c, _| {
                    Ok(Some(if c.picture == 0 {
                        (red.clone(), (1, 1), Colour::Premultiplied)
                    } else {
                        (hap.clone(), (4, 4), colour)
                    }))
                }),
            )
            .unwrap();
        assert_eq!(read, vec![[0, 0, 0, 255]]);
    }

    /// A white picture stretched over a stage of `stage`, drawn as one layer with `blend` and
    /// `mask`, over a green layer when `over_green`; read at `points`.
    #[cfg(feature = "test-support")]
    fn draw_blended(
        stage: (u32, u32),
        target: (u32, u32),
        blend: Option<crate::host::LayerBlend>,
        mask: Option<crate::mask::Mask>,
        over_green: bool,
        points: &[[f32; 2]],
    ) -> Vec<[u8; 4]> {
        let mut gpu = Gpu::new().unwrap();
        let white = gpu
            .device()
            .texture(1, 1, &mut [255, 255, 255, 255])
            .unwrap();
        let green = gpu.device().texture(1, 1, &mut [0, 255, 0, 255]).unwrap();
        let stretch = VideoGeometry {
            fill_style: openlab_core::FillStyle::Stretch,
            ..VideoGeometry::default()
        };
        let layer = |picture: u64, blend, mask| Layer {
            guest: false,
            blend,
            mask,
            stage: openlab_core::StageId(uuid::Uuid::from_u128(u128::from(picture))),
            width: stage.0,
            height: stage.1,
            place: Placement::whole(stage.0, stage.1),
            picture: Picture::Black,
            cues: vec![CuePicture {
                look: Chain::default(),
                speed: 1.0,
                picture,
                position: 0.0,
                left: f64::INFINITY,
                next: None,
                held: false,
                last: false,
                pass: 0,
                opacity: 1.0,
                at_refresh: false,
                geometry: stretch,
                guest: false,
            }],
            grid: None,
            warp: None,
        };
        let mut layers = Vec::new();
        if over_green {
            layers.push(layer(1, None, None));
        }
        layers.push(layer(0, blend, mask));
        gpu.probe(
            target,
            &layers,
            &[],
            points,
            &mut given(|c, _| {
                let t = if c.picture == 0 { &white } else { &green };
                Ok(Some((t.clone(), (1, 1), Colour::Premultiplied)))
            }),
        )
        .unwrap()
    }

    /// VID-09 "Blend curve" on the GPU: region A (0-1920 of a 3400 stage, B overlapping from
    /// 1480) fades across the overlap as `openlab_core::blend_factor` says, at gamma 1 and 0.8,
    /// whole outside it and black past its edge.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_blended_region_fades_across_its_overlap_as_the_blend_maths_says() {
        let rects = vec![
            openlab_core::BlendRect {
                edges: [0.0, 0.0, 1920.0, 1080.0],
                widths: [0.0, 0.0, 440.0, 0.0],
                auto: true,
            },
            openlab_core::BlendRect {
                edges: [1480.0, 0.0, 3400.0, 1080.0],
                widths: [0.0, 440.0, 0.0, 0.0],
                auto: true,
            },
        ];
        // A probe of 3400 x 1080 is drawn at 1024 x 325: points in stage pixels.
        let xs: [f64; 7] = [100.0, 1500.0, 1590.0, 1700.0, 1810.0, 1900.0, 2500.0];
        let points: Vec<[f32; 2]> = xs.iter().map(|x| [(x / 3400.0) as f32, 0.5]).collect();
        for gamma in [1.0, 0.8] {
            let blend = crate::host::LayerBlend {
                rects: rects.clone(),
                own: 0,
                gamma,
            };
            let read = draw_blended(
                (3400, 1080),
                (3400, 1080),
                Some(blend),
                None,
                false,
                &points,
            );
            for (x, got) in xs.iter().zip(&read) {
                // The probe's pixel centre in stage pixels.
                let col = ((x / 3400.0) * 1024.0).floor();
                let px = (col + 0.5) * 3400.0 / 1024.0;
                let want = openlab_core::blend_factor(&rects, 0, px, 540.0, gamma) * 255.0;
                assert!(
                    (f64::from(got[0]) - want).abs() <= 3.0,
                    "gamma {gamma} x {x}: {got:?} want {want}"
                );
            }
        }
    }

    /// VID-09 "More than two overlaps" on the GPU, where regions overlap only partly: region A
    /// (0-1100 x 0-700) with B (800-1920 x 0-700) and C (500-1400 x 500-1080, a typed top
    /// blend) on a 1920 x 1080 stage. A is whole where it alone lights the stage, and fades
    /// where the others cover it as `openlab_core::blend_factor` says.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_partly_overlapped_region_is_whole_where_it_alone_lights_the_stage() {
        let rect = |edges: [f64; 4], widths: [f64; 4], auto| openlab_core::BlendRect {
            edges,
            widths,
            auto,
        };
        let rects = vec![
            rect([0.0, 0.0, 1100.0, 700.0], [0.0, 0.0, 600.0, 200.0], true),
            rect([800.0, 0.0, 1920.0, 700.0], [0.0, 300.0, 0.0, 200.0], true),
            rect(
                [500.0, 500.0, 1400.0, 1080.0],
                [120.0, 0.0, 0.0, 0.0],
                false,
            ),
        ];
        // Stage points: A alone (row 100 left of B, and row 400 left of C), A with B, A with
        // B and C, A with C.
        let at: [[f64; 2]; 6] = [
            [524.0, 100.0],
            [780.0, 100.0],
            [300.0, 650.0],
            [950.0, 100.0],
            [950.0, 650.0],
            [600.0, 650.0],
        ];
        let points: Vec<[f32; 2]> = (at.iter())
            .map(|[x, y]| [(x / 1920.0) as f32, (y / 1080.0) as f32])
            .collect();
        let blend = crate::host::LayerBlend {
            rects: rects.clone(),
            own: 0,
            gamma: 1.0,
        };
        let read = draw_blended(
            (1920, 1080),
            (1920, 1080),
            Some(blend),
            None,
            false,
            &points,
        );
        for ([x, y], got) in at.iter().zip(&read) {
            // The probe's pixel centre in stage pixels (1920 x 1080 is probed at 1024 x 576).
            let px = (((x / 1920.0) * 1024.0).floor() + 0.5) * 1920.0 / 1024.0;
            let py = (((y / 1080.0) * 576.0).floor() + 0.5) * 1080.0 / 576.0;
            let want = openlab_core::blend_factor(&rects, 0, px, py, 1.0) * 255.0;
            assert!(
                (f64::from(got[0]) - want).abs() <= 3.0,
                "({x}, {y}): {got:?} want {want}"
            );
        }
        assert!(
            read[0][0] >= 252 && read[1][0] >= 252 && read[2][0] >= 252,
            "{read:?}"
        );
    }

    /// A stage's mask uploaded again for a new generation replaces its old texture, so the GPU
    /// keeps one mask a stage however often its file changes.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_stages_new_mask_replaces_its_old_texture() {
        let mut gpu = Gpu::new().unwrap();
        let mask = |generation| crate::mask::Mask {
            generation,
            width: 2,
            height: 1,
            pixels: std::sync::Arc::new(vec![0, 255]),
        };
        let (a, b) = (
            StageId(uuid::Uuid::from_u128(1)),
            StageId(uuid::Uuid::from_u128(2)),
        );
        for generation in 1..40 {
            gpu.painter
                .mask_texture((a, false), &mask(generation))
                .unwrap();
        }
        gpu.painter.mask_texture((b, false), &mask(40)).unwrap();
        let kept: Vec<(StageId, u64)> = gpu
            .painter
            .masks
            .iter()
            .map(|m| (m.stage, m.generation))
            .collect();
        assert_eq!(kept, [(a, 39), (b, 40)]);
        // The same generation again is the texture already made.
        gpu.painter.mask_texture((a, false), &mask(39)).unwrap();
        assert_eq!(gpu.painter.masks.len(), 2);
    }

    /// Stage masks on the GPU: white shows the stage, black lets what is below show through
    /// (a lower stage, or black), grey half of each.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_mask_shows_the_stage_where_white_and_what_is_below_where_black() {
        let mask = crate::mask::Mask {
            generation: 1,
            width: 3,
            height: 1,
            pixels: std::sync::Arc::new(vec![255, 128, 0]),
        };
        // Nearest the pixel centres of the three mask columns.
        let points = [[1.0 / 6.0, 0.5], [0.5, 0.5], [5.0 / 6.0, 0.5]];
        // The mask is sampled smoothly: a point near a column's centre reads within a step.
        let near = |got: [u8; 4], want: [u8; 4]| {
            got.iter()
                .zip(want)
                .all(|(g, w)| (i16::from(*g) - i16::from(w)).abs() <= 3)
        };
        let read = draw_blended(
            (300, 100),
            (300, 100),
            None,
            Some(mask.clone()),
            false,
            &points,
        );
        assert!(near(read[0], [255, 255, 255, 255]), "{read:?}");
        assert!((124..=131).contains(&read[1][0]), "{read:?}");
        assert!(near(read[2], [0, 0, 0, 255]), "{read:?}");
        let read = draw_blended((300, 100), (300, 100), None, Some(mask), true, &points);
        assert!(
            near(read[0], [255, 255, 255, 255]),
            "white over green: {read:?}"
        );
        assert!(
            (124..=131).contains(&read[1][0]) && read[1][1] >= 252,
            "{read:?}"
        );
        assert!(
            near(read[2], [0, 255, 0, 255]),
            "the lower stage shows through: {read:?}"
        );
    }
}
